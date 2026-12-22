use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Result, anyhow, bail};
use iroh::endpoint::{RecvStream, SendStream};
use tokio::sync::mpsc::{Receiver, Sender};

use crate::i18n::{is_en, tr};

pub const ALPN: &[u8] = b"rc/term/1";

pub const OPEN: u8 = 1;
pub const WAITING: u8 = 2;
pub const READY: u8 = 3;
/// Client -> host: keys for the shell, stdin for a command.
pub const INPUT: u8 = 10;
pub const INPUT_END: u8 = 11;
pub const RESIZE: u8 = 12;
/// Client -> host: streamed script body (bypasses 32KB command-line limit & quoting).
pub const SCRIPT: u8 = 13;
pub const SCRIPT_END: u8 = 14;
/// Host -> client: the shell's output, a command's stdout.
pub const OUTPUT: u8 = 20;
pub const STDERR: u8 = 21;
pub const EXIT: u8 = 22;
pub const TIMEOUT: u8 = 23;
/// File copies, either way: a file (path, size) and its data, a folder (path).
pub const FILE: u8 = 30;
pub const DATA: u8 = 31;
pub const DIR: u8 = 32;
pub const END: u8 = 33;
pub const ERROR: u8 = 34;
pub const DONE: u8 = 35;

/// `READY` payload sent by v2 hosts (v1 hosts send an empty payload).
pub const READY_V2: &[u8] = b"v2";
/// Standard exit code when an `exec` command times out.
pub const EXIT_TIMEOUT: i32 = 124;

/// `Open::flags` bitmask.
pub const FLAG_SCRIPT_STDIN: u16 = 1 << 0;
pub const FLAG_DETACH: u16 = 1 << 1;
pub const FLAG_ELEVATED: u16 = 1 << 2;

const MAX_FRAME: usize = 1 << 20;
pub(super) const CHUNK: usize = 64 * 1024;
pub(super) const MAX_SCRIPT_BYTES: usize = 4 * 1024 * 1024;

pub type Frame = (u8, Vec<u8>);

pub fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(5 + payload.len());
    v.push(kind);
    v.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    v.extend_from_slice(payload);
    v
}

/// The next frame, or None at the end of the stream.
pub async fn read_frame(recv: &mut RecvStream) -> Result<Option<Frame>> {
    let mut head = [0u8; 5];
    match recv.read_exact(&mut head).await {
        Ok(()) => {}
        Err(iroh::endpoint::ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_FRAME {
        bail!("frame of {len} bytes is too large");
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf).await?;
    Ok(Some((head[0], buf)))
}

pub async fn write_frame(send: &mut SendStream, kind: u8, payload: &[u8]) -> Result<()> {
    send.write_all(&frame(kind, payload)).await?;
    Ok(())
}

/// Reads a framed message from any async reader (used by the local loopback pool proxy).
pub async fn read_frame_io<R: tokio::io::AsyncRead + Unpin>(r: &mut R) -> Result<Option<Frame>> {
    use tokio::io::AsyncReadExt;
    let mut head = [0u8; 5];
    let mut read = 0usize;
    while read < 5 {
        let n = r.read(&mut head[read..]).await?;
        if n == 0 {
            if read == 0 {
                return Ok(None);
            }
            bail!("frame header truncated");
        }
        read += n;
    }
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_FRAME {
        bail!("frame of {len} bytes is too large");
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(Some((head[0], buf)))
}

/// Writes a framed message to any async writer (used by the local loopback pool proxy).
pub async fn write_frame_io<W: tokio::io::AsyncWrite + Unpin>(w: &mut W, kind: u8, payload: &[u8]) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    w.write_all(&frame(kind, payload)).await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Shell,
    Exec,
    /// A file or folder to the host.
    Put,
    /// A file or folder from the host.
    Get,
    /// Agent GUI primitives (`windows`, `shot`, `ui tree/invoke/set-value/click/type/key/scroll/focus`).
    Gui,
}

/// The host interprets the wire kind; the client accepts aliases for either platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ShellKind {
    #[default]
    Pwsh,
    Cmd,
    Wsl,
}

impl ShellKind {
    pub fn to_u8(self) -> u8 {
        match self {
            ShellKind::Pwsh => 0,
            ShellKind::Cmd => 1,
            ShellKind::Wsl => 2,
        }
    }

    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0 => Ok(ShellKind::Pwsh),
            1 => Ok(ShellKind::Cmd),
            2 => Ok(ShellKind::Wsl),
            _ => Err(anyhow!("unknown shell kind {v}")),
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pwsh" | "powershell" | "ps" | "zsh" | "default" => Ok(ShellKind::Pwsh),
            "cmd" | "sh" => Ok(ShellKind::Cmd),
            "wsl" | "bash" => Ok(ShellKind::Wsl),
            other => bail!(
                "unknown shell `{other}` (expected pwsh/powershell/ps, cmd or wsl; on Unix: default/zsh, sh or bash)"
            ),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ShellKind::Pwsh => "pwsh",
            ShellKind::Cmd => "cmd",
            ShellKind::Wsl => "wsl",
        }
    }
}

