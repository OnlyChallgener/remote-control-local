use std::{path::PathBuf, sync::Mutex};

use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow},
    System::Threading::{AttachThreadInput, GetCurrentThreadId},
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{GetFocus, SetFocus},
        WindowsAndMessaging::*,
    },
};

use crate::{log, vp::letterbox};

use super::{WM_APP_FULLSCREEN, hwnd, install_hook, picture, pinned_display, refresh_cursor, set_focused};

/// Per-device viewer window placement kept in `%APPDATA%\remote-control\window.txt`:
/// `<device_id>\t<left>\t<top>\t<right>\t<bottom>\t<maximized 0|1>\t<fullscreen 0|1>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowPref {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    maximized: bool,
    fullscreen: bool,
}

const MIN_SAVED_WIN_W: i32 = 320;
const MIN_SAVED_WIN_H: i32 = 240;

pub(super) struct PlacementState {
    pref_device: Mutex<Option<String>>,
    /// Where the window was before it filled its display.
    full_wp: Mutex<Option<WINDOWPLACEMENT>>,
}

impl PlacementState {
    pub(super) const fn new() -> Self {
        Self { pref_device: Mutex::new(None), full_wp: Mutex::new(None) }
    }
}

fn window_pref_path() -> PathBuf {
    crate::quality::current().prefs.with_file_name("window.txt")
}

fn active_window_pref_device() -> Option<String> {
    if cfg!(feature = "preview") {
        return None;
    }
    let device = crate::quality::current_device_id().filter(|d| !d.is_empty() && d != "preview-device")?;
    // A popped-out window remembers its own place, per display it shows.
    Some(match pinned_display() {
        Some(display) => format!("{device}#{display}"),
        None => device,
    })
}

fn parse_window_pref_line(line: &str) -> Option<(&str, WindowPref)> {
    let f: Vec<&str> = line.trim_end().split('\t').collect();
    if (f.len() != 6 && f.len() != 7) || f[0].is_empty() {
        return None;
    }
    let left: i32 = f[1].parse().ok()?;
    let top: i32 = f[2].parse().ok()?;
    let right: i32 = f[3].parse().ok()?;
    let bottom: i32 = f[4].parse().ok()?;
    let maximized = match f[5] {
        "0" => false,
        "1" => true,
        _ => return None,
    };
    let fullscreen = match f.get(6).copied() {
        None | Some("0") => false,
        Some("1") => true,
        _ => return None,
    };
    if right - left < MIN_SAVED_WIN_W || bottom - top < MIN_SAVED_WIN_H {
        return None;
    }
    Some((f[0], WindowPref { left, top, right, bottom, maximized, fullscreen }))
}

fn format_window_pref_line(device: &str, p: WindowPref) -> String {
    format!(
        "{device}\t{}\t{}\t{}\t{}\t{}\t{}",
        p.left, p.top, p.right, p.bottom, p.maximized as u8, p.fullscreen as u8
    )
}

fn load_window_pref_from(path: &std::path::Path, device: &str) -> Option<WindowPref> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().filter_map(parse_window_pref_line).find(|(d, _)| *d == device).map(|(_, p)| p)
}

fn load_window_pref(device: &str) -> Option<WindowPref> {
    load_window_pref_from(&window_pref_path(), device)
}

fn save_window_pref_to(path: &std::path::Path, device: &str, pref: WindowPref) {
    if device.is_empty() || pref.right - pref.left < MIN_SAVED_WIN_W || pref.bottom - pref.top < MIN_SAVED_WIN_H {
        return;
    }
    let res = crate::store::update_locked(path, |current| {
        let mut entries: Vec<(String, WindowPref)> = current
            .map(|text| {
                text.lines()
                    .filter_map(parse_window_pref_line)
                    .map(|(d, p)| (d.to_string(), p))
                    .collect()
            })
            .unwrap_or_default();
        if let Some((_, existing)) = entries.iter_mut().find(|(d, _)| d == device) {
            if *existing == pref {
                return None;
            }
            *existing = pref;
        } else {
            entries.push((device.to_string(), pref));
        }
        let mut out = String::new();
        for (d, p) in entries {
            out.push_str(&format_window_pref_line(&d, p));
            out.push('\n');
        }
        Some(out.into_bytes())
    });
    if let Err(e) = res {
        log!("window pref save: {e:#}");
    }
}

