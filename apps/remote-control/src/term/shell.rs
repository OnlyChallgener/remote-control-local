#[cfg(windows)]
use std::ffi::c_void;
use std::io::Write;

#[cfg(windows)]
use anyhow::anyhow;
use anyhow::{Result, bail};
use tokio::sync::mpsc::Sender;

use super::{
    client::{Session, bye, connect, find, runtime},
    protocol::{EXIT, Fields, INPUT, OUTPUT, Open, RESIZE, What, read_frame, resize, write_frame},
};
use crate::{
    i18n::{is_en, tr},
    net,
};

/// This console in raw VT mode while the shell runs; the old modes come back when dropped.
#[cfg(windows)]
struct RawConsole {
    input: windows::Win32::Foundation::HANDLE,
    output: windows::Win32::Foundation::HANDLE,
    modes: (u32, u32),
    cp: (u32, u32),
}

#[cfg(windows)]
impl RawConsole {
    fn new() -> Result<RawConsole> {
        use windows::Win32::System::Console::*;
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE)?;
            let output = GetStdHandle(STD_OUTPUT_HANDLE)?;
            let (mut mi, mut mo) = (CONSOLE_MODE(0), CONSOLE_MODE(0));
            GetConsoleMode(input, &mut mi).map_err(|_| {
                anyhow!(
                    "{}",
                    tr(
                        "shell 要在终端窗口里用；给程序调用请用 exec",
                        "shell must be run inside a terminal window; use exec for programmatic invocation",
                    )
                )
            })?;
            GetConsoleMode(output, &mut mo)?;
            let me = RawConsole { input, output, modes: (mi.0, mo.0), cp: (GetConsoleCP(), GetConsoleOutputCP()) };
            SetConsoleMode(input, ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT)?;
            SetConsoleMode(output, mo | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN)?;
            let _ = SetConsoleCP(65001);
            let _ = SetConsoleOutputCP(65001);
            Ok(me)
        }
    }

    /// Columns and rows of the visible window.
    fn size(&self) -> (u16, u16) {
        use windows::Win32::System::Console::*;
        let mut i = CONSOLE_SCREEN_BUFFER_INFO::default();
        if unsafe { GetConsoleScreenBufferInfo(self.output, &mut i) }.is_err() {
            return (120, 30);
        }
        ((i.srWindow.Right - i.srWindow.Left + 1).max(1) as u16, (i.srWindow.Bottom - i.srWindow.Top + 1).max(1) as u16)
    }
}

#[cfg(windows)]
impl Drop for RawConsole {
    fn drop(&mut self) {
        use windows::Win32::System::Console::*;
        unsafe {
            let _ = SetConsoleMode(self.input, CONSOLE_MODE(self.modes.0));
            let _ = SetConsoleMode(self.output, CONSOLE_MODE(self.modes.1));
            let _ = SetConsoleCP(self.cp.0);
            let _ = SetConsoleOutputCP(self.cp.1);
        }
    }
}

/// Keys typed here, as UTF-8, on a thread of their own.
#[cfg(windows)]
fn read_keys(input: windows::Win32::Foundation::HANDLE, tx: Sender<Vec<u8>>) {
    let raw = input.0 as isize;
    std::thread::spawn(move || {
        use windows::Win32::System::Console::ReadConsoleW;
        let input = windows::Win32::Foundation::HANDLE(raw as *mut c_void);
        let mut buf = [0u16; 512];
        let mut carry: Option<u16> = None;
        loop {
            let mut n = 0u32;
            if unsafe { ReadConsoleW(input, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n, None) }.is_err() || n == 0 {
                return;
            }
            let mut units: Vec<u16> = carry.take().into_iter().collect();
            units.extend_from_slice(&buf[..n as usize]);
            if units.last().is_some_and(|u| (0xD800..0xDC00).contains(u)) {
                carry = units.pop();
            }
            if tx.blocking_send(String::from_utf16_lossy(&units).into_bytes()).is_err() {
                return;
            }
        }
    });
}

/// Unix: the terminal in raw mode while the shell runs (keys go to the remote
/// shell as typed, Ctrl+C included); the old settings come back when dropped.
#[cfg(unix)]
struct RawConsole {
    input: i32,
    saved: libc::termios,
}

#[cfg(unix)]
impl RawConsole {
    fn new() -> Result<RawConsole> {
        let input = libc::STDIN_FILENO;
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::isatty(input) } != 1 || unsafe { libc::tcgetattr(input, &mut saved) } != 0 {
            bail!(
                "{}",
                tr(
                    "shell 要在终端窗口里用；给程序调用请用 exec",
                    "shell must be run inside a terminal window; use exec for programmatic invocation",
                )
            );
        }
        let mut raw = saved;
        unsafe {
            libc::cfmakeraw(&mut raw);
            // Output keeps turning \n into \r\n, as the remote shell's own output expects a VT.
            raw.c_oflag |= libc::OPOST | libc::ONLCR;
            if libc::tcsetattr(input, libc::TCSANOW, &raw) != 0 {
                bail!("tcsetattr: {}", std::io::Error::last_os_error());
            }
        }
        Ok(RawConsole { input, saved })
    }

    /// Columns and rows of the terminal.
    fn size(&self) -> (u16, u16) {
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        for fd in [libc::STDOUT_FILENO, self.input] {
            if unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
                return (ws.ws_col, ws.ws_row);
            }
        }
        (120, 30)
    }
}