/// The client's first frame. Trailing extension fields are backward-compatible with v1 hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    /// The device proof for the client's session key (see `ident`).
    pub proof: String,
    pub what: What,
    pub cols: u16,
    pub rows: u16,
    /// The command, or the path on the host.
    pub text: String,
    /// Where the command runs (empty: the user's profile folder).
    pub cwd: String,
    /// Bitmask of `FLAG_*` options (v2 extension).
    pub flags: u16,
    /// Target shell for `Exec` (v2 extension).
    pub shell: ShellKind,
    /// Optional server-side timeout in milliseconds (0 = none; v2 extension).
    pub timeout_ms: u32,
    /// Exclude globs/names for `Get` file copies (v2 extension).
    pub excludes: Vec<String>,
    /// Optional byte limit for file copies (0 = unlimited; v2 extension).
    pub max_bytes: u64,
}

impl Open {
    pub fn basic(what: What, text: String, cwd: String) -> Self {
        Self {
            proof: String::new(),
            what,
            cols: 0,
            rows: 0,
            text,
            cwd,
            flags: 0,
            shell: ShellKind::Pwsh,
            timeout_ms: 0,
            excludes: Vec::new(),
            max_bytes: 0,
        }
    }

    pub fn is_script_stdin(&self) -> bool {
        self.flags & FLAG_SCRIPT_STDIN != 0
    }

    pub fn is_detach(&self) -> bool {
        self.flags & FLAG_DETACH != 0
    }

    pub fn is_elevated(&self) -> bool {
        self.flags & FLAG_ELEVATED != 0
    }

    /// True if any v2 extension field is non-default.
    pub fn has_ext(&self) -> bool {
        self.flags != 0
            || self.shell != ShellKind::Pwsh
            || self.timeout_ms != 0
            || !self.excludes.is_empty()
            || self.max_bytes != 0
    }

    /// True if the request cannot be faithfully executed by a v1 host.
    pub fn requires_v2(&self) -> bool {
        self.what == What::Gui
            || self.is_script_stdin()
            || self.is_detach()
            || self.shell != ShellKind::Pwsh
            || (self.what == What::Get && (!self.excludes.is_empty() || self.max_bytes != 0))
    }
}

fn put_str(v: &mut Vec<u8>, s: &str) {
    v.extend_from_slice(&(s.len() as u32).to_be_bytes());
    v.extend_from_slice(s.as_bytes());
}

/// Reads the fields of a payload in order.
pub struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Fields(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.0.len() < n {
            bail!("frame too short");
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into()?))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into()?))
    }

    pub fn str(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8(self.take(n)?.to_vec())?)
    }
}

