//! Black-screen overlay (`WDA_EXCLUDEFROMCAPTURE`) running in a dedicated child
//! process (`remote-control privacy-overlay`) inside the active console user session.
//!
//! Hard invariants:
//! - `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` is applied BEFORE
//!   `ShowWindow(hwnd, SW_SHOWNOACTIVATE)` and verified via `GetWindowDisplayAffinity`.
//! - Display/DPI/DWM/taskbar changes rebuild overlay windows in-place (creating and verifying new
//!   `WDA_EXCLUDEFROMCAPTURE` windows before destroying old ones), falling back to
//!   `ERR display changed` + `PostQuitMessage(1)` if rebuilding fails.
//! - `QUIT\n`, stdin EOF watchdog, and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` prevent orphaned black screens.

use std::{
    cell::{Cell, RefCell},
    ffi::c_void,
    fs::File,
    io::{BufRead, BufReader, Write},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use windows::{
    Win32::{
        Foundation::{
            COLORREF, CloseHandle, FreeLibrary, HANDLE, HMODULE, HWND, LPARAM, LRESULT, RECT,
            WAIT_OBJECT_0, WPARAM,
        },
        Graphics::Gdi::{
            BLACK_BRUSH, BeginPaint, EndPaint, EnumDisplayMonitors, FillRect, GetMonitorInfoW,
            GetStockObject, HBRUSH, HDC, HMONITOR, MONITORINFO, PAINTSTRUCT, UpdateWindow,
        },
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject, TerminateJobObject,
            },
            LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW},
            Threading::{CREATE_NO_WINDOW, GetCurrentThreadId, WaitForSingleObject},
        },
        UI::WindowsAndMessaging::{
            CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
            DispatchMessageW, GetClientRect, GetMessageW, GetWindowDisplayAffinity, HTTRANSPARENT,
            HWND_TOPMOST, IDC_ARROW, LWA_ALPHA, LoadCursorW, MA_NOACTIVATE, MSG, PostQuitMessage,
            PostThreadMessageW, RegisterClassW, RegisterWindowMessageW, SW_SHOWNOACTIVATE,
            SWP_NOACTIVATE, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
            SetWindowPos, ShowWindow, TranslateMessage, UnregisterClassW, WDA_EXCLUDEFROMCAPTURE,
            WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DWMCOMPOSITIONCHANGED, WM_ERASEBKGND,
            WM_MOUSEACTIVATE, WM_NCHITTEST, WM_PAINT, WM_QUIT, WNDCLASSW, WS_EX_LAYERED,
            WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    core::{BOOL, PCWSTR, s, w},
};

use crate::{log, term_proc};

const CLASS_NAME: PCWSTR = w!("RemoteControlPrivacyOverlay");
const READY_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_WAIT_MS: u32 = 500;
const WM_HIDE_CURSOR: u32 = WM_APP + 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OverlaySignal {
    Ready,
    Err(String),
    Other,
}

pub(crate) fn parse_overlay_signal(line: &str) -> OverlaySignal {
    let t = line.trim();
    if t == "READY" {
        OverlaySignal::Ready
    } else if let Some(rest) = t.strip_prefix("ERR ") {
        OverlaySignal::Err(rest.trim().to_owned())
    } else if t == "ERR" {
        OverlaySignal::Err("unknown error".to_owned())
    } else {
        OverlaySignal::Other
    }
}

pub(crate) fn normalize_monitor_rects(rects: Vec<RECT>) -> Vec<RECT> {
    let mut out: Vec<RECT> = rects.into_iter().filter(|r| r.right > r.left && r.bottom > r.top).collect();
    out.sort_by_key(|r| (r.left, r.top, r.right, r.bottom));
    out.dedup_by(|a, b| (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom));
    out
}

struct OverlayLoopState {
    hinstance: HMODULE,
    taskbar_created_msg: u32,
    windows: Vec<HWND>,
    rebuilding: bool,
}

thread_local! {
    static LOOP_STATE: RefCell<Option<OverlayLoopState>> = const { RefCell::new(None) };
    static ERR_EMITTED: Cell<bool> = const { Cell::new(false) };
}

fn emit_line(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

struct MonitorEnumState {
    rects: Vec<RECT>,
    failed: bool,
}

unsafe extern "system" fn enum_monitors_proc(
    hmon: HMONITOR, _hdc: HDC, _rect: *mut RECT, lparam: LPARAM,
) -> BOOL {
    let state = unsafe { &mut *(lparam.0 as *mut MonitorEnumState) };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(hmon, &mut info) }.as_bool() {
        state.failed = true;
        return BOOL(0);
    }
    state.rects.push(info.rcMonitor);
    BOOL(1)
}