/// Clamps a saved window rectangle into `work` (the active monitor's work area)
/// so unplugging an external monitor never spawns an off-screen window.
fn clamp_rect_to_work_area(rc: RECT, work: RECT) -> RECT {
    let work_w = (work.right - work.left).max(1);
    let work_h = (work.bottom - work.top).max(1);
    let min_w = MIN_SAVED_WIN_W.min(work_w);
    let min_h = MIN_SAVED_WIN_H.min(work_h);
    let w = (rc.right - rc.left).clamp(min_w, work_w);
    let h = (rc.bottom - rc.top).clamp(min_h, work_h);
    let max_left = (work.right - w).max(work.left);
    let max_top = (work.bottom - h).max(work.top);
    let left = rc.left.clamp(work.left, max_left);
    let top = rc.top.clamp(work.top, max_top);
    RECT { left, top, right: left + w, bottom: top + h }
}

fn clamp_pref_to_nearest_monitor(pref: WindowPref) -> RECT {
    let saved = RECT { left: pref.left, top: pref.top, right: pref.right, bottom: pref.bottom };
    unsafe {
        let mon = MonitorFromRect(&saved, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            return clamp_rect_to_work_area(saved, mi.rcWork);
        }
    }
    saved
}

pub(super) fn resolve_initial_placement(default_w: i32, default_h: i32) -> (i32, i32, i32, i32, bool, bool) {
    let win = crate::window::current_instance();
    let pref_device = active_window_pref_device();
    *win.placement.pref_device.lock().unwrap_or_else(|e| e.into_inner()) = pref_device.clone();
    let saved_pref = pref_device.as_deref().and_then(load_window_pref);
    if let Some(pref) = saved_pref {
        let clamped = clamp_pref_to_nearest_monitor(pref);
        (
            clamped.left,
            clamped.top,
            clamped.right - clamped.left,
            clamped.bottom - clamped.top,
            pref.maximized,
            pref.fullscreen,
        )
    } else {
        (CW_USEDEFAULT, CW_USEDEFAULT, default_w, default_h, false, false)
    }
}

pub(super) fn save_current_window_pref(hwnd: HWND) {
    let win = crate::window::current_instance();
    let full_wp = win.placement.full_wp.lock().unwrap_or_else(|e| e.into_inner()).take();
    let is_fullscreen = full_wp.is_some();
    let Some(device) = win.placement.pref_device.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let wp = if let Some(saved_wp) = full_wp {
        saved_wp
    } else {
        let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if unsafe { GetWindowPlacement(hwnd, &mut wp) }.is_err() {
            return;
        }
        wp
    };
    // `rcNormalPosition` is in workspace coordinates; convert to screen coordinates
    // so top/left taskbars do not cause drift across sessions.
    let mut rc = wp.rcNormalPosition;
    unsafe {
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(mon, &mut mi).as_bool() {
            let dx = mi.rcWork.left - mi.rcMonitor.left;
            let dy = mi.rcWork.top - mi.rcMonitor.top;
            rc.left += dx;
            rc.right += dx;
            rc.top += dy;
            rc.bottom += dy;
        }
    }
    let maximized = wp.showCmd == SW_SHOWMAXIMIZED.0 as u32
        || (wp.showCmd == SW_SHOWMINIMIZED.0 as u32 && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);
    let pref = WindowPref {
        left: rc.left,
        top: rc.top,
        right: rc.right,
        bottom: rc.bottom,
        maximized,
        fullscreen: is_fullscreen,
    };
    save_window_pref_to(&window_pref_path(), &device, pref);
}

