//! Optional EasyTier mesh transport (per-user in normal mode, ACL-hardened ProgramData in service/elevated mode).
//! No secrets, executable paths or download URLs in node IPC status.
use anyhow::{Context, Result, anyhow, bail, ensure};
use iroh::EndpointId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    net::SocketAddr,
    os::windows::{
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, watch},
    time::timeout,
};
use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, HANDLE, HLOCAL, LocalFree},
        Security::{
            ACL,
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
                SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
            },
            DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
            IsWellKnownSid, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY,
            TOKEN_USER, TokenElevation, TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
        },
        Storage::FileSystem::{CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT},
        System::{
            JobObjects::*,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::{BOOL, HSTRING},
};

const MANIFESTS: &[&str] = &[
    "https://cnb.cool/peteroooooooo/rc-easytier-plugin/-/releases/download/latest/manifest.json",
    "https://github.com/Peteroooooooo/rc-easytier-plugin/releases/latest/download/manifest.json",
];
const EXE: &str = "rc-easytier.exe";
const PIN: &str = "verified.json";
// Protected DACL: SYSTEM and Administrators full control, Built-in Users read-only
// (so a non-elevated lobby can display saved room settings without being able to tamper).
const PRIVILEGED_DIR_SDDL: &str = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)";

struct LocalSd(PSECURITY_DESCRIPTOR);
impl Drop for LocalSd {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.0)));
            }
        }
    }
}

fn is_privileged() -> Result<bool> {
    // A failed token query is not evidence that we aren't SYSTEM or elevated.
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok)?;
        let _token = OwnedHandle::from_raw_handle(tok.0);
        let mut user = [0usize; 64]; // pointer-aligned TOKEN_USER plus SID
        let mut len = 0;
        GetTokenInformation(
            tok,
            TokenUser,
            Some(user.as_mut_ptr().cast()),
            size_of_val(&user) as u32,
            &mut len,
        )?;
        if IsWellKnownSid(
            (*(user.as_ptr().cast::<TOKEN_USER>())).User.Sid,
            WinLocalSystemSid,
        )
        .as_bool()
        {
            return Ok(true);
        }
        let mut e = TOKEN_ELEVATION::default();
        GetTokenInformation(
            tok,
            TokenElevation,
            Some((&mut e as *mut TOKEN_ELEVATION).cast()),
            size_of_val(&e) as u32,
            &mut len,
        )?;
        Ok(e.TokenIsElevated != 0)
    }
}

fn user_local_dir() -> Result<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?);
    ensure!(dir.is_absolute(), "无效的用户目录");
    Ok(dir.join("RemoteControl").join("plugins").join("easytier"))
}

fn program_data_base() -> Result<PathBuf> {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    ensure!(base.is_absolute(), "无效的系统数据目录");
    Ok(base)
}

fn program_data_dir() -> Result<PathBuf> {
    Ok(program_data_base()?
        .join("RemoteControl")
        .join("plugins")
        .join("easytier"))
}

fn plugin_dir() -> Result<(PathBuf, bool)> {
    if is_privileged()? {
        Ok((program_data_dir()?, true))
    } else {
        Ok((user_local_dir()?, false))
    }
}

fn check_not_reparse(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "插件路径不能是符号链接或挂载点"
    );
    Ok(())
}

fn check_privileged_owner(path: &Path) -> Result<()> {
    let wpath = HSTRING::from(path.as_os_str());
    let mut owner = PSID::default();
    let mut raw_sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        let err = GetNamedSecurityInfoW(
            &wpath,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut raw_sd,
        );
        let _guard = LocalSd(raw_sd);
        ensure!(err.is_ok(), "读取插件路径所有者失败");
        let trusted = !owner.is_invalid()
            && (IsWellKnownSid(owner, WinLocalSystemSid).as_bool()
                || IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool());
        ensure!(trusted, "插件目录所有者不是 SYSTEM 或管理员");
    }
    Ok(())
}