fn enumerate_monitor_rects() -> Result<Vec<RECT>> {
    let mut state = MonitorEnumState { rects: Vec::new(), failed: false };
    let ok = unsafe {
        EnumDisplayMonitors(None, None, Some(enum_monitors_proc), LPARAM(&mut state as *mut _ as isize))
    };
    if state.failed {
        bail!("GetMonitorInfoW failed while enumerating monitors");
    }
    if !ok.as_bool() {
        bail!("EnumDisplayMonitors failed");
    }
    Ok(normalize_monitor_rects(state.rects))
}

unsafe fn destroy_windows(hwnds: Vec<HWND>) {
    for hwnd in hwnds {
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}

/// Creates per-monitor overlay windows, applying `WDA_EXCLUDEFROMCAPTURE` BEFORE
/// showing any window, then reading back `GetWindowDisplayAffinity` to verify.
unsafe fn create_and_show_windows(hinstance: HMODULE, rects: &[RECT]) -> Result<Vec<HWND>> {
    if rects.is_empty() {
        bail!("no active monitors found for black-screen overlay");
    }
    let ex = WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
    let mut created = Vec::with_capacity(rects.len());
    for r in rects {
        let hwnd = match unsafe {
            CreateWindowExW(
                ex, CLASS_NAME, w!(""), WS_POPUP, r.left, r.top, r.right - r.left, r.bottom - r.top,
                None, None, Some(hinstance.into()), None,
            )
        } {
            Ok(h) => h,
            Err(e) => {
                unsafe { destroy_windows(created) };
                return Err(anyhow!("CreateWindowExW failed: {e:#}"));
            }
        };
        created.push(hwnd);
        if let Err(e) = unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) } {
            unsafe { destroy_windows(created) };
            return Err(anyhow!("SetLayeredWindowAttributes failed: {e:#}"));
        }
        // HARD INVARIANT: apply WDA_EXCLUDEFROMCAPTURE BEFORE ShowWindow.
        if let Err(e) = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } {
            unsafe { destroy_windows(created) };
            return Err(anyhow!("SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed (requires Win10 2004+ DWM): {e:#}"));
        }
    }
    for (&hwnd, r) in created.iter().zip(rects) {
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        if let Err(e) = unsafe {
            SetWindowPos(hwnd, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW)
        } {
            unsafe { destroy_windows(created) };
            return Err(anyhow!("SetWindowPos(HWND_TOPMOST) failed: {e:#}"));
        }
        let mut affinity = 0u32;
        if let Err(e) = unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) } {
            unsafe { destroy_windows(created) };
            return Err(anyhow!("GetWindowDisplayAffinity verify failed: {e:#}"));
        }
        if affinity != WDA_EXCLUDEFROMCAPTURE.0 {
            unsafe { destroy_windows(created) };
            return Err(anyhow!("display affinity mismatch: expected 0x{:X}, got 0x{:X}", WDA_EXCLUDEFROMCAPTURE.0, affinity));
        }
        let _ = unsafe { UpdateWindow(hwnd) };
    }
    Ok(created)
}

fn exit_on_display_change() {
    if ERR_EMITTED.with(|f| !f.replace(true)) {
        emit_line("ERR display changed");
        unsafe { PostQuitMessage(1) };
    }
}