/// Shows the newly created session window in front: passes through `STARTUPINFO`,
/// asks Windows for foreground focus, and if Windows' foreground lock blocks it
/// (e.g. user switched apps while waiting for remote consent), briefly attaches
/// to the foreground thread or bounces topmost Z-order so it never opens behind.
pub(super) fn bring_to_foreground(hwnd: HWND, maximized: bool) {
    unsafe {
        let show_cmd = if maximized { SW_SHOWMAXIMIZED } else { SW_SHOW };
        let _ = ShowWindow(hwnd, show_cmd);
        let _ = ShowWindow(hwnd, show_cmd);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return;
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_invalid() { GetWindowThreadProcessId(fg, None) } else { 0 };
        if fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool() {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
        if GetForegroundWindow() != hwnd {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

/// Shows a window that must not take the front: it appears where it is and
/// flashes in the taskbar, so it is noticed without interrupting the user.
pub(super) fn show_quietly(hwnd: HWND, maximized: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if maximized {
            // Every show command that maximizes the window also activates it.
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                let mon = MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    let a = mi.rcWork;
                    super::ui_ctx().local.quiet_maximized.set(true);
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOP),
                        a.left,
                        a.top,
                        a.right - a.left,
                        a.bottom - a.top,
                        SWP_NOACTIVATE,
                    );
                }
            }
        }
        // A window shown this way is never activated, so it sees no WM_ACTIVATE
        // and would keep believing it has the front: the gamepad thread takes
        // that as a reason to poll the same pad from two windows at once.
        set_focused(false);
        // Flashing once is gone before the eye is on it; a few flashes in the
        // taskbar catch the eye, and stop on their own if nobody looks. The
        // count is only read when FLASHW_TIMER is set: without it the window is
        // reversed once and left that way.
        let fi = FLASHWINFO {
            cbSize: size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_ALL | FLASHW_TIMER,
            uCount: 3,
            dwTimeout: 0,
        };
        let _ = FlashWindowEx(&fi);
    }
}

/// Recheck on the owner thread. An actual Present or a system transition requests
/// this, not every WM_SIZE, so SetWindowPos cannot feed back into an endless resize.
pub(crate) fn request_picture_fit() {
    let window = hwnd();
    if !window.is_invalid() {
        unsafe { let _ = PostMessageW(Some(window), super::WM_APP_FIT_PICTURE, WPARAM(0), LPARAM(0)); }
    }
}

pub(super) fn aspect_rect(hwnd: HWND, r: RECT, how: super::aspect::Resize) -> Option<RECT> {
    use super::aspect::{constrain, Resize};
    let ctx=super::ui_ctx();
    let win=crate::window::current_instance();
    let source=win.view_scale.lock().unwrap().source?;
    unsafe {
        if !super::aspect::may_fit(fullscreen(), IsZoomed(hwnd).as_bool(), IsIconic(hwnd).as_bool(),
                                  super::no_display() || super::boss_hidden()) { return None; }
        let mut outer=RECT::default();
        let mut client=RECT::default();
        GetWindowRect(hwnd,&mut outer).ok()?;
        GetClientRect(hwnd,&mut client).ok()?;
        if client.right<=0 || client.bottom<=0 { return None; }
        // NCCALCSIZE removes the native top caption. Measure the actual invisible
        // resize borders rather than adding the standard Win32 caption a second time.
        let chrome=(outer.right-outer.left-client.right,
                    outer.bottom-outer.top-client.bottom+caption_px(hwnd));
        let mon=MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST);
        let mut mi=MONITORINFO { cbSize:size_of::<MONITORINFO>() as u32,..Default::default() };
        if !GetMonitorInfoW(mon,&mut mi).as_bool(){return None;}
        if ctx.local.quiet_maximized.get() && outer == mi.rcWork && how==Resize::Fit {
            return None; // non-activating maximization deliberately uses work-area bounds
        }
        let mut wanted=r;
        let dims = super::aspect::fit_budget(ctx.local.normal_fit_box.get(), (r.right-r.left, r.bottom-r.top));
        if how==Resize::Fit {
            wanted.right=wanted.left.saturating_add(dims.0);
            wanted.bottom=wanted.top.saturating_add(dims.1);
        }
        let dpi=GetDpiForWindow(hwnd).max(96);
        let min=(windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CXMINTRACK,dpi).max(MIN_SAVED_WIN_W),
                 windows::Win32::UI::HiDpi::GetSystemMetricsForDpi(SM_CYMINTRACK,dpi).max(MIN_SAVED_WIN_H));
        let result=constrain(wanted,mi.rcWork,chrome,min,source,how)?;
        let applied = (result.right - result.left, result.bottom - result.top);
        let budget = if how == Resize::Fit { dims } else { applied };
        ctx.local.normal_fit_box.set(Some(super::aspect::FitBox { budget, applied }));
        if how != Resize::Fit { ctx.local.quiet_maximized.set(false); }
        Some(result)
    }
}

