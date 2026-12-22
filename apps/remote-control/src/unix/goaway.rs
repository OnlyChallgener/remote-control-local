//! Shared host shutdown for SIGINT, SIGTERM and SIGHUP. Platform-specific
//! power notifications never pull a graphical dependency into a headless host.

use std::{
    io::Read,
    os::fd::{AsRawFd, IntoRawFd},
    sync::{Condvar, Mutex, OnceLock},
    time::Duration,
};

use tokio::sync::watch;

use crate::{log, net};

#[cfg(target_os = "macos")]
#[path = "../mac/goaway.rs"]
mod power;

/// Windows service events; unused on Unix.
#[cfg(target_os = "macos")]
pub const HELPER_STOP: &str = "remote-control-helper-stop";
#[cfg(target_os = "macos")]
pub const HELPER_SHUTDOWN: &str = "remote-control-helper-shutdown";
#[cfg(target_os = "macos")]
pub const HELPER_HANDOFF: &str = "remote-control-helper-handoff";

/// Time for the sessions' close frames to go out before the process ends.
const GRACE: Duration = Duration::from_secs(2);

fn code() -> &'static watch::Sender<u32> {
    static CODE: OnceLock<watch::Sender<u32>> = OnceLock::new();
    CODE.get_or_init(|| watch::channel(0).0)
}

fn resume_tx() -> &'static watch::Sender<u64> {
    static RESUME: OnceLock<watch::Sender<u64>> = OnceLock::new();
    RESUME.get_or_init(|| watch::channel(0).0)
}

/// Counts wakes from sleep.
pub fn subscribe_resume() -> watch::Receiver<u64> {
    #[cfg(target_os = "macos")]
    power::ensure_power_watch();
    resume_tx().subscribe()
}

#[cfg(target_os = "macos")]
fn notify_resume() {
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    resume_tx().send_modify(|n| *n = n.wrapping_add(1));
}

static DONE: Mutex<bool> = Mutex::new(false);
static DONE_CV: Condvar = Condvar::new();

/// Asks the host to close its sessions with `close_code` and stop. The first request counts.
pub fn request(close_code: u32) {
    code().send_if_modified(|c| {
        let first = *c == 0;
        if first {
            *c = close_code;
        }
        first
    });
}

pub fn requested() -> bool {
    *code().borrow() != 0
}

/// Process exit code after `goaway` completes (Windows has a sign-out handoff code).
pub fn exit_code() -> i32 {
    0
}

/// Resolves with the close code once someone asks the host to go away.
pub async fn wait() -> u32 {
    let mut rx = code().subscribe();
    *rx.wait_for(|c| *c != 0).await.expect("the sender is static")
}

/// The sessions are closed: an asker waiting in `request_and_wait` may return.
pub fn done() {
    *DONE.lock().unwrap() = true;
    DONE_CV.notify_all();
}

fn request_and_wait(close_code: u32) {
    request(close_code);
    let g = DONE.lock().unwrap();
    let _ = DONE_CV.wait_timeout_while(g, GRACE, |d| !*d);
}

static SIGNAL_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn on_signal(sig: libc::c_int) {
    let fd = SIGNAL_PIPE.load(std::sync::atomic::Ordering::Relaxed);
    if fd >= 0 {
        let b = sig as u8;
        unsafe { libc::write(fd, std::ptr::from_ref(&b).cast(), 1) };
    }
}

/// SIGINT, SIGTERM and SIGHUP close the sessions with a reason, then end the
/// process as the signal would have.
pub fn install(_helper: bool) {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let Ok((mut read, write)) = std::io::pipe() else {
            log!("goaway: no pipe for signals");
            return;
        };
        // Signal handlers must not block if signals arrive faster than we drain.
        if unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            log!("goaway: cannot configure signal pipe: {}", std::io::Error::last_os_error());
            return;
        }
        let listener = std::thread::Builder::new().name("goaway-signals".into()).spawn(move || {
            let mut b = 0u8;
            if read.read_exact(std::slice::from_mut(&mut b)).is_err() {
                return;
            }
            let sig = b as i32;
            let c = if sig == libc::SIGTERM { net::CLOSE_SHUTDOWN } else { net::CLOSE_STOPPED };
            log!("signal {sig}: closing the sessions");
            request_and_wait(c);
            unsafe {
                libc::signal(sig, libc::SIG_DFL);
                libc::raise(sig);
            }
        });
        if let Err(err) = listener {
            log!("goaway: cannot start signal watcher: {err}");
            return;
        }
        // The write end lives until process exit. Both ends are close-on-exec.
        SIGNAL_PIPE.store(write.into_raw_fd(), std::sync::atomic::Ordering::Relaxed);
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            unsafe { libc::signal(sig, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
        }
    });
    #[cfg(target_os = "macos")]
    power::ensure_power_watch();
}
