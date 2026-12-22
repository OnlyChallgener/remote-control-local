//! Independent non-activating Windows file receipt popup.
use std::{cell::RefCell, path::PathBuf, time::{Duration, Instant}};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::{PCWSTR, w},
};

use crate::{gdi::{Canvas, coverage, inside, rect, rgb, scale}, i18n::tr};

const CLASS: PCWSTR = w!("remote-control-received-file");
const LIFE: Duration = Duration::from_secs(6);
const WIDTH: i32 = 312;
const HEIGHT: i32 = 110;
const INSET: i32 = 8;
const CLOSE: [i32; 4] = [277, 8, 303, 34];
const OPEN: [i32; 4] = [188, 68, 298, 97];
const CARD: [i32; 4] = [4, 4, 308, 104];

struct Notice {
    hwnd: HWND,
    folder: Option<PathBuf>,
    remaining: Duration,
    tick: Instant,
}

thread_local! {
    static NOTICE: RefCell<Option<Notice>> = const { RefCell::new(None) };
}

pub(super) fn active() -> bool {
    NOTICE.with(|slot| slot.borrow().is_some())
}

pub(super) fn close() {
    // DestroyWindow synchronously invokes the window procedure; do not hold a RefCell borrow.
    let hwnd = NOTICE.with(|slot| slot.borrow_mut().take().map(|state| state.hwnd));
    if let Some(hwnd) = hwnd { let _ = unsafe { DestroyWindow(hwnd) }; }
}

pub(super) fn show(tray: HWND, batch: &crate::files::progress::SavedBatch) -> bool {
    let folder = batch.open_target().map(std::path::Path::to_owned);
    let count = batch.count();
    let monitor = unsafe {
        MonitorFromWindow(super::window().unwrap_or(tray), MONITOR_DEFAULTTONEAREST)
    };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() { return false; }
    let work = info.rcWork;
    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else { return false };
    let class = WNDCLASSW {
        hInstance: module.into(), lpszClassName: CLASS, lpfnWndProc: Some(wndproc),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        ..Default::default()
    };
    unsafe { RegisterClassW(&class) };
    let popup_title = windows::core::HSTRING::from(crate::release::display_name());
    let Ok(hwnd) = (unsafe {
        CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            CLASS, &popup_title, WS_POPUP, work.left + 1, work.top + 1, 1, 1,
            None, None, Some(module.into()), None)
    }) else { return false };
    let s = scale(hwnd);
    let (w, h) = (s(WIDTH), s(HEIGHT));
    let (x, y) = position(work, w, h, s(INSET));
    let mut canvas = Canvas::offscreen(w, h, rgb(0xf5faff));
    let title = canvas.font_weight(s(16), 600);
    let path = canvas.font(s(12), false);
    let button = canvas.font_weight(s(13), 600);
    let title_text = if count == 1 { tr("文件已接收", "File received").to_owned() }
        else { format!("{} · ×{count}", tr("文件已接收", "Files received")) };
    canvas.circle(s(26), s(24), s(11), Some(rgb(0xe3efff)), None);
    canvas.lines(&[(s(21) as f32, s(24) as f32), (s(25) as f32, s(28) as f32), (s(31) as f32, s(20) as f32)],
        s(2) as f32, rgb(0x225fd4));
    canvas.text(&rect(s(44), s(12), s(267), s(36)), &title_text, title, rgb(0x20304b), false);
    canvas.text(&rect(s(16), s(40), s(295), s(63)), &batch.locations(), path, rgb(0x5b6681), false);
    if folder.is_some() {
        let open = scaled_rect(&s, OPEN);
        canvas.round(&open, s(8), Some(rgb(0xe6efff)), None);
        canvas.text(&open, tr("打开文件夹", "Open folder"), button, rgb(0x225fd4), true);
    }
    canvas.text(&scaled_rect(&s, CLOSE), "×", title, rgb(0x69738c), true);
    let card = CARD.map(|p| s(p) as f32);
    let shadow_card = [card[0] - 2.0, card[1] + 2.0, card[2] + 2.0, card[3] + 5.0];
    canvas.present_layered_with(hwnd, x, y, |x, y, color| {
        let a = coverage(card, s(14) as f32, x, y);
        if a > 0.0 { (color.map(|channel| channel * 0.96 * a), a * 0.96) }
        else { { let a = 0.14 * coverage(shadow_card, s(15) as f32, x, y); ([15.0*a, 33.0*a, 61.0*a], a) } }
    });
    let mut actual = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut actual) }.is_err()
        || actual.left != x || actual.top != y || actual.right - actual.left != w
        || unsafe { SetTimer(Some(hwnd), 1, 100, None) } == 0
    {
        let _ = unsafe { DestroyWindow(hwnd) };
        return false;
    }
    NOTICE.with(|slot| *slot.borrow_mut() = Some(Notice { hwnd, folder, remaining: LIFE, tick: Instant::now() }));
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    true
}