fn ensure_privileged_dir(create: bool) -> Result<PathBuf> {
    let base = program_data_base()?;
    let mut raw_sd = PSECURITY_DESCRIPTOR::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let _sd_guard = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(PRIVILEGED_DIR_SDDL),
            SDDL_REVISION_1,
            &mut raw_sd,
            None,
        )
        .context("构造插件目录安全描述符失败")?;
        let guard = LocalSd(raw_sd);
        let (mut present, mut defaulted) = (BOOL(0), BOOL(0));
        GetSecurityDescriptorDacl(raw_sd, &mut present, &mut dacl, &mut defaulted)
            .context("读取插件目录 DACL 失败")?;
        ensure!(present.as_bool() && !dacl.is_null(), "插件目录 DACL 无效");
        guard
    };
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: raw_sd.0,
        bInheritHandle: false.into(),
    };
    let mut cur = base;
    for part in ["RemoteControl", "plugins", "easytier"] {
        cur.push(part);
        let wcur = HSTRING::from(cur.as_os_str());
        if cur.symlink_metadata().is_ok() {
            check_not_reparse(&cur)?;
            ensure!(fs::symlink_metadata(&cur)?.is_dir(), "插件目录路径不是文件夹");
            check_privileged_owner(&cur)?;
            if create {
                let err = unsafe {
                    SetNamedSecurityInfoW(
                        &wcur,
                        SE_FILE_OBJECT,
                        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                        None,
                        None,
                        Some(dacl),
                        None,
                    )
                };
                ensure!(err.is_ok(), "锁定插件目录权限失败");
            }
        } else if create {
            let res = unsafe { CreateDirectoryW(&wcur, Some(&sa)) };
            if let Err(e) = res {
                if e.code() == ERROR_ALREADY_EXISTS.to_hresult() {
                    check_not_reparse(&cur)?;
                    ensure!(fs::symlink_metadata(&cur)?.is_dir(), "插件目录路径不是文件夹");
                    check_privileged_owner(&cur)?;
                } else {
                    return Err(e).context("创建受保护插件目录失败");
                }
            }
        }
    }
    Ok(cur)
}

