use std::sync::atomic::Ordering;

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        BLACK_BRUSH, BeginPaint, EndPaint, FillRect, GetStockObject, HBRUSH, InvalidateRect, PAINTSTRUCT,
        ScreenToClient,
    },
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Input::KeyboardAndMouse::{GetCapture, SetFocus, VK_ESCAPE},
        WindowsAndMessaging::*,
    },
};

use crate::{proto::Msg, theme};

use super::{
    WM_APP_CURSOR, WM_APP_FULLSCREEN, WM_APP_GAME_MOUSE,
    WM_APP_LOCK_KEYS, WM_APP_POINT, active, bump_gamepad_resync, button, captured,
    caption_px, clear_built_cursors, clear_router, clear_window_props, deactivate, fullscreen, game_mouse,
    hand_pointer_in, handle_app_cursor, install_hook, key, lock_keys_pending, mouse_down_outside_picture,
    mouse_move, picture, place_picture, refresh_cursor, release_mouse_capture,
    release_on_focus_loss, releasing_capture, remove_hook, save_current_window_pref, send, set_cursor,
    set_focused, should_release_mouse_capture, sync_lock_keys, toggle_fullscreen_on_ui,
};

#[cfg(feature = "preview")]
use super::{name, no_display, toggle_fullscreen};

#[cfg(feature = "preview")]
fn paint_preview_desktop(hwnd: HWND) {
    use crate::gdi::{Canvas, rect, rgb};
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    let (w, h) = (r.right.max(1), r.bottom.max(1));
    let px = crate::gdi::scale(hwnd);
    let mut c = Canvas::begin_top(hwnd, rgb(0x161b26), h);
    if no_display() {
        return;
    }
    // Soft dusk-blue multi-band wallpaper so dark-glass alpha shows clearly.
    let bands = 16;
    for i in 0..bands {
        let y0 = h * i / bands;
        let y1 = h * (i + 1) / bands;
        let t = i as f32 / (bands - 1) as f32;
        let mix = |a: u32, b: u32| (a as f32 + (b as f32 - a as f32) * t).round() as u32;
        let col = (mix(0x1e, 0x2b) << 16) | (mix(0x28, 0x3b) << 8) | mix(0x42, 0x5c);
        c.fill(&rect(0, y0, w, y1), rgb(col));
    }
    // Simulated desktop app window in the middle.
    let mw = (w * 3 / 5).clamp(px(360), px(760)).min(w - px(48));
    let mh = (h * 3 / 5).clamp(px(220), px(460)).min(h - px(96));
    let ml = (w - mw) / 2;
    let mt = (h - px(44) - mh) / 2;
    let win_r = rect(ml, mt, ml + mw, mt + mh);
    c.round(&win_r, px(12), Some(rgb(0xf4f5f8)), Some((rgb(0xd4d8e2), 1)));
    let bar_h = px(32);
    c.fill(&rect(ml + 1, mt + bar_h, ml + mw - 1, mt + bar_h + 1), rgb(0xe1e4ec));
    let f = c.font(px(12), false);
    let title = format!("{} — 模拟远程桌面（按 F11 可切换全屏预览）", name());
    c.text(&rect(ml + px(14), mt, ml + mw - px(14), mt + bar_h), &title, f, rgb(0x3a3d47), false);
    // Subtle mock document lines inside the remote window.
    for row in 0..6 {
        let ly = mt + bar_h + px(22) + row * px(22);
        if ly + px(10) >= win_r.bottom - px(16) {
            break;
        }
        let frac = [72, 58, 84, 46, 68, 52][row as usize];
        let lw = (mw - px(40)) * frac / 100;
        c.round(&rect(ml + px(20), ly, ml + px(20) + lw, ly + px(9)), px(4), Some(rgb(0xe2e5ee)), None);
    }
    // Bottom taskbar strip.
    let tb_h = px(42);
    c.fill(&rect(0, h - tb_h, w, h), rgb(0x14171f));
    c.fill(&rect(0, h - tb_h, w, h - tb_h + 1), rgb(0x2a2f3c));
    let pill_w = px(180);
    c.round(
        &rect((w - pill_w) / 2, h - tb_h + px(8), (w + pill_w) / 2, h - px(8)),
        px(6),
        Some(rgb(0x232836)),
        None,
    );
}