/// Rebuilds overlay windows in-place on display/DPI/DWM/taskbar changes.
/// Creates and verifies new `WDA_EXCLUDEFROMCAPTURE` windows BEFORE destroying
/// the previous ones so there is no uncovered gap; fails closed via
/// `exit_on_display_change()` if rebuilding or affinity verification fails.
fn rebuild_or_exit() {
    let hinstance = LOOP_STATE.with(|c| {
        let mut borrow = c.borrow_mut();
        let state = borrow.as_mut()?;
        if state.rebuilding {
            return None;
        }
        state.rebuilding = true;
        Some(state.hinstance)
    });
    let Some(hinstance) = hinstance else { return };
    let rebuilt = enumerate_monitor_rects().and_then(|r| unsafe { create_and_show_windows(hinstance, &r) });
    match rebuilt {
        Ok(new_windows) => {
            let old_windows = LOOP_STATE.with(|c| {
                c.borrow_mut()
                    .as_mut()
                    .map(|s| std::mem::replace(&mut s.windows, new_windows))
                    .unwrap_or_default()
            });
            unsafe { destroy_windows(old_windows) };
            LOOP_STATE.with(|c| {
                if let Some(s) = c.borrow_mut().as_mut() {
                    s.rebuilding = false;
                }
            });
        }
        Err(_) => {
            LOOP_STATE.with(|c| {
                if let Some(s) = c.borrow_mut().as_mut() {
                    s.rebuilding = false;
                }
            });
            exit_on_display_change();
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let mut rc = RECT::default();
            if unsafe { GetClientRect(hwnd, &mut rc) }.is_ok() {
                let _ = unsafe { FillRect(hdc, &rc, HBRUSH(GetStockObject(BLACK_BRUSH).0)) };
            }
            LRESULT(1)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            if !hdc.is_invalid() {
                let _ = unsafe { FillRect(hdc, &ps.rcPaint, HBRUSH(GetStockObject(BLACK_BRUSH).0)) };
                let _ = unsafe { EndPaint(hwnd, &ps) };
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_DWMCOMPOSITIONCHANGED => {
            rebuild_or_exit();
            LRESULT(0)
        }
        _ => {
            let is_taskbar = LOOP_STATE.with(|c| {
                c.borrow().as_ref().is_some_and(|s| s.taskbar_created_msg != 0 && msg == s.taskbar_created_msg)
            });
            if is_taskbar {
                rebuild_or_exit();
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

/// Hides the local system cursor via `Magnification.dll` (`MagShowSystemCursor(FALSE)`).
struct SystemCursorGuard {
    lib: HMODULE,
    uninit: unsafe extern "system" fn() -> BOOL,
    show_cursor: unsafe extern "system" fn(BOOL) -> BOOL,
}

impl SystemCursorGuard {
    fn hide() -> Option<Self> {
        unsafe {
            let lib = LoadLibraryW(w!("Magnification.dll")).ok()?;
            let (Some(init_raw), Some(uninit_raw), Some(show_raw)) = (
                GetProcAddress(lib, s!("MagInitialize")),
                GetProcAddress(lib, s!("MagUninitialize")),
                GetProcAddress(lib, s!("MagShowSystemCursor")),
            ) else {
                let _ = FreeLibrary(lib);
                return None;
            };
            let init: unsafe extern "system" fn() -> BOOL = std::mem::transmute(init_raw);
            let uninit: unsafe extern "system" fn() -> BOOL = std::mem::transmute(uninit_raw);
            let show_cursor: unsafe extern "system" fn(BOOL) -> BOOL = std::mem::transmute(show_raw);
            if !init().as_bool() {
                let _ = FreeLibrary(lib);
                return None;
            }
            if !show_cursor(BOOL(0)).as_bool() {
                let _ = uninit();
                let _ = FreeLibrary(lib);
                return None;
            }
            Some(Self { lib, uninit, show_cursor })
        }
    }
}

impl Drop for SystemCursorGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.show_cursor)(BOOL(1));
            let _ = (self.uninit)();
            let _ = FreeLibrary(self.lib);
        }
    }
}

/// Entry point for the `remote-control privacy-overlay` child process.
pub fn serve() -> Result<()> {
    ERR_EMITTED.with(|f| f.set(false));
    let res = serve_inner();
    if let Err(e) = &res && !ERR_EMITTED.with(Cell::get) {
        emit_line(&format!("ERR {}", format!("{e:#}").replace(['\r', '\n'], " ")));
    }
    res
}

fn serve_inner() -> Result<()> {
    let hinstance = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW")?;
    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.ok().unwrap_or_default(),
        hbrBackground: HBRUSH(unsafe { GetStockObject(BLACK_BRUSH) }.0),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    if unsafe { RegisterClassW(&wc) } == 0 {
        bail!("RegisterClassW failed");
    }
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let main_tid = unsafe { GetCurrentThreadId() };
    let windows = match enumerate_monitor_rects().and_then(|r| unsafe { create_and_show_windows(hinstance, &r) }) {
        Ok(w) => w,
        Err(e) => {
            let _ = unsafe { UnregisterClassW(CLASS_NAME, Some(hinstance.into())) };
            return Err(e);
        }
    };
    LOOP_STATE.with(|c| {
        *c.borrow_mut() = Some(OverlayLoopState { hinstance, taskbar_created_msg, windows, rebuilding: false });
    });

    // Start stdin watchdog BEFORE signaling READY so parent crash/QUIT exit is guaranteed.
    if let Err(e) = thread::Builder::new().name("privacy-overlay-stdin".into()).spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.trim().eq_ignore_ascii_case("QUIT") => break,
                Ok(_) if line.trim() == "HIDE_CURSOR" => {
                    let _ = unsafe { PostThreadMessageW(main_tid, WM_HIDE_CURSOR, WPARAM(0), LPARAM(0)) };
                }
                Ok(_) => {}
            }
        }
        if unsafe { PostThreadMessageW(main_tid, WM_QUIT, WPARAM(0), LPARAM(0)) }.is_err() {
            std::process::exit(0);
        }
    }) {
        let leftover = LOOP_STATE.with(|c| c.borrow_mut().take().map(|s| s.windows).unwrap_or_default());
        unsafe { destroy_windows(leftover) };
        let _ = unsafe { UnregisterClassW(CLASS_NAME, Some(hinstance.into())) };
        return Err(anyhow!("failed to start stdin watchdog: {e:#}"));
    }

    let mut cursor_guard: Option<SystemCursorGuard> = None;
    emit_line("READY");

    let mut msg = MSG::default();
    let result = loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            -1 => break Err(std::io::Error::last_os_error()).context("GetMessageW"),
            0 if msg.wParam.0 == 0 => break Ok(()),
            0 => break Err(anyhow!("display changed")),
            _ if msg.hwnd.is_invalid() && msg.message == WM_HIDE_CURSOR => {
                if cursor_guard.is_none() {
                    cursor_guard = SystemCursorGuard::hide();
                }
            }
            _ => unsafe {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            },
        }
    };
    let leftover = LOOP_STATE.with(|c| c.borrow_mut().take().map(|s| s.windows).unwrap_or_default());
    unsafe { destroy_windows(leftover) };
    drop(cursor_guard);
    let _ = unsafe { UnregisterClassW(CLASS_NAME, Some(hinstance.into())) };
    result
}