fn ensure_dir(dir: &Path, privileged: bool) -> Result<()> {
    if privileged {
        let hardened = ensure_privileged_dir(true)?;
        ensure!(hardened == dir, "插件目录不匹配");
    } else {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

pub(crate) const PUBLIC_PEERS: &[(&str, &str, &str)] = &[
    ("浙江电信", "ZJ Telecom", "tcp://ros.scpsl.com.cn:11010"),
    ("张家口", "Zhangjiakou", "tcp://boi.de5.net:11010"),
    ("厦门唯爱", "Xiamen", "tcp://easytier.weiai.org.cn:11010"),
    ("海波", "Haibo", "tcp://225284.xyz:11010"),
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Room {
    pub enabled: bool,
    pub room_name: String,
    pub room_secret: String,
    pub peers: Vec<String>,
}
impl Default for Room {
    fn default() -> Self {
        Self {
            enabled: false,
            room_name: String::new(),
            room_secret: String::new(),
            peers: PUBLIC_PEERS.iter().map(|(_, _, u)| (*u).into()).collect(),
        }
    }
}
impl Room {
    fn path(dir: &Path, me: EndpointId) -> PathBuf {
        dir.join(format!("room-{me}.json"))
    }
    fn read(dir: &Path, me: EndpointId) -> Result<Self> {
        match fs::File::open(Self::path(dir, me)) {
            Ok(file) => {
                use std::io::Read;
                let mut bytes = Vec::new();
                file.take(8193).read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= 8192, "房间设置无效");
                Ok(serde_json::from_slice(&bytes).map_err(|_| anyhow!("房间设置无效"))?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn local(me: EndpointId, service: bool) -> Result<Self> {
        let dir = if service || is_privileged()? {
            program_data_dir()?
        } else {
            user_local_dir()?
        };
        Self::read(&dir, me)
    }
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.room_name.trim().is_empty() && !self.room_secret.is_empty(),
            "请填写房间名和密码"
        );
        ensure!(
            !self.peers.is_empty()
                && self
                    .peers
                    .iter()
                    .all(|p| reqwest::Url::parse(p).is_ok_and(|u| matches!(
                        u.scheme(),
                        "tcp" | "udp"
                    ) && u.host().is_some()
                        && u.port().is_some()
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none())),
            "节点须为 tcp:// 或 udp:// 地址并带端口"
        );
        Ok(())
    }
    pub fn code(&self) -> Result<String> {
        self.validate()?;
        let bytes =
            serde_json::to_vec(&json!({"n":self.room_name,"s":self.room_secret,"p":self.peers}))?;
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut s = String::from("rcet1:");
        for c in bytes.chunks(3) {
            let x = u32::from_be_bytes([0, c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)]);
            for i in 0..=c.len() {
                s.push(A[((x >> (18 - i * 6)) & 63) as usize] as char);
            }
        }
        ensure!(s.len() <= 512, "房间码超过 512 字符");
        Ok(s)
    }
}

#[derive(Clone, Deserialize)]
struct Asset {
    #[serde(default)]
    url: String,
    #[serde(default)]
    urls: Vec<String>,
    size: usize,
    sha256: String,
}
impl Asset {
    fn candidate_urls(&self) -> Vec<String> {
        let mut out = Vec::new();
        for u in self.urls.iter().chain(std::iter::once(&self.url)) {
            let trimmed = u.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_string());
            }
        }
        out
    }
}
#[derive(Deserialize)]
struct Manifest {
    windows_x64: Asset,
}

async fn fetch(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut r = client.get(url).send().await?.error_for_status()?;
    ensure!(
        r.content_length().is_none_or(|n| n <= limit as u64),
        "下载过大"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        ensure!(chunk.len() <= limit - bytes.len(), "下载过大");
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
fn verify(a: &Asset, mut file: impl std::io::Read) -> Result<()> {
    let mut buf = [0u8; 65536];
    let mut count = 0;
    let mut hash = Sha256::new();
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ensure!(n <= a.size - count, "插件长度不匹配");
        count += n;
        hash.update(&buf[..n]);
    }
    let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    ensure!(
        a.size == count && a.sha256.eq_ignore_ascii_case(&hex),
        "插件长度或 SHA-256 校验失败"
    );
    Ok(())
}
struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn is_direct_mirror(url: &str) -> bool {
    url.starts_with("https://cnb.cool/")
}

fn build_http_client(no_proxy: bool) -> Result<reqwest::Client> {
    let tls = iroh_relay::tls::CaTlsConfig::embedded()
        .client_config(iroh_relay::tls::default_provider())?;
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(true)
        .user_agent("Remote-Control-EasyTier")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120));
    if no_proxy {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

async fn fetch_manifest(direct: &reqwest::Client, proxied: &reqwest::Client) -> Result<Asset> {
    let mut last_err = None;
    for url in MANIFESTS {
        let parse = |res: Result<Vec<u8>>| {
            res.and_then(|bytes| Ok(serde_json::from_slice::<Manifest>(&bytes)?.windows_x64))
        };
        let res = if is_direct_mirror(url) {
            parse(fetch(direct, url, 32768).await)
        } else {
            match parse(fetch(proxied, url, 32768).await) {
                Ok(asset) => Ok(asset),
                Err(_) => parse(fetch(direct, url, 32768).await),
            }
        };
        match res {
            Ok(asset) => return Ok(asset),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("清单下载失败")))
}
async fn download_and_commit(
    client: &reqwest::Client,
    dir: &Path,
    privileged: bool,
    a: &Asset,
    url: &str,
) -> Result<()> {
    use std::{
        io::{Seek, Write},
        os::windows::fs::OpenOptionsExt,
    };
    let mut response = client.get(url).send().await?.error_for_status()?;
    ensure!(
        response.content_length().is_none_or(|n| n == a.size as u64),
        "插件长度不匹配"
    );
    ensure_dir(dir, privileged)?;
    let nonce = getrandom::u64().map_err(|_| anyhow!("随机数不可用"))?;
    let tmp = dir.join(format!(".download-{nonce:016x}.tmp"));
    let file = fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&tmp)?;
    let staging = Staging(tmp);
    let mut file = file;
    let mut size = 0;
    while let Some(chunk) = response.chunk().await? {
        ensure!(chunk.len() <= a.size - size, "插件下载过大");
        size += chunk.len();
        file.write_all(&chunk)?;
    }
    let dest = dir.join(EXE);
    let asset = a.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        file.sync_all()?;
        file.rewind()?;
        verify(&asset, &mut file)?;
        drop(file);
        fs::rename(&staging.0, &dest)?;
        // A crash before this commit leaves the new binary untrusted.
        let pin = serde_json::to_vec(&json!({"size":asset.size,"sha256":asset.sha256}))?;
        crate::store::write_atomic(&dest.with_file_name(PIN), &pin)
    })
    .await??;
    Ok(())
}
async fn install(dir: &Path, privileged: bool) -> Result<()> {
    ensure!(cfg!(target_arch = "x86_64"), "此插件仅支持 Windows x64");
    let direct = build_http_client(true)?;
    let proxied = build_http_client(false)?;
    let a = fetch_manifest(&direct, &proxied).await?;
    ensure!(
        (1..=128 * 1024 * 1024).contains(&a.size)
            && a.sha256.len() == 64
            && a.sha256.bytes().all(|c| c.is_ascii_hexdigit()),
        "清单校验失败"
    );
    let urls = a.candidate_urls();
    ensure!(!urls.is_empty(), "清单缺少下载地址");
    let mut last_err = None;
    for url in &urls {
        let res = if is_direct_mirror(url) {
            download_and_commit(&direct, dir, privileged, &a, url).await
        } else {
            match download_and_commit(&proxied, dir, privileged, &a, url).await {
                Ok(()) => Ok(()),
                Err(_) => download_and_commit(&direct, dir, privileged, &a, url).await,
            }
        };
        match res {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("插件下载失败")))
}

