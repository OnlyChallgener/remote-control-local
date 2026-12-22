//! A notice over the picture for a few seconds, in a window of its own that
//! takes neither the mouse nor the keys (game mouse: how to get out of it).
//! It shows in full screen too, where the title bar is not there to read.
use super::*;
use crate::gdi::{self, Canvas, rect, rgb};

const CLASS: PCWSTR = w!("remote-control-notice");
const HIDE_TIMER: usize = 1;
const BG: u32 = 0x1f2228;

pub(crate) struct NoticeState {
    hwnd: Cell<HWND>,
}

impl NoticeState {
    pub(crate) fn new() -> Self {
        Self {
            hwnd: Cell::new(HWND(std::ptr::null_mut())),
        }
    }
}

fn forget(hwnd: HWND) {
    let native_ctx = crate::window::ui_ctx();
    if native_ctx.notice.hwnd.get() == hwnd {
        native_ctx.notice.hwnd.set(HWND::default());
    }
}

/// The notice window, made on first use (again if its owner is not `owner`).
fn window_for(owner: HWND) -> Option<HWND> {
    let native_ctx = crate::window::ui_ctx();
    unsafe {
        let h = native_ctx.notice.hwnd.get();
        if !h.is_invalid() && IsWindow(Some(h)).as_bool() && GetWindow(h, GW_OWNER).ok() == Some(owner) {
            return Some(h);
        }
        if !h.is_invalid() && IsWindow(Some(h)).as_bool() {
            let _ = DestroyWindow(h);
        }
        let inst = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSW { lpfnWndProc: Some(notice_proc), hInstance: inst.into(), lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            None,
            WS_POPUP,
            0,
            0,
            1,
            1,
            Some(owner),
            None,
            Some(inst.into()),
            None,
        )
        .ok()?;
        native_ctx.notice.hwnd.set(h);
        Some(h)
    }
}

/// Shows `title` over `line`, centred near the top of the picture, for `shown`.
pub(super) fn show(title: &str, line: &str, shown: Duration) {
    show_inner(title, line, Some(shown));
}

/// Shows `title` over `line` until `hide()` or another notice replaces it.
pub(super) fn show_persistent(title: &str, line: &str) {
    show_inner(title, line, None);
}

fn show_inner(title: &str, line: &str, shown: Option<Duration>) {
    let (owner, pic) = (hwnd(), picture());
    let mut r = RECT::default();
    if owner.is_invalid() || pic.is_invalid() || unsafe { GetWindowRect(pic, &mut r) }.is_err() {
        return;
    }
    let Some(h) = window_for(owner) else { return };
    let px = gdi::scale(pic);
    let w = {
        let mut c = Canvas::offscreen(1, 1, rgb(BG));
        let (ft, fl) = (c.font(px(16), true), c.font(px(13), false));
        (c.text_width(title, ft).max(c.text_width(line, fl)) + px(48)).min((r.right - r.left - px(16)).max(px(120)))
    };
    let ht = px(68);
    let x = r.left + (r.right - r.left - w) / 2;
    let y = r.top + ((r.bottom - r.top) / 5).max(px(56));
    let mut c = Canvas::offscreen(w, ht, rgb(BG));
    let (ft, fl) = (c.font(px(16), true), c.font(px(13), false));
    c.text(&rect(px(12), px(12), w - px(12), px(36)), title, ft, rgb(0xffffff), true);
    c.text(&rect(px(12), px(38), w - px(12), px(58)), line, fl, rgb(0xd2d6de), true);
    let card = [0.0, 0.0, w as f32, ht as f32];
    let radius = px(12) as f32;
    c.present_layered_with(h, x, y, |x, y, rgb| (rgb, 0.94 * gdi::coverage(card, radius, x, y)));
    unsafe {
        let _ = KillTimer(Some(h), HIDE_TIMER);
        let _ = SetWindowPos(h, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        if let Some(shown) = shown {
            SetTimer(Some(h), HIDE_TIMER, shown.as_millis().min(u32::MAX as u128) as u32, None);
        }
    }
}

pub(super) fn hide() {
    let native_ctx = crate::window::ui_ctx();
    let h = native_ctx.notice.hwnd.get();
    if !h.is_invalid() {
        unsafe {
            let _ = KillTimer(Some(h), HIDE_TIMER);
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

unsafe extern "system" fn notice_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER if wp.0 == HIDE_TIMER => {
            hide();
            LRESULT(0)
        }
        // Gone with its owner: never touch the handle again (it may be reused).
        WM_NCDESTROY => {
            forget(hwnd);
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[test]
fn notice_is_thread_local_and_only_its_own_destroy_clears_it() {
    let native_ctx = crate::window::ui_ctx();
    native_ctx.notice.hwnd.set(HWND_MESSAGE);
    std::thread::spawn(|| assert!(crate::window::ui_ctx().notice.hwnd.get().is_invalid())).join().unwrap();
    forget(HWND_BOTTOM);
    assert_eq!(native_ctx.notice.hwnd.get(), HWND_MESSAGE);
    forget(HWND_MESSAGE);
    assert!(native_ctx.notice.hwnd.get().is_invalid());
}