struct OwnedJob(HANDLE);
unsafe impl Send for OwnedJob {}
unsafe impl Sync for OwnedJob {}

impl OwnedJob {
    fn create_kill_on_close() -> Result<Self> {
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).context("CreateJobObjectW")?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            if let Err(e) = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const c_void, size) {
                let _ = CloseHandle(job);
                return Err(e).context("SetInformationJobObject");
            }
            Ok(Self(job))
        }
    }
    fn assign(&self, proc: HANDLE) -> Result<()> {
        unsafe { AssignProcessToJobObject(self.0, proc) }.context("AssignProcessToJobObject")
    }
    fn terminate(&self) {
        unsafe { let _ = TerminateJobObject(self.0, 1); }
    }
}

impl Drop for OwnedJob {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe { let _ = CloseHandle(self.0); }
        }
    }
}

enum OverlayChild {
    Service { proc: term_proc::Proc, stdin: Option<File> },
    User { child: Child, stdin: Option<ChildStdin>, job: Option<OwnedJob> },
}

impl OverlayChild {
    fn hide_cursor(&mut self) {
        match self {
            OverlayChild::Service { stdin: Some(s), .. } => {
                let _ = s.write_all(b"HIDE_CURSOR\n").and_then(|()| s.flush());
            }
            OverlayChild::User { stdin: Some(s), .. } => {
                let _ = s.write_all(b"HIDE_CURSOR\n").and_then(|()| s.flush());
            }
            _ => {}
        }
    }