// Hold a non-writable, non-deletable read handle from verification through
// CreateProcess. In service/elevated mode, also verify directory and files are
// non-reparse and owned by SYSTEM/Administrators.
fn verified_image(dir: &Path, privileged: bool) -> Result<fs::File> {
    use std::{io::Read, os::windows::fs::OpenOptionsExt};
    let exe_path = dir.join(EXE);
    let pin_path = dir.join(PIN);
    if privileged {
        let hardened = ensure_privileged_dir(false)?;
        ensure!(hardened == dir, "插件目录不匹配");
        check_not_reparse(&pin_path)?;
        check_privileged_owner(&pin_path)?;
        check_not_reparse(&exe_path)?;
        check_privileged_owner(&exe_path)?;
    }
    let record = fs::File::open(&pin_path).context("缺少校验记录，请重新下载插件")?;
    let pin: Asset = serde_json::from_reader(record.take(4096))
        .map_err(|_| anyhow!("校验记录无效，请重新下载插件"))?;
    ensure!((1..=128 * 1024 * 1024).contains(&pin.size), "校验记录无效");
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&exe_path)?;
    verify(&pin, &mut file)?;
    Ok(file)
}

struct Session {
    child: Child,
    input: tokio::process::ChildStdin,
    output: BufReader<tokio::process::ChildStdout>,
    seq: u64,
}
impl Session {
    fn spawn(dir: &Path) -> Result<(Self, OwnedHandle)> {
        let job = unsafe {
            let handle = CreateJobObjectW(None, None)?;
            let job = OwnedHandle::from_raw_handle(handle.0);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of_val(&info) as u32,
            )?;
            job
        };
        let mut child = Command::new(dir.join(EXE))
            .arg("--stdio")
            .current_dir(dir)
            .creation_flags(0x08000000)
            .env_remove("HTTP_PROXY")
            .env_remove("HTTPS_PROXY")
            .env_remove("ALL_PROXY")
            .env_remove("http_proxy")
            .env_remove("https_proxy")
            .env_remove("all_proxy")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        unsafe {
            AssignProcessToJobObject(
                HANDLE(job.as_raw_handle()),
                HANDLE(child.raw_handle().context("missing child handle")?),
            )?;
        }
        Ok((
            Self {
                input: child.stdin.take().unwrap(),
                output: BufReader::new(child.stdout.take().unwrap()),
                child,
                seq: 0,
            },
            job,
        ))
    }
    async fn call(&mut self, mut req: Value) -> Result<Value> {
        self.seq += 1;
        req["id"] = self.seq.into();
        let mut buf = serde_json::to_vec(&req)?;
        buf.push(b'\n');
        let res = timeout(Duration::from_secs(4), async {
            self.input.write_all(&buf).await?;
            self.input.flush().await?;
            let mut line = Vec::new();
            (&mut self.output)
                .take(65537)
                .read_until(b'\n', &mut line)
                .await?;
            ensure!(
                line.len() <= 65536 && line.last() == Some(&b'\n'),
                "插件管道已断开或响应过长"
            );
            let res: Value = serde_json::from_slice(&line).map_err(|_| anyhow!("插件响应无效"))?;
            ensure!(
                res["id"].as_u64() == Some(self.seq) && res["ok"].is_boolean(),
                "插件响应不同步"
            );
            Ok::<_, anyhow::Error>(res)
        })
        .await
        .context("插件响应超时")??;
        Ok(res)
    }
}