impl Open {
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::new();
        put_str(&mut v, &self.proof);
        v.push(match self.what {
            What::Shell => 1,
            What::Exec => 2,
            What::Put => 3,
            What::Get => 4,
            What::Gui => 5,
        });
        v.extend_from_slice(&self.cols.to_be_bytes());
        v.extend_from_slice(&self.rows.to_be_bytes());
        put_str(&mut v, &self.text);
        put_str(&mut v, &self.cwd);
        if self.has_ext() {
            v.push(1u8); // ext_ver = 1
            v.extend_from_slice(&self.flags.to_be_bytes());
            v.push(self.shell.to_u8());
            v.extend_from_slice(&self.timeout_ms.to_be_bytes());
            v.extend_from_slice(&self.max_bytes.to_be_bytes());
            let count = self.excludes.len().min(u16::MAX as usize) as u16;
            v.extend_from_slice(&count.to_be_bytes());
            for ex in self.excludes.iter().take(count as usize) {
                put_str(&mut v, ex);
            }
        }
        v
    }

    pub fn decode(b: &[u8]) -> Result<Open> {
        let mut f = Fields::new(b);
        let proof = f.str()?;
        let what = match f.take(1)?[0] {
            1 => What::Shell,
            2 => What::Exec,
            3 => What::Put,
            4 => What::Get,
            5 => What::Gui,
            w => bail!("unknown request {w}"),
        };
        let cols = f.u16()?;
        let rows = f.u16()?;
        let text = f.str()?;
        let cwd = f.str()?;
        let mut open = Open {
            proof,
            what,
            cols,
            rows,
            text,
            cwd,
            flags: 0,
            shell: ShellKind::Pwsh,
            timeout_ms: 0,
            excludes: Vec::new(),
            max_bytes: 0,
        };
        if !f.0.is_empty() {
            let ver = f.take(1)?[0];
            if ver == 1 {
                open.flags = f.u16()?;
                open.shell = ShellKind::from_u8(f.take(1)?[0])?;
                open.timeout_ms = f.u32()?;
                open.max_bytes = f.u64()?;
                let n = f.u16()? as usize;
                open.excludes.reserve(n.min(256));
                for _ in 0..n {
                    open.excludes.push(f.str()?);
                }
            }
        }
        Ok(open)
    }
}

pub fn resize(cols: u16, rows: u16) -> Vec<u8> {
    [cols.to_be_bytes(), rows.to_be_bytes()].concat()
}

/// Decodes a 64-char hex string into 32 bytes.
pub fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    let b = hex.trim().as_bytes();
    if b.len() != 64 {
        return None;
    }
    let val = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = (val(b[i * 2])? << 4) | val(b[i * 2 + 1])?;
    }
    Some(out)
}

/// Encodes 32 bytes as lowercase 64-char hex.
pub fn encode_hex_32(bytes: &[u8; 32]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(64);
    for &b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 0x0f) as usize] as char);
    }
    s
}

/// Case-insensitive wildcard matcher supporting `*` and `?`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Whether `rel` (slash-separated path) or its basename `name` matches any `--exclude` pattern.
pub fn matches_exclude(rel: &str, name: &str, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let rel_norm = rel.replace('\\', "/");
    let rel_no_root = rel_norm.split_once('/').map_or(rel_norm.as_str(), |(_, rest)| rest);
    for raw in patterns {
        let pat = raw.trim().replace('\\', "/");
        let pat = pat.trim_matches('/');
        if pat.is_empty() {
            continue;
        }
        if pat.contains('/') {
            if glob_match(pat, &rel_norm) || glob_match(pat, rel_no_root) {
                return true;
            }
        } else if glob_match(pat, name) || rel_norm.split('/').any(|seg| glob_match(pat, seg)) {
            return true;
        }
    }
    false
}

