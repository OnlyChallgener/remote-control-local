//! POSIX child processes and PTYs. Existing protocol shell kinds select the
//! login shell, plain sh, or bash. All run as the current, unprivileged user.

#![allow(dead_code)]

use std::{
    fs::File,
    os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, bail};

pub use crate::term::ShellKind;

#[cfg(target_os = "macos")]
use crate::macsys::home_dir;
#[cfg(target_os = "linux")]
use crate::service::home_dir;

#[cfg(target_os = "linux")]
pub fn env_state() -> &'static str {
    "headless"
}

#[cfg(target_os = "macos")]
pub fn env_state() -> &'static str {
    if crate::desktop::user_desktop_shown() { "desktop" } else { "locked" }
}

pub fn home(_service: bool) -> Result<PathBuf> {
    Ok(home_dir())
}

pub fn as_file_user<T>(service: bool, f: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    anyhow::ensure!(unsafe { libc::geteuid() } != 0, "file access requires an unprivileged account");
    f(&home(service)?)
}

pub fn as_user<T>(_service: bool, f: impl FnOnce() -> T) -> Result<T> {
    Ok(f())
}

pub fn as_user_with<T>(_service: bool, elevated: bool, f: impl FnOnce() -> T) -> Result<T> {
    if elevated {
        bail!("--admin is not supported on a Unix host");
    }
    Ok(f())
}

/// The user's login shell.
fn login_shell() -> PathBuf {
    let fallback = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/sh" };
    std::env::var_os("SHELL").map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file()).unwrap_or_else(|| PathBuf::from(fallback))
}

fn shell_for(kind: ShellKind) -> (PathBuf, Vec<&'static str>) {
    match kind {
        // A login shell, so PATH has Homebrew and the user's own additions.
        ShellKind::Pwsh => (login_shell(), vec!["-l", "-c"]),
        ShellKind::Cmd => (PathBuf::from("/bin/sh"), vec!["-c"]),
        ShellKind::Wsl => (PathBuf::from("/bin/bash"), vec!["-l", "-c"]),
    }
}

/// A child process that may be waited for on one thread and killed from another.
pub struct Proc {
    pid: i32,
    code: Mutex<Option<u32>>,
}

impl Proc {
    fn new(pid: u32) -> Proc {
        Proc { pid: pid as i32, code: Mutex::new(None) }
    }

    pub fn pid(&self) -> u32 {
        self.pid as u32
    }

    /// Waits for the exit; the exit code (128 + signal when killed).
    pub fn wait(&self) -> u32 {
        if let Some(c) = *self.code.lock().unwrap() {
            return c;
        }
        let mut status = 0;
        let code = loop {
            let r = unsafe { libc::waitpid(self.pid, &mut status, 0) };
            if r == self.pid {
                break if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status) as u32
                } else if libc::WIFSIGNALED(status) {
                    128 + libc::WTERMSIG(status) as u32
                } else {
                    1
                };
            }
            if r < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                break 1;
            }
        };
        *self.code.lock().unwrap() = Some(code);
        code
    }

    /// Ends the process and everything it started (its process group).
    pub fn kill(&self) {
        if self.code.lock().unwrap().is_some() {
            return;
        }
        unsafe {
            libc::kill(-self.pid, libc::SIGKILL);
            libc::kill(self.pid, libc::SIGKILL);
        }
    }
}

/// The interactive shell on a pseudo terminal.
pub struct Pty {
    proc: Proc,
    master: Mutex<Option<OwnedFd>>,
}

pub struct PtyIo {
    pub input: File,
    pub output: File,
}

fn set_winsize(fd: i32, cols: u16, rows: u16) {
    let ws = libc::winsize { ws_row: rows.max(1), ws_col: cols.max(1), ws_xpixel: 0, ws_ypixel: 0 };
    unsafe {
        libc::ioctl(fd, libc::TIOCSWINSZ, &ws);
    }
}

impl Pty {
    pub fn spawn(service: bool, cols: u16, rows: u16) -> Result<(Pty, PtyIo)> {
        Self::spawn_with(service, None, cols, rows)
    }