#[cfg(unix)]
impl Drop for RawConsole {
    fn drop(&mut self) {
        unsafe { libc::tcsetattr(self.input, libc::TCSANOW, &self.saved) };
    }
}

/// Unix: bytes typed here, on a thread of their own.
#[cfg(unix)]
fn read_keys(input: i32, tx: Sender<Vec<u8>>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        loop {
            let n = unsafe { libc::read(input, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            if n <= 0 || tx.blocking_send(buf[..n as usize].to_vec()).is_err() {
                return;
            }
        }
    });
}

/// Writes the shell's output; what is not UTF-8 shows as replacement characters.
fn show(carry: &mut Vec<u8>, b: &[u8]) {
    carry.extend_from_slice(b);
    let keep = match std::str::from_utf8(carry) {
        Err(e) if e.error_len().is_none() => carry.len() - e.valid_up_to(),
        _ => 0,
    };
    let done: Vec<u8> = carry.drain(..carry.len() - keep).collect();
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(String::from_utf8_lossy(&done).as_bytes());
    let _ = o.flush();
}

#[cfg(target_os = "macos")]
/// The device of this session window, for its 【终端】 button.
static SESSION: std::sync::Mutex<Option<(iroh::EndpointId, String)>> = std::sync::Mutex::new(None);

#[cfg(win_mac_desktop)]
pub fn set_session(id: iroh::EndpointId, name: &str) {
    #[cfg(windows)]
    let _ = crate::view::local().terminal.set((id, name.to_string()));
    #[cfg(target_os = "macos")]
    { *SESSION.lock().unwrap() = Some((id, name.to_string())); }
}

#[cfg(win_mac_desktop)]
pub fn open_for_session() {
    #[cfg(windows)]
    let session = crate::view::local().terminal.get().cloned();
    #[cfg(target_os = "macos")]
    let session = SESSION.lock().unwrap().clone();
    if let Some((id, name)) = session
        && let Err(e) = open_window(id, &name)
    {
        crate::log!("terminal window: {e:#}");
    }
}