fn position(work: RECT, w: i32, h: i32, margin: i32) -> (i32, i32) {
    ((work.right - w - margin).max(work.left), (work.bottom - h - margin).max(work.top))
}

fn countdown(remaining: Duration, elapsed: Duration, hover: bool) -> Duration {
    if hover { remaining } else { remaining.saturating_sub(elapsed) }
}

fn scaled_rect(scale: &impl Fn(i32) -> i32, [l, t, r, b]: [i32; 4]) -> RECT {
    rect(scale(l), scale(t), scale(r), scale(b))
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER if wp.0 == 1 => {
            let mut bounds = RECT::default();
            let mut cursor = POINT::default();
            let hover = unsafe { GetWindowRect(hwnd, &mut bounds).is_ok() && GetCursorPos(&mut cursor).is_ok() }
                && inside(&bounds, cursor.x, cursor.y);
            let expired = NOTICE.with(|slot| {
                let mut slot = slot.borrow_mut();
                let Some(state) = slot.as_mut().filter(|state| state.hwnd == hwnd) else { return true };
                let now = Instant::now();
                state.remaining = countdown(state.remaining, now.duration_since(state.tick), hover);
                state.tick = now;
                state.remaining.is_zero()
            });
            if expired {
                close();
                super::post_balloon(super::WM_TRAY_FILES);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let x = lp.0 as u16 as i16 as i32;
            let y = (lp.0 >> 16) as u16 as i16 as i32;
            let s = scale(hwnd);
            let folder = NOTICE.with(|slot| slot.borrow().as_ref().and_then(|state| state.folder.clone()));
            let open = folder.is_some() && inside(&scaled_rect(&s, OPEN), x, y);
            if open || inside(&scaled_rect(&s, CLOSE), x, y) {
                if open {
                    if let Some(folder) = folder { let _ = super::open_received_folder(&folder); }
                }
                close();
                super::post_balloon(super::WM_TRAY_FILES);
            }
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            let _ = unsafe { KillTimer(Some(hwnd), 1) };
            NOTICE.with(|slot| {
                if slot.borrow().as_ref().is_some_and(|state| state.hwnd == hwnd) { slot.borrow_mut().take(); }
            });
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_popup_stays_at_screen_work_area_lower_right() {
        assert_eq!(position(rect(0, 0, 1920, 1032), 312, 110, 8), (1600, 914));
        assert_eq!(position(rect(-1680, -120, 0, 900), 468, 165, 12), (-480, 723));
        assert_eq!(position(rect(-20, -50, 20, 30), 312, 110, 8), (-20, -50));
    }

    #[test]
    fn file_popup_closes_after_six_unhovered_seconds() {
        let t = countdown(LIFE, Duration::from_secs(2), false);
        assert_eq!(t, Duration::from_secs(4));
        let t = countdown(t, Duration::from_secs(27), true);
        assert_eq!(t, Duration::from_secs(4));
        assert!(countdown(t, Duration::from_secs(4), false).is_zero());
    }
}