    /// `cmdline` instead of the shell (for tests).
    pub fn spawn_with(_service: bool, cmdline: Option<&str>, cols: u16, rows: u16) -> Result<(Pty, PtyIo)> {
        let (mut master, mut slave) = (0, 0);
        let ws = libc::winsize { ws_row: rows.max(1), ws_col: cols.max(1), ws_xpixel: 0, ws_ypixel: 0 };
        if unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &ws as *const _ as *mut _) } != 0 {
            return Err(std::io::Error::last_os_error()).context("openpty");
        }
        let master = unsafe { OwnedFd::from_raw_fd(master) };
        let slave = unsafe { OwnedFd::from_raw_fd(slave) };
        // Unrelated concurrent shell children must not inherit either PTY endpoint.
        for fd in [&master, &slave] {
            if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(std::io::Error::last_os_error()).context("PTY close-on-exec");
            }
        }
        let shell = login_shell();
        let mut cmd = match cmdline {
            Some(c) => {
                let mut cmd = Command::new("/bin/sh");
                cmd.arg("-c").arg(c);
                cmd
            }
            None => {
                let mut cmd = Command::new(&shell);
                cmd.arg("-l");
                cmd
            }
        };
        cmd.current_dir(home_dir())
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("LANG", std::env::var("LANG").unwrap_or_else(|_| "en_US.UTF-8".into()))
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        unsafe {
            cmd.pre_exec(|| {
                // A session of its own, with the pty as its controlling terminal.
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().with_context(|| format!("start {}", shell.display()))?;
        let proc = Proc::new(child.id());
        // Proc::wait reaps the child. Dropping Child does not wait.
        let input = File::from(master.try_clone()?);
        let output = File::from(master.try_clone()?);
        Ok((Pty { proc, master: Mutex::new(Some(master)) }, PtyIo { input, output }))
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        if let Some(m) = self.master.lock().unwrap().as_ref() {
            set_winsize(m.as_raw_fd(), cols, rows);
        }
        Ok(())
    }

    pub fn wait(&self) -> u32 {
        let code = self.proc.wait();
        self.master.lock().unwrap().take();
        code
    }

    pub fn kill(&self) {
        self.proc.kill();
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.proc.kill();
    }
}

#[derive(Clone, Debug, Default)]
pub struct ExecOptions {
    pub cwd: Option<PathBuf>,
    pub shell: ShellKind,
    pub elevated: bool,
}

pub struct TempScript(PathBuf);

impl Drop for TempScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub struct Exec {
    pub proc: Proc,
    pub stdin: File,
    pub stdout: File,
    pub stderr: File,
    _temp_script: Option<TempScript>,
}

pub struct Detached {
    pub pid: u32,
    pub log_path: PathBuf,
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn new_temp_file(prefix: &str, ext: &str) -> Result<(PathBuf, File)> {
    #[cfg(target_os = "macos")]
    let dir = std::env::temp_dir();
    #[cfg(target_os = "linux")]
    let dir = crate::pipe::runtime_dir()?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let path = dir.join(format!("{prefix}-{}-{ts}-{seq}.{ext}", std::process::id()));
    let file = File::options().write(true).create_new(true).mode(0o600).open(&path)
        .with_context(|| format!("create {}", path.display()))?;
    Ok((path, file))
}

fn command_for(command: &str, opts: &ExecOptions) -> Result<(Command, Option<TempScript>)> {
    if opts.elevated {
        bail!("--admin is not supported on a Unix host");
    }
    let (shell, args) = shell_for(opts.shell);
    // Long or multi-line commands go through a script file, as on Windows.
    let (mut cmd, temp) = if command.len() > 8 * 1024 || command.contains('\n') {
        use std::io::Write;
        let (path, mut file) = new_temp_file("rc-exec", "sh")?;
        let script = TempScript(path);
        file.write_all(command.as_bytes()).context("write temporary script")?;
        let mut cmd = Command::new(&shell);
        // `-l` (login) before the script path keeps the user's PATH.
        if args.contains(&"-l") {
            cmd.arg("-l");
        }
        cmd.arg(&script.0);
        (cmd, Some(script))
    } else {
        let mut cmd = Command::new(&shell);
        cmd.args(&args).arg(command);
        (cmd, None)
    };
    let cwd = opts.cwd.clone().map(|c| if c.is_relative() { home_dir().join(c) } else { c });
    cmd.current_dir(cwd.unwrap_or_else(home_dir));
    Ok((cmd, temp))
}

fn spawn_piped(mut cmd: Command, temp: Option<TempScript>) -> Result<Exec> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    unsafe {
        // Its own process group, so a kill ends what it started too.
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("start the shell")?;
    let stdin = File::from(OwnedFd::from(child.stdin.take().expect("piped")));
    let stdout = unsafe { File::from_raw_fd(child.stdout.take().expect("piped").into_raw_fd()) };
    let stderr = unsafe { File::from_raw_fd(child.stderr.take().expect("piped").into_raw_fd()) };
    let proc = Proc::new(child.id());
    Ok(Exec { proc, stdin, stdout, stderr, _temp_script: temp })
}

pub fn exec(service: bool, command: &str, cwd: Option<&Path>) -> Result<Exec> {
    exec_with(service, command, &ExecOptions { cwd: cwd.map(Path::to_path_buf), ..Default::default() })
}

pub fn exec_with(_service: bool, command: &str, opts: &ExecOptions) -> Result<Exec> {
    let (cmd, temp) = command_for(command, opts)?;
    spawn_piped(cmd, temp)
}

/// Starts `command` in the background, its output in a log file.
pub fn exec_detached(_service: bool, command: &str, opts: &ExecOptions) -> Result<Detached> {
    let (mut cmd, temp) = command_for(command, opts)?;
    let (log_path, log) = new_temp_file("rc-detached", "log")?;
    cmd.stdin(Stdio::null()).stdout(Stdio::from(log.try_clone()?)).stderr(Stdio::from(log));
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("start the shell")?;
    let pid = child.id();
    // Reap without blocking the caller and keep a multi-line script alive until exit.
    std::thread::Builder::new().name("exec-reap".into()).spawn(move || {
        let _ = child.wait();
        drop(temp);
    })?;
    Ok(Detached { pid, log_path })
}

/// This exe with `args`, its output piped.
pub fn self_piped(args: &str) -> Result<Exec> {
    let exe = std::env::current_exe()?;
    let mut cmd = Command::new(exe);
    cmd.args(args.split_whitespace());
    spawn_piped(cmd, None)
}

/// This exe with `args` as the user (we already are), its stdout.
pub fn self_as_user(args: &str, _timeout: std::time::Duration) -> Result<Vec<u8>> {
    let exe = std::env::current_exe()?;
    let out = Command::new(exe).args(args.split_whitespace()).output()?;
    Ok(out.stdout)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    /// The shell a viewer gets (`serve_shell`): keys in, the screen out, the exit code.
    #[test]
    fn a_shell_on_a_pty_takes_keys_and_says_how_it_ended() {
        let (pty, io) = Pty::spawn_with(false, Some("read line; echo \"got:$line\"; stty size; exit 3"), 100, 30).unwrap();
        let mut output = io.output;
        let (said, text) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let _ = output.read_to_end(&mut all);
            let _ = said.send(String::from_utf8_lossy(&all).into_owned());
        });
        let mut input = io.input;
        // A Windows console sends Enter as a carriage return.
        input.write_all("hi 你好\r".as_bytes()).unwrap();
        let (ended, code) = std::sync::mpsc::channel();
        std::thread::spawn(move || ended.send(pty.wait()));
        // One deadline for both: the shell ending and its output closing.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let left = || deadline.saturating_duration_since(std::time::Instant::now());
        let code = code.recv_timeout(left()).expect("the shell did not end within 10 s");
        assert_eq!(code, 3);
        let text = text.recv_timeout(left()).expect("the shell's output did not close within 10 s");
        assert!(text.contains("got:hi 你好"), "{text}");
        assert!(text.contains("30 100"), "{text}");
    }
}