/// A terminal window with `remote-control shell` to `id`: Windows Terminal, else a console window.
#[cfg(windows)]
pub fn open_window(id: iroh::EndpointId, _name: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    let exe = crate::install::live_exe()?;
    let id = id.to_string();
    // Pass a fixed title to wt.exe because wt parses `;` in `--title` as a subcommand separator;
    // `shell_inner` sets the sanitized `{name} · 终端` title via OSC 0 once connected.
    // A GUI-subsystem child does not receive ConPTY automatically; `cmd /c start /wait /b`
    // hosts the ConPTY and waits while `remote-control shell` attaches to it.
    // Never inherit the caller's stdio (a viewer window's stdout is piped to the lobby for `@status`).
    let wt = std::process::Command::new("wt.exe")
        .args(["-w", "new", "new-tab", "--title", tr("终端", "Terminal"), "cmd.exe", "/d", "/c", "start", "remote control", "/wait", "/b"])
        .arg(&exe)
        .args(["shell", &id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if wt.is_ok() {
        return Ok(());
    }
    let conhost = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "start", "remote control", "/wait", "/b"])
        .arg(&exe)
        .args(["shell", &id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn();
    if conhost.is_ok() {
        return Ok(());
    }
    std::process::Command::new(&exe)
        .args(["shell", &id])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()?;
    Ok(())
}

/// macOS: a Terminal window with `remote-control shell` to `id`.
#[cfg(target_os = "macos")]
pub fn open_window(id: iroh::EndpointId, _name: &str) -> Result<()> {
    use std::process::Stdio;
    let exe = crate::install::live_exe()?;
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let cmd = format!("exec {} shell {}", quote(&exe.to_string_lossy()), quote(&id.to_string()));
    let script = format!(
        "tell application \"Terminal\"\nactivate\ndo script \"{}\"\nend tell",
        cmd.replace('\\', "\\\\").replace('"', "\\\"")
    );
    std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

fn clean_title(s: &str) -> String {
    s.chars().filter(|&c| !c.is_control() && !('\u{007f}'..='\u{009f}').contains(&c)).collect()
}

/// Ensures an interactive `shell` invocation has a console when launched from a
/// GUI-subsystem parent (e.g. `CREATE_NEW_CONSOLE` without a parent console).
/// Preserves redirected/piped stdio (pipes or files) so non-interactive callers
/// still get the `exec` guidance error instead of a stray console window.
#[cfg(windows)]
fn ensure_console() {
    use windows::Win32::{
        Foundation::GENERIC_READ,
        Foundation::GENERIC_WRITE,
        Storage::FileSystem::{
            CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType,
            OPEN_EXISTING,
        },
        System::Console::{
            ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole, CONSOLE_MODE, GetConsoleMode, GetConsoleWindow,
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
        },
    };
    use windows::core::w;
    unsafe {
        if !GetConsoleWindow().0.is_null() {
            return;
        }
        // Already attached to a real console (e.g. ConPTY without a visible console HWND).
        if let Ok(hin) = GetStdHandle(STD_INPUT_HANDLE) {
            let mut mode = CONSOLE_MODE(0);
            if GetConsoleMode(hin, &mut mode).is_ok() {
                return;
            }
        }
        // Only treat actual pipes or files as non-interactive redirection; `Stdio::null()`
        // opens `NUL` (`FILE_TYPE_CHAR` without console mode) and must still allocate a console.
        let redirected = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE].into_iter().any(|kind| {
            GetStdHandle(kind).ok().is_some_and(|h| {
                !h.is_invalid()
                    && !h.0.is_null()
                    && matches!(GetFileType(h), FILE_TYPE_PIPE | FILE_TYPE_DISK)
            })
        });
        if redirected {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            let _ = AllocConsole();
        }
        // If inherited handles pointed to NUL, rebind stdin/stdout/stderr to the new console.
        let need_in = GetStdHandle(STD_INPUT_HANDLE).ok().is_none_or(|h| {
            let mut m = CONSOLE_MODE(0);
            GetConsoleMode(h, &mut m).is_err()
        });
        if need_in
            && let Ok(cin) = CreateFileW(
                w!("CONIN$"),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                Default::default(),
                None,
            )
        {
            let _ = SetStdHandle(STD_INPUT_HANDLE, cin);
        }
        let need_out = GetStdHandle(STD_OUTPUT_HANDLE).ok().is_none_or(|h| {
            let mut m = CONSOLE_MODE(0);
            GetConsoleMode(h, &mut m).is_err()
        });
        if need_out
            && let Ok(cout) = CreateFileW(
                w!("CONOUT$"),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                Default::default(),
                None,
            )
        {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, cout);
            let _ = SetStdHandle(STD_ERROR_HANDLE, cout);
        }
    }
}

/// Unix: a terminal is there or it is not; `RawConsole::new` says which.
#[cfg(unix)]
fn ensure_console() {}

/// `remote-control shell`: PowerShell there, in this console window. A
/// failure stays on screen until a key, since the window closes after.
pub fn shell(device: &str) -> Result<i32> {
    crate::i18n::init_from_key(&net::default_key_path());
    ensure_console();
    let r = shell_inner(device);
    if let Err(e) = &r {
        eprintln!("\r\n{e:#}\r\n{}", tr("按回车关闭", "Press Enter to close"));
        let _ = std::io::stdin().read_line(&mut String::new());
        std::process::exit(255);
    }
    r
}

fn shell_inner(device: &str) -> Result<i32> {
    let rt = runtime()?;
    rt.block_on(async {
        let (id, name) = find(device)?;
        let safe_name = clean_title(&name);
        let raw = RawConsole::new()?;
        let (cols, rows) = raw.size();
        print!("\x1b]0;{safe_name} · {}\x07", tr("终端", "Terminal"));
        if is_en() {
            eprintln!("Connecting to \"{safe_name}\"...\r");
        } else {
            eprintln!("正在连接「{safe_name}」……\r");
        }
        let mut open = Open::basic(What::Shell, String::new(), String::new());
        open.cols = cols;
        open.rows = rows;
        let Session { ep, conn, mut send, mut recv, .. } = connect(id, open).await?;
        let (tx, mut keys) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        read_keys(raw.input, tx);
        let mut size = (cols, rows);
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(200));
        let mut carry = Vec::new();
        let code = loop {
            tokio::select! {
                k = keys.recv() => match k {
                    Some(k) => write_frame(&mut send, INPUT, &k).await?,
                    None => break 0,
                },
                _ = tick.tick() => {
                    let now = raw.size();
                    if now != size {
                        size = now;
                        write_frame(&mut send, RESIZE, &resize(now.0, now.1)).await?;
                    }
                }
                f = read_frame(&mut recv) => match f {
                    Ok(Some((OUTPUT, b))) => show(&mut carry, &b),
                    Ok(Some((EXIT, b))) => break Fields::new(&b).u32().unwrap_or(0) as i32,
                    Ok(Some(_)) => {}
                    _ => {
                        drop(raw);
                        if is_en() {
                            bail!("Connection to \"{name}\" was lost");
                        } else {
                            bail!("和「{name}」的连接断开了");
                        }
                    }
                }
            }
        };
        drop(raw);
        bye(&conn, &ep).await;
        Ok(code)
    })
}