    fn stop_and_kill(&mut self) {
        match self {
            OverlayChild::Service { proc, stdin } => {
                if let Some(mut s) = stdin.take() { let _ = s.write_all(b"QUIT\n").and_then(|()| s.flush()); }
                if unsafe { WaitForSingleObject(proc.handle(), STOP_WAIT_MS) != WAIT_OBJECT_0 } { proc.kill(); }
            }
            OverlayChild::User { child, stdin, job } => {
                if let Some(mut s) = stdin.take() { let _ = s.write_all(b"QUIT\n").and_then(|()| s.flush()); }
                let deadline = Instant::now() + Duration::from_millis(STOP_WAIT_MS as u64);
                let mut exited = false;
                while Instant::now() < deadline {
                    match child.try_wait() {
                        Ok(Some(_)) => { exited = true; break; }
                        Ok(None) => thread::sleep(Duration::from_millis(20)),
                        Err(_) => break,
                    }
                }
                if !exited {
                    if let Some(j) = job.as_ref() { j.terminate(); }
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

/// Parent-side guard managing the `privacy-overlay` child process lifecycle.
pub(crate) struct OverlayGuard {
    child: OverlayChild,
    alive: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl OverlayGuard {
    pub(crate) fn start(service: bool) -> Result<Self> {
        let mut guard = Self::start_staged(service)?;
        guard.hide_cursor();
        Ok(guard)
    }

    pub(crate) fn start_staged(service: bool) -> Result<Self> {
        let alive = Arc::new(AtomicBool::new(false));
        let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();

        let (mut child, stdout_reader, stderr_reader): (
            OverlayChild, Box<dyn std::io::Read + Send>, Box<dyn std::io::Read + Send>,
        ) = if service {
            let term_proc::Exec { proc, stdin, stdout, stderr, .. } =
                term_proc::self_piped("privacy-overlay").context("start privacy-overlay in console session")?;
            (OverlayChild::Service { proc, stdin: Some(stdin) }, Box::new(stdout), Box::new(stderr))
        } else {
            let exe = crate::install::live_exe()
                .or_else(|_| std::env::current_exe().map_err(anyhow::Error::from))
                .context("resolve executable for privacy-overlay")?;
            let mut proc_child = Command::new(&exe)
                .arg("privacy-overlay")
                .creation_flags(CREATE_NO_WINDOW.0)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
                .spawn()
                .with_context(|| format!("spawn {} privacy-overlay", exe.display()))?;
            let job = OwnedJob::create_kill_on_close()
                .and_then(|j| { j.assign(HANDLE(proc_child.as_raw_handle()))?; Ok(j) })
                .map_err(|e| log!("privacy-overlay: job guard unavailable: {e:#}"))
                .ok();
            let stdin = proc_child.stdin.take();
            let stdout = proc_child.stdout.take().ok_or_else(|| anyhow!("missing overlay stdout"))?;
            let stderr = proc_child.stderr.take().ok_or_else(|| anyhow!("missing overlay stderr"))?;
            (OverlayChild::User { child: proc_child, stdin, job }, Box::new(stdout), Box::new(stderr))
        };

        let _ = thread::Builder::new().name("privacy-overlay-err".into()).spawn(move || {
            for line in BufReader::new(stderr_reader).lines().map_while(Result::ok) {
                log!("privacy-overlay: {line}");
            }
        });
        let (alive_r, err_r) = (alive.clone(), last_error.clone());
        let _ = thread::Builder::new().name("privacy-overlay-out".into()).spawn(move || {
            let mut reader = BufReader::new(stdout_reader);
            let mut line = String::new();
            let mut ready_sent = false;
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        alive_r.store(false, Ordering::SeqCst);
                        if !ready_sent { let _ = ready_tx.send(Err(anyhow!("privacy-overlay exited before READY"))); }
                        break;
                    }
                    Ok(_) => match parse_overlay_signal(&line) {
                        OverlaySignal::Ready if !ready_sent => {
                            ready_sent = true;
                            alive_r.store(true, Ordering::SeqCst);
                            let _ = ready_tx.send(Ok(()));
                        }
                        OverlaySignal::Err(msg) => {
                            alive_r.store(false, Ordering::SeqCst);
                            *err_r.lock().unwrap() = Some(msg.clone());
                            if !ready_sent { let _ = ready_tx.send(Err(anyhow!("{msg}"))); }
                            break;
                        }
                        _ => {}
                    },
                }
            }
        });

        match ready_rx.recv_timeout(READY_TIMEOUT) {
            Ok(Ok(())) => Ok(Self { child, alive, last_error }),
            Ok(Err(e)) => { child.stop_and_kill(); Err(e) }
            Err(_) => { child.stop_and_kill(); bail!("privacy-overlay startup timed out after {}s", READY_TIMEOUT.as_secs()) }
        }
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub(crate) fn is_healthy(&self) -> bool {
        self.is_alive() && crate::desktop::user_desktop_shown()
    }

    pub(crate) fn hide_cursor(&mut self) {
        self.child.hide_cursor();
    }

    #[allow(dead_code)]
    pub(crate) fn last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap().clone()
    }

    pub(crate) fn stop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        self.child.stop_and_kill();
    }
}

impl Drop for OverlayGuard {
    fn drop(&mut self) {
        self.stop();
    }
}