pub(super) fn fit_normal_on_ui(hwnd: HWND) {
    if super::ui_ctx().local.moving_window.get() { return; }
    unsafe {
        let mut outer=RECT::default();
        if GetWindowRect(hwnd,&mut outer).is_err(){return;}
        if let Some(r)=aspect_rect(hwnd,outer,super::aspect::Resize::Fit) && r!=outer {
            let _=SetWindowPos(hwnd,None,r.left,r.top,r.right-r.left,r.bottom-r.top,SWP_NOZORDER|SWP_NOACTIVATE);
        }
    }
}

/// The picture fills the window below the title bar, or all of it in full screen.
pub(super) fn place_picture(hwnd: HWND) {
    let pic = picture();
    if pic.is_invalid() {
        return;
    }
    let mut c = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut c);
        let top = if fullscreen() { 0 } else { caption_px(hwnd) };
        let height=(c.bottom - top).max(1);
        let mut old = RECT::default();
        if GetClientRect(pic,&mut old).is_ok() && (old.right,old.bottom)!=(c.right,height) {
            crate::view_scale::viewport_changed(pic);
            super::invalidate_absolute_position();
        }
        let _ = MoveWindow(pic, 0, top, c.right, height, true);
    }
    refresh_cursor(pic);
}

pub(super) fn caption_px(hwnd: HWND) -> i32 {
    crate::toolbar::CAPTION * unsafe { GetDpiForWindow(hwnd) }.max(96) as i32 / 96
}

/// A client size that fits 85% of the screen's work area with the stream's aspect.
pub fn initial_client_size(stream: (u32, u32)) -> (u32, u32) {
    let mut work = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut work as *mut RECT as *mut _), Default::default());
    }
    let avail = (((work.right - work.left) as f64 * 0.85) as u32, ((work.bottom - work.top) as f64 * 0.85) as u32);
    let r = letterbox(stream, avail);
    ((r.right - r.left).max(320) as u32, (r.bottom - r.top).max(180) as u32)
}

pub fn fullscreen() -> bool {
    let win = crate::window::current_instance();
    win.placement.full_wp.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The window fills its display without a frame, or gets its frame back.
pub fn toggle_fullscreen() {
    let hwnd = hwnd();
    if hwnd.is_invalid() {
        return;
    }
    let ui_tid = unsafe { GetWindowThreadProcessId(hwnd, None) };
    if ui_tid != 0 && unsafe { GetCurrentThreadId() } != ui_tid {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_FULLSCREEN, WPARAM(0), LPARAM(0));
        }
        return;
    }
    toggle_fullscreen_on_ui(hwnd);
}

pub(super) fn toggle_fullscreen_on_ui(hwnd: HWND) {
    let win = crate::window::current_instance();
    let before = win.placement.full_wp.lock().unwrap_or_else(|e| e.into_inner()).take();
    let visible = if super::boss_hidden() { WINDOW_STYLE(0) } else { WS_VISIBLE };
    unsafe {
        match before {
            Some(wp) => {
                SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN | visible).0 as isize);
                let _ = SetWindowPlacement(hwnd, &wp);
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
                request_picture_fit();
                log!("full screen off");
            }
            None => {
                let mut wp = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
                let _ = GetWindowPlacement(hwnd, &mut wp);
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
                let r = mi.rcMonitor;
                *win.placement.full_wp.lock().unwrap_or_else(|e| e.into_inner()) = Some(wp);
                SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | WS_CLIPCHILDREN | visible).0 as isize);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOP),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_FRAMECHANGED,
                );
                if GetForegroundWindow() == hwnd {
                    let pic = picture();
                    if !pic.is_invalid() && GetFocus() != pic {
                        let _ = SetFocus(Some(pic));
                    }
                    install_hook();
                }
                log!("full screen on");
            }
        }
    }
    place_picture(hwnd);
    crate::toolbar::refresh();
}