type Forward = (EndpointId, Option<std::sync::mpsc::Sender<()>>);
struct State {
    generation: u64,
    port: Option<u16>,
    relay: bool,
    closed: bool,
    busy: bool,
    job: Option<OwnedHandle>,
    done: Option<tokio::sync::oneshot::Receiver<()>>,
    tx: Option<mpsc::Sender<Forward>>,
    ports: HashMap<EndpointId, u16>,
    peers: BTreeSet<EndpointId>,
    status: String,
}
pub(super) struct Plugin {
    dir: Option<PathBuf>,
    privileged: bool,
    me: EndpointId,
    rt: tokio::runtime::Handle,
    state: Arc<Mutex<State>>,
    peers_tx: watch::Sender<Vec<EndpointId>>,
}
impl Plugin {
    pub fn new(me: EndpointId) -> Self {
        let resolved = plugin_dir();
        let status = resolved
            .as_ref()
            .err()
            .map_or_else(|| "已停用".into(), |e| e.to_string());
        let (dir, privileged) = match resolved {
            Ok((d, p)) => (Some(d), p),
            Err(_) => (None, false),
        };
        Self {
            me,
            dir,
            privileged,
            rt: tokio::runtime::Handle::current(),
            state: Arc::new(Mutex::new(State {
                generation: 0,
                port: None,
                relay: false,
                closed: false,
                busy: false,
                job: None,
                done: None,
                tx: None,
                ports: HashMap::new(),
                peers: BTreeSet::new(),
                status,
            })),
            peers_tx: watch::channel(Vec::new()).0,
        }
    }
    pub fn available(&self) -> bool {
        self.dir.is_some()
    }
    pub fn status(&self) -> String {
        self.state.lock().unwrap().status.clone()
    }
    pub fn subscribe_peers(&self) -> watch::Receiver<Vec<EndpointId>> {
        self.peers_tx.subscribe()
    }
    pub fn has_peer(&self, id: EndpointId) -> bool {
        self.state.lock().unwrap().peers.contains(&id)
    }
    fn retire(s: &mut State, peers_tx: &watch::Sender<Vec<EndpointId>>) {
        s.generation += 1;
        s.tx.take();
        s.job.take();
        s.done.take();
        s.ports.clear();
        if !s.peers.is_empty() {
            s.peers.clear();
            let _ = peers_tx.send(Vec::new());
        }
    }
    pub async fn stop(&self) {
        let (job, done) = {
            let mut s = self.state.lock().unwrap();
            s.closed = true;
            let guard = (s.job.take(), s.done.take());
            Self::retire(&mut s, &self.peers_tx);
            guard
        };
        // Closing tx requests a graceful NDJSON stop. Never let a wedged child
        // delay handoff indefinitely; closing the last job handle kills its tree.
        if let Some(done) = done {
            let _ = timeout(Duration::from_millis(300), done).await;
        }
        drop(job);
    }
    pub fn sync(&self, port: Option<u16>, relay: bool, renewed: bool) {
        let mut s = self.state.lock().unwrap();
        if s.closed || (!renewed && s.generation != 0 && s.port == port && s.relay == relay) {
            return;
        }
        s.port = port;
        s.relay = relay;
        self.restart(&mut s);
    }
    fn restart(&self, s: &mut State) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        Self::retire(s, &self.peers_tx);
        if s.closed || s.busy {
            return;
        }
        let Some(port) = s.port else {
            s.status = "无 IPv4 监听端口".into();
            return;
        };
        let epoch = s.generation;
        let relay = s.relay;
        let me = self.me;
        let privileged = self.privileged;
        let shared = self.state.clone();
        let peers_tx = self.peers_tx.clone();
        let (tx, rx) = mpsc::channel(64);
        let (done, finished) = tokio::sync::oneshot::channel();
        s.done = Some(finished);
        s.tx = Some(tx);
        s.status = "正在检查插件".into();
        self.rt.spawn(async move {
            let result = run(&shared, &peers_tx, epoch, &dir, privileged, me, port, relay, rx).await;
            let mut s = shared.lock().unwrap();
            if s.generation == epoch {
                Self::retire(&mut s, &peers_tx);
                s.status = match result {
                    Ok(msg) => msg.into(),
                    Err(e) => format!("插件不可用：{e}"),
                };
            }
            let _ = done.send(());
        });
    }
    pub fn candidate(&self, id: EndpointId) -> Option<SocketAddr> {
        let s = self.state.lock().unwrap();
        if let Some(&p) = s.ports.get(&id) {
            return Some(([127, 0, 0, 1], p).into());
        }
        if let Some(tx) = &s.tx {
            let _ = tx.try_send((id, None));
        } // bounded; normal candidates always proceed
        None
    }
    // The local pipe has a 1 s deadline. Only the first uncached viewer request
    // waits briefly; never hold the node's peer-book lock during stdio.
    pub fn viewer_candidate(&self, id: EndpointId) -> Option<SocketAddr> {
        let (ready, wait) = std::sync::mpsc::channel();
        {
            let s = self.state.lock().unwrap();
            if let Some(&p) = s.ports.get(&id) {
                return Some(([127, 0, 0, 1], p).into());
            }
            s.tx.as_ref()?.try_send((id, Some(ready))).ok()?;
        }
        wait.recv_timeout(Duration::from_millis(180)).ok()?;
        self.state
            .lock()
            .unwrap()
            .ports
            .get(&id)
            .map(|p| ([127, 0, 0, 1], *p).into())
    }
    pub fn configure(self: &Arc<Self>, mut room: Room) -> Result<()> {
        let dir = self.dir.clone().context("当前进程不能管理插件目录")?;
        if room.peers.is_empty() {
            room.peers = Room::default().peers;
        }
        if room.enabled {
            room.validate()?;
        }
        let data = serde_json::to_vec(&room)?;
        ensure!(data.len() <= 8192, "房间设置过大");
        let need_install = room.enabled && !dir.join(EXE).try_exists().unwrap_or(false);
        let mut s = self.state.lock().unwrap();
        ensure!(!s.closed && !s.busy, "插件正忙或节点已停止");
        s.busy = true;
        Self::retire(&mut s, &self.peers_tx);
        s.status = if need_install {
            "正在下载并校验"
        } else {
            "正在保存设置"
        }
        .into();
        let path = Room::path(&dir, self.me);
        let privileged = self.privileged;
        let plugin = self.clone();
        self.rt.spawn(async move {
            let dir_for_save = dir.clone();
            let save_res = tokio::task::spawn_blocking(move || {
                ensure_dir(&dir_for_save, privileged)?;
                crate::store::write_atomic(&path, &data)
            })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
            if save_res.is_err() {
                let mut s = plugin.state.lock().unwrap();
                s.busy = false;
                s.status = "插件设置保存失败".into();
                return;
            }
            if need_install && install(&dir, privileged).await.is_err() {
                let mut s = plugin.state.lock().unwrap();
                s.busy = false;
                s.status = "插件下载或校验失败".into();
                return;
            }
            let mut s = plugin.state.lock().unwrap();
            s.busy = false;
            plugin.restart(&mut s);
        });
        Ok(())
    }
    pub fn manage(self: &Arc<Self>, download: bool) -> Result<()> {
        let dir = self.dir.clone().context("当前进程不能管理插件目录")?;
        let mut s = self.state.lock().unwrap();
        ensure!(!s.busy && !s.closed, "插件正忙或节点已停止");
        s.busy = true;
        Self::retire(&mut s, &self.peers_tx);
        s.status = if download {
            "正在下载并校验"
        } else {
            "正在删除"
        }
        .into();
        let privileged = self.privileged;
        let plugin = self.clone();
        self.rt.spawn(async move {
            let r = if download {
                install(&dir, privileged).await
            } else {
                [EXE, PIN]
                    .into_iter()
                    .try_for_each(|name| match fs::remove_file(dir.join(name)) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                        x => x.map_err(Into::into),
                    })
            };
            let mut s = plugin.state.lock().unwrap();
            s.busy = false;
            match r {
                Ok(()) => plugin.restart(&mut s),
                Err(_) => {
                    s.status = if download {
                        "插件下载或校验失败"
                    } else {
                        "插件删除失败"
                    }
                    .into()
                }
            }
        });
        Ok(())
    }
}
async fn run(
    shared: &Mutex<State>,
    peers_tx: &watch::Sender<Vec<EndpointId>>,
    epoch: u64,
    dir: &Path,
    privileged: bool,
    me: EndpointId,
    port: u16,
    relay: bool,
    mut rx: mpsc::Receiver<Forward>,
) -> Result<&'static str> {
    let room = Room::read(dir, me)?;
    if !dir.join(EXE).try_exists()? {
        return Ok("未安装");
    }
    if !room.enabled {
        return Ok("已安装，未启用");
    }
    room.validate()?;
    // CreateProcess can block (e.g. antivirus). Never hold the fast-path
    // mutex there. A superseded child gets no configuration, and its job dies.
    let path = dir.to_owned();
    let locked = tokio::task::spawn_blocking(move || verified_image(&path, privileged)).await??;
    let (mut session, job) = Session::spawn(dir)?;
    drop(locked);
    {
        let mut s = shared.lock().unwrap();
        if s.generation != epoch {
            return Ok("已停用");
        }
        s.job = Some(job);
    }
    let config = json!({"hostname":format!("rc-{me}"), "room_name":room.room_name, "room_secret":room.room_secret,
        "peers":room.peers, "host_udp_port":port,"allow_relay":relay});
    ensure!(
        session.call(json!({"cmd":"start","config":config})).await?["ok"] == true,
        "插件拒绝启动"
    );
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _=tick.tick()=> {
                let r=session.call(json!({"cmd":"status"})).await?;
                ensure!(r["ok"]==true && r["status"]["running"]==true, "插件未运行");
                let peers=r["status"]["peers"].as_array().context("插件状态无效")?;
                let direct=peers.iter().filter(|p|p["direct"].as_bool()==Some(true)).count();
                let mut found: BTreeSet<EndpointId> = BTreeSet::new();
                for peer in peers {
                    if let Some(id) = peer["hostname"]
                        .as_str()
                        .and_then(|h| h.strip_prefix("rc-"))
                        .and_then(|hex| hex.parse::<EndpointId>().ok())
                        && id != me
                    {
                        found.insert(id);
                    }
                }
                let need_forward: Vec<EndpointId> = {
                    let s = shared.lock().unwrap();
                    if s.generation != epoch { break; }
                    found.iter().copied().filter(|id| !s.ports.contains_key(id)).collect()
                };
                let mut mapped = Vec::new();
                for id in need_forward {
                    let fr = session.call(json!({"cmd":"ensure_forward","target_hostname":format!("rc-{id}")})).await?;
                    if fr["ok"] == true
                        && let Some(p) = fr["port"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|p| *p != 0)
                    {
                        mapped.push((id, p));
                    }
                }
                let mut s=shared.lock().unwrap(); if s.generation!=epoch {break;}
                let mut notify = s.peers != found;
                for (id, p) in mapped {
                    if s.ports.insert(id, p) != Some(p) {
                        notify = true;
                    }
                }
                s.peers = found;
                s.status=format!("运行中 · {} 个节点，其中 {direct} 个直连", peers.len());
                if notify {
                    let _ = peers_tx.send(s.peers.iter().copied().collect());
                }
            }
            req=rx.recv()=> {
                let Some((id,reply))=req else {break;};
                {
                    let s=shared.lock().unwrap();
                    if s.generation!=epoch {break;}
                    if s.ports.contains_key(&id) {if let Some(done)=reply { let _=done.send(()); } continue;}
                }
                let r=session.call(json!({"cmd":"ensure_forward","target_hostname":format!("rc-{id}")})).await?;
                if r["ok"]==false {continue;}
                let p=r["port"].as_u64().and_then(|n|u16::try_from(n).ok()).filter(|p|*p!=0).context("插件端口无效")?;
                let mut s=shared.lock().unwrap(); if s.generation!=epoch {break;}
                s.ports.insert(id,p);
                if let Some(done)=reply { let _=done.send(()); }
            }
            _=session.child.wait()=>bail!("插件进程已退出"),
        }
    }
    let _ = timeout(Duration::from_millis(250), async {
        let _ = session.call(json!({"cmd":"stop"})).await;
        drop(session.input);
        session.child.wait().await
    })
    .await;
    Ok("已停用")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn easytier_secret_only_in_room_code() {
        let room = Room {
            enabled: true,
            room_name: "n".into(),
            room_secret: "s".into(),
            peers: vec!["tcp://localhost:3".into()],
        };
        assert_eq!(
            room.code().unwrap(),
            "rcet1:eyJuIjoibiIsInAiOlsidGNwOi8vbG9jYWxob3N0OjMiXSwicyI6InMifQ"
        );
        assert!(
            Room {
                room_secret: "x".repeat(500),
                ..room
            }
            .code()
            .is_err()
        );
    }
    #[test]
    fn easytier_nonnumeric_or_credential_bearing_peer_is_rejected() {
        let base = Room {
            enabled: true,
            room_name: "test".into(),
            room_secret: "private".into(),
            ..Default::default()
        };
        for p in [
            "tcp://user:pwd@localhost:1234",
            "tcp://localhost:bad",
            "file:///tmp/a",
        ] {
            let room = Room {
                peers: vec![p.into()],
                ..base.clone()
            };
            let msg = room.code().unwrap_err().to_string();
            assert!(!msg.contains("private") && !msg.contains("pwd"));
        }
    }
    #[tokio::test]
    async fn easytier_missing_binary_does_not_publish_forward_on_start_or_renew() {
        let id = iroh::SecretKey::generate().public();
        let mut plugin = Plugin::new(id);
        plugin.dir = Some(std::env::temp_dir().join(format!("rc-et-test-{id}")));
        plugin.privileged = false;
        for (port, relay) in [(38100, true), (38101, false)] {
            plugin.sync(Some(port), relay, true);
            timeout(Duration::from_secs(5), async {
                while plugin.status() != "未安装" {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let s = plugin.state.lock().unwrap();
            assert_eq!((s.port, s.relay), (Some(port), relay));
            assert!(s.tx.is_none() && s.ports.is_empty() && s.job.is_none());
        }
        plugin.stop().await;
        assert!(
            plugin
                .viewer_candidate(iroh::SecretKey::generate().public())
                .is_none()
        );
    }
    #[test]
    fn easytier_launch_requires_matching_staged_bytes_and_prevents_write_while_verifying() {
        let root = std::env::temp_dir().join(format!(
            "rc-et-verify-{}",
            iroh::SecretKey::generate().public()
        ));
        fs::create_dir(&root).unwrap();
        let exe = root.join(EXE);
        fs::write(&exe, b"abc").unwrap(); // inert bytes; never executed
        assert!(verified_image(&root, false).is_err(), "untracked binary");
        fs::write(root.join(PIN), br#"{"size":3,"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}"#).unwrap();
        let guard = verified_image(&root, false).unwrap();
        assert!(fs::OpenOptions::new().write(true).open(&exe).is_err());
        drop(guard);
        fs::write(&exe, b"abd").unwrap();
        assert!(verified_image(&root, false).is_err(), "replaced bytes");
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn easytier_manifest_checks_both_size_and_hash() {
        let data = b"abc";
        let mut a = Asset {
            url: "https://github.com/a/b".into(),
            urls: vec![
                "https://cnb.cool/a/b".into(),
                "https://github.com/a/b".into(),
            ],
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        };
        assert_eq!(
            a.candidate_urls(),
            vec![
                "https://cnb.cool/a/b".to_string(),
                "https://github.com/a/b".to_string()
            ]
        );
        verify(&a, &data[..]).unwrap();
        assert!(verify(&a, &b"abd"[..]).is_err());
        a.size = 2;
        assert!(verify(&a, &data[..]).is_err());
    }
    #[test]
    fn easytier_default_public_peers_fit_room_code() {
        let room = Room {
            enabled: true,
            room_name: "my-home-mesh".into(),
            room_secret: "secret-passphrase-1234".into(),
            ..Default::default()
        };
        assert_eq!(room.peers.len(), 4);
        assert_eq!(room.peers.len(), PUBLIC_PEERS.len());
        let code = room.code().unwrap();
        assert!(code.starts_with("rcet1:"));
        assert!(code.len() <= 512, "code too long: {}", code.len());
    }
}