pub(super) unsafe extern "system" fn picture_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    crate::window::dispatch_ui(hwnd, msg, wparam, lparam, picture_proc_message)
}

unsafe fn picture_proc_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    #[cfg(feature = "preview")]
    if win.preview_mode.load(Ordering::Relaxed) {
        match msg {
            WM_PAINT => {
                paint_preview_desktop(hwnd);
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_SIZE => {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if !crate::toolbar::wants_keyboard() && !crate::toolbar::has_popup() {
                    if wparam.0 == windows::Win32::UI::Input::KeyboardAndMouse::VK_F11.0 as usize
                        || (wparam.0 == VK_ESCAPE.0 as usize && fullscreen())
                    {
                        toggle_fullscreen();
                        return LRESULT(0);
                    }
                }
            }
            _ => {}
        }
    }
    match msg {
        WM_INPUT => {
            game_mouse::raw(lparam);
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_TIMER if wparam.0 == game_mouse::TIMER => game_mouse::flush(),
        WM_MOUSEMOVE => {
            if should_release_mouse_capture(unsafe { GetCapture() } == hwnd, wparam.0) {
                release_mouse_capture();
            }
            // A menu, window move or off-picture pointer may have deferred the host hint.
            game_mouse::sync_auto();
            if !game_mouse::active() && active() && !crate::toolbar::has_popup()
                && !crate::toolbar::has_modal_popup() && let Some(s) = win.state.get()
                && let Some(pos) = mouse_move(hwnd, lparam)
            {
                s.queue_pointer(pos, None);
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP
        | WM_XBUTTONDOWN | WM_XBUTTONUP => {
            if matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP)
                && should_release_mouse_capture(unsafe { GetCapture() } == hwnd, wparam.0)
            {
                release_mouse_capture();
            }
            if matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) {
                if crate::toolbar::dismiss() {
                    super::invalidate_absolute_position();
                    let bit = match msg {
                        WM_LBUTTONDOWN => 1u8 << 0,
                        WM_RBUTTONDOWN => 1u8 << 1,
                        _ => 1u8 << 2,
                    };
                    native_ctx.input.skip_up.set(native_ctx.input.skip_up.get() | bit);
                    refresh_cursor(hwnd);
                    return LRESULT(0);
                }
                if crate::toolbar::has_modal_popup() {
                    return LRESULT(0);
                }
            }
            if crate::toolbar::has_modal_popup() || crate::toolbar::has_popup() {
                return LRESULT(0);
            }
            button(hwnd, msg, wparam, lparam);
            if matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONUP) {
                return LRESULT(1);
            }
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            if active() && !crate::toolbar::has_modal_popup() && !crate::toolbar::has_popup()
                && (game_mouse::active() || super::input::wheel_in_picture(hwnd, lparam))
            {
                let delta = ((wparam.0 >> 16) & 0xffff) as u16 as i16;
                send(Msg::Wheel { delta, horizontal: msg == WM_MOUSEHWHEEL });
            }
        }
        WM_CHAR => {
            if crate::toolbar::wants_keyboard() {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    crate::toolbar::on_char(ch);
                }
                return LRESULT(0);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            if crate::toolbar::wants_keyboard() {
                if matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) {
                    crate::toolbar::on_key(wparam.0 as u32);
                }
                return LRESULT(0);
            }
            if crate::toolbar::has_popup() {
                if msg == WM_KEYDOWN && wparam.0 == VK_ESCAPE.0 as usize {
                    super::invalidate_absolute_position();
                    crate::toolbar::dismiss();
                    refresh_cursor(hwnd);
                    return LRESULT(0);
                }
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            if !key(wparam, lparam, matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN)) {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
        }
        WM_MOUSEACTIVATE => {
            // Clicking the picture focuses it, so keys and the hook follow.
            unsafe {
                let _ = SetFocus(Some(hwnd));
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_SETFOCUS => {
            install_hook();
            set_focused(true);
            sync_lock_keys();
            if captured()
                && !crate::toolbar::has_popup()
                && !crate::toolbar::has_modal_popup()
                && !mouse_down_outside_picture(hwnd)
            {
                game_mouse::sync_auto();
            }
        }
        WM_KILLFOCUS => {
            set_focused(false);
            release_on_focus_loss();
            native_ctx.input.skip_up.set(0);
            remove_hook();
            release_mouse_capture();
            refresh_cursor(hwnd);
        }
        WM_CANCELMODE => {
            game_mouse::stop("cancel mode");
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_CAPTURECHANGED => {
            if !releasing_capture() {
                game_mouse::stop("capture changed");
            }
            if !releasing_capture() && win.state.get().is_some_and(|s| s.input) {
                send(Msg::ReleaseAll);
                clear_router();
                bump_gamepad_resync();
                native_ctx.input.skip_up.set(0);
            }
        }
        WM_SETCURSOR => {
            if !set_cursor(lparam) {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            return LRESULT(1);
        }
        WM_APP_CURSOR => handle_app_cursor(hwnd),
        WM_PAINT => {
            if !win.has_frame.load(Ordering::Acquire) {
                unsafe {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if !hdc.0.is_null() {
                        let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                        let _ = FillRect(hdc, &ps.rcPaint, brush);
                    }
                    let _ = EndPaint(hwnd, &ps);
                }
                return LRESULT(0);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_ERASEBKGND => return LRESULT(1),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}

/// The frame Windows keeps around the window (which a maximised window
/// pushes off the screen): none at the top, where the title bar is client area.
fn calc_size(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        let p = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
        let (top, left) = (p.rgrc[0].top, p.rgrc[0].left);
        let r = DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam);
        p.rgrc[0].top = top;
        if IsZoomed(hwnd).as_bool() && !fullscreen() {
            p.rgrc[0].top += p.rgrc[0].left - left;
        }
        r
    }
}

fn hit_test(hwnd: HWND, lparam: LPARAM) -> LRESULT {
    let mut p = POINT { x: lparam.0 as i16 as i32, y: (lparam.0 >> 16) as i16 as i32 };
    unsafe {
        let def = DefWindowProcW(hwnd, WM_NCHITTEST, WPARAM(0), lparam);
        if def.0 as u32 != HTCLIENT || fullscreen() {
            return def;
        }
        let _ = ScreenToClient(hwnd, &mut p);
        let dpi = GetDpiForWindow(hwnd);
        let border = GetSystemMetricsForDpi(SM_CYFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        let cap_hit = (p.y < caption_px(hwnd)).then(|| crate::toolbar::caption_hit(p.x, p.y));
        if p.y < border && !IsZoomed(hwnd).as_bool() {
            if let Some(ht) = cap_hit {
                if ht == HTCLIENT {
                    return LRESULT(HTCLIENT as isize);
                }
                if matches!(ht, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) {
                    let edge = (border / 3).clamp(2, 3);
                    if p.y >= edge {
                        return LRESULT(ht as isize);
                    }
                    let mut c = RECT::default();
                    let _ = GetClientRect(hwnd, &mut c);
                    let resize = if p.x >= c.right - border { HTTOPRIGHT } else { HTTOP };
                    return LRESULT(resize as isize);
                }
            }
            let mut c = RECT::default();
            let _ = GetClientRect(hwnd, &mut c);
            let ht = if p.x < border * 2 {
                HTTOPLEFT
            } else if p.x >= c.right - border * 2 {
                HTTOPRIGHT
            } else {
                HTTOP
            };
            return LRESULT(ht as isize);
        }
        if let Some(ht) = cap_hit {
            return LRESULT(ht as isize);
        }
        def
    }
}

pub(super) fn invalidate_caption(hwnd: HWND) {
    let mut c = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut c);
        c.bottom = c.bottom.min(caption_px(hwnd));
        let _ = InvalidateRect(Some(hwnd), Some(&c), false);
    }
}

/// The window itself: its title bar, frame and size; the picture has the rest.
pub(super) unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    crate::window::dispatch_ui(hwnd, msg, wparam, lparam, wndproc_message)
}

unsafe fn wndproc_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let win = crate::window::current_instance();
    if let Some(r) = crate::toolbar::caption_mouse(hwnd, msg, wparam, lparam) {
        return r;
    }
    match msg {
        WM_NCCALCSIZE if wparam.0 != 0 => return calc_size(hwnd, wparam, lparam),
        WM_NCHITTEST => return hit_test(hwnd, lparam),
        WM_PAINT => crate::toolbar::paint_caption(hwnd),
        WM_ERASEBKGND => return LRESULT(1),
        WM_CHAR => {
            if crate::toolbar::wants_keyboard() {
                if let Some(ch) = char::from_u32(wparam.0 as u32) {
                    crate::toolbar::on_char(ch);
                }
                return LRESULT(0);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
            if crate::toolbar::wants_keyboard() {
                if pressed {
                    crate::toolbar::on_key(wparam.0 as u32);
                }
                return LRESULT(0);
            }
            if crate::toolbar::has_popup() {
                if msg == WM_KEYDOWN && wparam.0 == VK_ESCAPE.0 as usize {
                    super::invalidate_absolute_position();
                    crate::toolbar::dismiss();
                    refresh_cursor(picture());
                    return LRESULT(0);
                }
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            if !key(wparam, lparam, pressed) {
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xffff) as u32 == WA_INACTIVE {
                deactivate();
            } else {
                super::refresh_boss_available();
                set_focused(true);
                refresh_cursor(picture());
                game_mouse::sync_lock_notice();
            }
            invalidate_caption(hwnd);
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_ACTIVATEAPP => {
            if wparam.0 == 0 {
                deactivate();
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_SETFOCUS => unsafe {
            // Keys go to the picture.
            let _ = SetFocus(Some(picture()));
        },
        WM_APP_GAME_MOUSE => match wparam.0 {
            1 => game_mouse::start_manual(true),
            2 | 3 => game_mouse::apply_hint(lparam.0 as u32, wparam.0 == 2),
            4 => game_mouse::manual_release(false),
            _ => game_mouse::reset("session/display reset"),
        },
        WM_APP_LOCK_KEYS => {
            if lock_keys_pending() {
                sync_lock_keys();
            }
        }
        super::WM_APP_PICK_MONITOR => {
            if let Some(key) = crate::keys::monitor_key(wparam.0 as u32) {
                super::pick_monitor(key);
            }
        }
        WM_APP_POINT => {
            hand_pointer_in(wparam.0 as u32 as i32, lparam.0 as i32);
            return LRESULT(0);
        }
        WM_APP_FULLSCREEN if !super::boss_hidden() => toggle_fullscreen_on_ui(hwnd),
        super::WM_APP_SESSION_SHORTCUT => {
            if let Some(&action) = crate::hotkeys::Action::ALL.get(wparam.0) {
                super::input::run_shortcut(action);
            }
        }
        m if m != 0 && m == super::hotkey_win::wm_reload_hotkeys() => {
            if win.profile.identity.get().map(|p| p.0) == Some(lparam.0 as usize) {
                super::reload_hotkeys();
            }
        }
        m if m != 0 && m == super::hotkey_win::wm_boss_set() => {
            if win.profile.identity.get().map(|p| p.0) == Some(lparam.0 as usize) && wparam.0 <= 1 {
                super::refresh_boss_available();
                super::sync_boss_window(hwnd, wparam.0 != 0);
            }
        }
        WM_SHOWWINDOW => {
            super::invalidate_absolute_position();
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_WINDOWPOSCHANGING if super::boss_hidden() => unsafe {
            if let Some(pos) = (lparam.0 as *mut WINDOWPOS).as_mut() {
                pos.flags &= !SWP_SHOWWINDOW;
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        },
        super::WM_APP_FIT_PICTURE => super::placement::fit_normal_on_ui(hwnd),
        WM_SIZING => {
            if let Some(r) = unsafe { (lparam.0 as *mut RECT).as_mut() } {
                if let Some(fit)=super::placement::aspect_rect(hwnd,*r,super::aspect::Resize::Drag(wparam.0 as u32)) {
                    *r=fit;
                    return LRESULT(1);
                }
            }
            return unsafe { DefWindowProcW(hwnd,msg,wparam,lparam) };
        }
        WM_ENTERSIZEMOVE => {
            super::ui_ctx().local.moving_window.set(true);
            return unsafe { DefWindowProcW(hwnd,msg,wparam,lparam) };
        }
        WM_EXITSIZEMOVE => {
            super::ui_ctx().local.moving_window.set(false);
            super::request_picture_fit();
            return unsafe { DefWindowProcW(hwnd,msg,wparam,lparam) };
        }
        WM_SIZE => {
            let special = matches!(wparam.0 as u32,SIZE_MAXIMIZED|SIZE_MINIMIZED);
            if super::ui_ctx().local.was_non_normal.replace(special) && wparam.0==SIZE_RESTORED as usize {
                super::request_picture_fit();
            }
            game_mouse::stop("window size");
            if wparam.0 == SIZE_MINIMIZED as usize {
                crate::toolbar::dismiss();
            }
            place_picture(hwnd);
            invalidate_caption(hwnd);
            crate::toolbar::follow();
            crate::quality::follow_window(hwnd);
            game_mouse::sync_lock_notice();
            let cb = win.resize_wake.lock().unwrap().clone();
            if let Some(f) = cb {
                f();
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_MOVE => {
            game_mouse::stop("window move");
            crate::toolbar::follow();
            crate::quality::follow_window(hwnd);
            game_mouse::sync_lock_notice();
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_DISPLAYCHANGE => {
            game_mouse::stop("display change");
            super::request_picture_fit();
            crate::quality::follow_window(hwnd);
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_SETTINGCHANGE => {
            let light_changed = theme::refresh_light();
            let trans_changed = theme::refresh_transparency();
            if light_changed || trans_changed {
                if light_changed {
                    theme::viewer_frame(hwnd, crate::toolbar::caption_bg());
                    invalidate_caption(hwnd);
                }
                crate::toolbar::refresh();
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_DPICHANGED => {
            game_mouse::stop("DPI change");
            super::ui_ctx().local.normal_fit_box.set(None);
            unsafe {
                let r = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            place_picture(hwnd);
            super::request_picture_fit();
            invalidate_caption(hwnd);
            crate::toolbar::refresh();
            crate::quality::follow_window(hwnd);
        }
        super::WM_APP_REVEAL => super::reveal_on_ui(hwnd),
        WM_DESTROY => {
            if win.state.get().is_some_and(|s| s.focused.load(Ordering::Acquire)) { release_on_focus_loss(); }
            release_mouse_capture();
            game_mouse::reset("window closed");
            set_focused(false);
            if super::ui_ctx().local.pending_reveal.get().is_none() { save_current_window_pref(hwnd); }
            super::set_boss_window_prop(hwnd, false);
            super::hotkey_win::clear_window_profile(hwnd);
            clear_window_props(hwnd);
            remove_hook();
            *win.resize_wake.lock().unwrap() = None;
            win.picture.store(0, Ordering::Release);
            win.window.store(0, Ordering::Release);
            super::cursor_state::clear_cursor_wake();
            clear_built_cursors();
            if let Some(s) = win.state.get() {
                s.closed.store(true, Ordering::SeqCst);
            }
            unsafe { PostQuitMessage(0) };
        }
        _ => return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
    LRESULT(0)
}