#[cfg(test)]
mod tests {
    use super::{
        WindowPref, clamp_rect_to_work_area, load_window_pref_from, parse_window_pref_line, save_window_pref_to,
    };
    use windows::Win32::Foundation::RECT;

    #[test]
    fn window_pref_round_trip_and_isolation() {
        let dir = std::env::temp_dir().join(format!("rc-winpref-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("window.txt");
        let _ = std::fs::remove_file(&path);

        let p1 = WindowPref { left: 100, top: 80, right: 1380, bottom: 800, maximized: false, fullscreen: false };
        let p2 = WindowPref { left: 2000, top: 40, right: 3280, bottom: 900, maximized: true, fullscreen: true };
        save_window_pref_to(&path, "host-a", p1);
        save_window_pref_to(&path, "host-b", p2);

        assert_eq!(load_window_pref_from(&path, "host-a"), Some(p1));
        assert_eq!(load_window_pref_from(&path, "host-b"), Some(p2));
        assert_eq!(load_window_pref_from(&path, "host-c"), None);

        // Updating host-a keeps host-b untouched.
        let p1_new = WindowPref { left: 200, top: 120, right: 1400, bottom: 840, maximized: true, fullscreen: false };
        save_window_pref_to(&path, "host-a", p1_new);
        assert_eq!(load_window_pref_from(&path, "host-a"), Some(p1_new));
        assert_eq!(load_window_pref_from(&path, "host-b"), Some(p2));

        // Legacy 6-column format (without fullscreen flag) still parses with fullscreen=false.
        assert_eq!(
            parse_window_pref_line("legacy-host\t10\t20\t1290\t740\t1"),
            Some(("legacy-host", WindowPref { left: 10, top: 20, right: 1290, bottom: 740, maximized: true, fullscreen: false }))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clamp_rect_keeps_disconnected_and_oversized_windows_visible() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };

        // Window previously on an unplugged right-hand external monitor.
        let offscreen = RECT { left: 2560, top: 100, right: 3840, bottom: 900 };
        let clamped = clamp_rect_to_work_area(offscreen, work);
        assert_eq!(clamped.right - clamped.left, 1280);
        assert_eq!(clamped.bottom - clamped.top, 800);
        assert!(clamped.left >= work.left && clamped.right <= work.right);
        assert!(clamped.top >= work.top && clamped.bottom <= work.bottom);

        // Window larger than current laptop screen shrinks to fit work area.
        let huge = RECT { left: -500, top: -200, right: 3000, bottom: 2000 };
        let shrunk = clamp_rect_to_work_area(huge, work);
        assert_eq!(shrunk.left, 0);
        assert_eq!(shrunk.top, 0);
        assert_eq!(shrunk.right, 1920);
        assert_eq!(shrunk.bottom, 1040);
    }

    #[test]
    fn window_pref_concurrent_saves_preserve_all_displays() {
        let dir = std::env::temp_dir().join(format!("rc-winpref-conc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("window.txt");

        let handles: Vec<_> = (0..6)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let pref = WindowPref {
                        left: 100 + i * 50,
                        top: 80 + i * 30,
                        right: 1100 + i * 50,
                        bottom: 780 + i * 30,
                        maximized: i % 2 == 1,
                        fullscreen: i % 3 == 0,
                    };
                    save_window_pref_to(&path, &format!("host-a#disp-{i}"), pref);
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        for i in 0..6 {
            let expected = WindowPref {
                left: 100 + i * 50,
                top: 80 + i * 30,
                right: 1100 + i * 50,
                bottom: 780 + i * 30,
                maximized: i % 2 == 1,
                fullscreen: i % 3 == 0,
            };
            assert_eq!(load_window_pref_from(&path, &format!("host-a#disp-{i}")), Some(expected));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