/// Sends a file or folder as frames, with paths relative to its parent, then END.
/// Skips excluded entries and aborts if file bytes exceed nonzero max_bytes.
pub fn send_tree_filtered(src: &Path, out: &Sender<Frame>, excludes: &[String], max_bytes: u64) -> Result<u64> {
    const MAX_DEPTH: usize = 64;
    let name = src
        .file_name()
        .ok_or_else(|| anyhow!("{} {}", src.display(), tr("不是文件或文件夹", "is not a file or folder")))?
        .to_string_lossy()
        .into_owned();
    let send = |kind: u8, payload: Vec<u8>| out.blocking_send((kind, payload)).map_err(|_| anyhow!("{}", tr("连接断开了", "connection closed")));
    let mut files = 0u64;
    let mut total_bytes = 0u64;
    #[allow(clippy::too_many_arguments)]
    fn walk(
        path: &Path,
        rel: &str,
        depth: usize,
        excludes: &[String],
        max_bytes: u64,
        send: &dyn Fn(u8, Vec<u8>) -> Result<()>,
        files: &mut u64,
        total_bytes: &mut u64,
    ) -> Result<()> {
        if depth > MAX_DEPTH {
            if is_en() {
                bail!("{} exceeds {MAX_DEPTH} directory levels", path.display());
            } else {
                bail!("{} 目录层级超过 {MAX_DEPTH} 层", path.display());
            }
        }
        if depth > 0 {
            let base = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
            if matches_exclude(rel, &base, excludes) {
                return Ok(());
            }
        }
        let meta = if depth == 0 {
            std::fs::metadata(path)
        } else {
            std::fs::symlink_metadata(path)
        }
        .map_err(|e| anyhow!("{}{}{e}", path.display(), tr("：", ": ")))?;
        if depth > 0 && meta.file_type().is_symlink() {
            return Ok(());
        }
        let mut head = Vec::new();
        put_str(&mut head, rel);
        if meta.is_dir() {
            send(DIR, head)?;
            let mut entries: Vec<_> = std::fs::read_dir(path)?.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                walk(
                    &e.path(),
                    &format!("{rel}/{}", e.file_name().to_string_lossy()),
                    depth + 1,
                    excludes,
                    max_bytes,
                    send,
                    files,
                    total_bytes,
                )?;
            }
            return Ok(());
        }
        if max_bytes > 0 && total_bytes.saturating_add(meta.len()) > max_bytes {
            if is_en() {
                bail!(
                    "transfer exceeds --max-size limit ({}) at {}",
                    size_text(max_bytes),
                    path.display()
                );
            } else {
                bail!(
                    "传输体积超过 --max-size 上限（{}）：{}",
                    size_text(max_bytes),
                    path.display()
                );
            }
        }
        let mut f = std::fs::File::open(path).map_err(|e| anyhow!("{}{}{e}", path.display(), tr("：", ": ")))?;
        head.extend_from_slice(&meta.len().to_be_bytes());
        send(FILE, head)?;
        let mut left = meta.len();
        let mut buf = vec![0u8; CHUNK];
        while left > 0 {
            let n = f.read(&mut buf[..CHUNK.min(left as usize)])?;
            if n == 0 {
                bail!("{} {}", path.display(), tr("在复制时变短了", "was truncated during copy"));
            }
            send(DATA, buf[..n].to_vec())?;
            left -= n as u64;
        }
        *files += 1;
        *total_bytes = total_bytes.saturating_add(meta.len());
        Ok(())
    }
    walk(src, &name, 0, excludes, max_bytes, &send, &mut files, &mut total_bytes)?;
    send(END, Vec::new())?;
    Ok(files)
}

/// Where a sent path goes: into `target` when it is a folder, else to `target` itself.
pub(super) fn dest(target: &Path, into_dir: bool, rel: &str) -> Result<PathBuf> {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains([':', '\\'])) {
        bail!("bad path {rel:?}");
    }
    let parts = if into_dir { &parts[..] } else { &parts[1..] };
    Ok(parts.iter().fold(target.to_path_buf(), |p, c| p.join(c)))
}

/// Writes received file frames to target and returns (files, bytes).
/// Aborts if file bytes exceed nonzero max_bytes.
pub fn recv_tree_limited(target: &Path, inp: &mut Receiver<Frame>, max_bytes: u64) -> Result<(u64, u64)> {
    let into_dir = target.is_dir();
    let (mut files, mut bytes) = (0u64, 0u64);
    let next = |inp: &mut Receiver<Frame>| inp.blocking_recv().ok_or_else(|| anyhow!("{}", tr("连接断开了", "connection closed")));
    loop {
        let (kind, payload) = next(inp)?;
        let mut f = Fields::new(&payload);
        match kind {
            DIR => {
                let d = dest(target, into_dir, &f.str()?)?;
                std::fs::create_dir_all(&d).map_err(|e| anyhow!("{}{}{e}", d.display(), tr("：", ": ")))?;
            }
            FILE => {
                let d = dest(target, into_dir, &f.str()?)?;
                let size = f.u64()?;
                if max_bytes > 0 && bytes.saturating_add(size) > max_bytes {
                    if is_en() {
                        bail!("transfer exceeds --max-size limit ({})", size_text(max_bytes));
                    } else {
                        bail!("传输体积超过 --max-size 上限（{}）", size_text(max_bytes));
                    }
                }
                let mut out = std::fs::File::create(&d).map_err(|e| anyhow!("{}{}{e}", d.display(), tr("：", ": ")))?;
                let mut left = size;
                while left > 0 {
                    let (k, data) = next(inp)?;
                    if k != DATA || data.len() as u64 > left {
                        bail!("file data out of order");
                    }
                    out.write_all(&data)?;
                    left -= data.len() as u64;
                }
                files += 1;
                bytes += size;
            }
            END => return Ok((files, bytes)),
            ERROR => bail!("{}", String::from_utf8_lossy(&payload)),
            k => bail!("unexpected frame {k}"),
        }
    }
}

pub(super) fn size_text(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} {}", tr("字节", "bytes")),
    }
}
