//! Public toolbar API, window creation, input/action dispatch, timers, and Win32 window procs.

use std::{collections::HashSet, sync::atomic::Ordering, time::Instant};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{InvalidateRect, ScreenToClient, UpdateWindow},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
                TrackMouseEvent,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, w},
};

use super::*;
use crate::{
    audio, gdi,
    i18n::tr,
    log,
    proto::{Msg, VDISP_KIND_AUTO, VDISP_KIND_PERSISTENT},
    quality, theme,
    vdisplay::{DEFAULT_HEIGHT, DEFAULT_HZ, DEFAULT_WIDTH},
    window,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_DISPLAY_RESTORED: u32 = WM_APP + 4;

/// The latest numbers (any thread).
pub fn update(tone: Tone, badge: String, rows: Vec<(String, String)>, hold: bool) {
    let win = crate::window::current_instance();
    {
        let mut i = win.toolbar.info.lock().unwrap();
        *i = Info { tone, badge, rows };
        win.toolbar.hold.store(hold, Ordering::Relaxed);
    }
    post(WM_APP_STATS);
}

/// The session ended: `why` in red, until the window closes (any thread).
pub fn closed(why: &str) {
    let win = crate::window::current_instance();
    {
        let mut i = win.toolbar.info.lock().unwrap();
        i.tone = Tone::Bad;
        i.badge = why.to_string();
        win.toolbar.hold.store(true, Ordering::Relaxed);
    }
    post(WM_APP_STATS);
}

/// Draw again: capture, displays, title or full screen changed (any thread).
pub fn refresh() {
    post(WM_APP_UPDATE);
}

/// The session window moved or changed size.
pub fn follow() {
    post(WM_APP_FOLLOW);
}

/// Closes any open title-bar / floating-bar popup (session window's thread).
/// Also collapses an open full-screen floating bar immediately on canvas click
/// without consuming the click (only returns `true` if a popup menu was closed).
pub fn dismiss() -> bool {
    let mut stop_win_watch = false;
    let mut collapse_bar = false;
    let held = toolbar_hold_flags();
    let closed = with(|s| {
        stop_win_watch = s.monitor_menu;
        let closed = dismiss_popup_state(s);
        if s.full && s.open && !held && s.slider_drag.is_none() {
            let now = Instant::now();
            s.started = now.checked_sub(FIRST_SHOW).unwrap_or(now);
            s.last_near = now.checked_sub(LINGER).unwrap_or(now);
            s.open = false;
            s.hover = None;
            s.pressed = None;
            s.r_pressed = None;
            s.collapsed_drawn = false;
            collapse_bar = true;
        }
        closed
    })
    .unwrap_or(false);
    if collapse_bar {
        let hwnd = toolbar();
        if !hwnd.is_invalid() {
            with(|s| start_animation(hwnd, s));
        }
    }
    if closed {
        window::release_mouse_capture();
        if stop_win_watch {
            window::request_remote_windows(false);
        }
        changed();
    }
    closed
}

/// Whether any title-bar / floating-bar popup is currently open.
pub fn has_popup() -> bool {
    with(|s| s.stats || s.menu || s.audio_menu || s.monitor_menu || s.more_menu).unwrap_or(false)
}

pub fn on_no_display_changed(on: bool) {
    post(if on { WM_APP_UPDATE } else { WM_APP_DISPLAY_RESTORED });
}

pub fn on_privacy_changed() {
    post(WM_APP_UPDATE);
    if let Some(owner) = with(|s| (!s.full).then_some(s.owner)).flatten()
        && !owner.0.is_null()
    {
        invalidate_caption(owner);
    }
}

pub fn wants_keyboard() -> bool {
    with(|s| {
        ((s.monitor_menu && s.mon_view == MonView::Create)
            || (window::no_display() && s.no_disp_create_open))
            && s.mon_preset == MonPreset::Custom
            && s.mon_field.is_some()
    })
    .unwrap_or(false)
}

pub fn has_modal_popup() -> bool {
    window::no_display()
}

pub fn on_char(ch: char) {
    if !ch.is_ascii_digit() {
        return;
    }
    let updated = with(|s| {
        let Some(field) = s.mon_field else { return false };
        let (buf, max_len) = match field {
            CreateField::Width => (&mut s.mon_w_buf, 4),
            CreateField::Height => (&mut s.mon_h_buf, 4),
            CreateField::Hz => (&mut s.mon_hz_buf, 3),
        };
        if buf.len() < max_len {
            buf.push(ch);
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if updated {
        changed();
    }
}

pub fn on_key(vk: u32) {
    let handled = with(|s| {
        let Some(field) = s.mon_field else { return false };
        match vk {
            0x08 => {
                // VK_BACK
                let buf = match field {
                    CreateField::Width => &mut s.mon_w_buf,
                    CreateField::Height => &mut s.mon_h_buf,
                    CreateField::Hz => &mut s.mon_hz_buf,
                };
                buf.pop();
                true
            }
            0x09 => {
                // VK_TAB
                s.mon_field = Some(match field {
                    CreateField::Width => CreateField::Height,
                    CreateField::Height => CreateField::Hz,
                    CreateField::Hz => CreateField::Width,
                });
                true
            }
            0x0D => {
                // VK_RETURN
                if validate_mon_draft(s).is_none() {
                    submit_mon_create(s);
                }
                true
            }
            0x1B => {
                // VK_ESCAPE
                s.mon_field = None;
                true
            }
            _ => false,
        }
    })
    .unwrap_or(false);
    if handled {
        changed();
    }
}

pub(crate) fn open(owner: HWND) -> windows::core::Result<()> {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let bar_class = w!("remote-control-toolbar");
        let pop_class = w!("remote-control-toolbar-pop");
        let tip_class = w!("remote-control-toolbar-tip");
        let tab_class = w!("remote-control-toolbar-tab");
        let arrow = LoadCursorW(None, IDC_ARROW)?;
        for (cls, proc, cur) in [
            (bar_class, Some(wndproc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), Some(arrow)),
            (pop_class, Some(pop_wndproc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), Some(arrow)),
            (tip_class, Some(tip_wndproc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), None),
            (tab_class, Some(tab_wndproc as unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT), None),
        ] {
            let wc = WNDCLASSW {
                lpfnWndProc: proc,
                hInstance: inst.into(),
                lpszClassName: cls,
                hCursor: cur.unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
        }
        let glass_style = WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN;
        let glass_ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            glass_ex,
            bar_class,
            &HSTRING::from("remote control toolbar"),
            glass_style,
            0,
            0,
            10,
            10,
            Some(owner),
            None,
            Some(inst.into()),
            None,
        )?;
        let pop_hwnd = CreateWindowExW(
            glass_ex,
            pop_class,
            &HSTRING::from("remote control menu"),
            glass_style,
            0,
            0,
            10,
            10,
            Some(owner),
            None,
            Some(inst.into()),
            None,
        )?;
        let tip_hwnd = CreateWindowExW(
            glass_ex | WS_EX_TRANSPARENT,
            tip_class,
            &HSTRING::from(""),
            glass_style,
            0,
            0,
            10,
            10,
            Some(owner),
            None,
            Some(inst.into()),
            None,
        )?;
        let tab_hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            tab_class,
            &HSTRING::from(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            Some(owner),
            None,
            Some(inst.into()),
            None,
        )?;
        let bar_glass = theme::floating_backdrop(hwnd);
        let pop_glass = theme::floating_backdrop(pop_hwnd);
        let tip_glass = theme::floating_backdrop(tip_hwnd);

        let now = Instant::now();
        native_ctx.toolbar.state.replace(Some(State {
            owner,
            full: false,
            started: now,
            t: 0.0,
            open: false,
            last_frame: now,
            last_near: now,
            held: false,
            tip_at: None,
            hide_at: None,
            measure_dc: None,
            stats: false,
            menu: false,
            audio_menu: false,
            monitor_menu: false,
            more_menu: false,
            more_privacy: false,
            more_guide: false,
            more_mac_keys: false,
            mon_view: MonView::List,
            no_disp_create_open: false,
            mon_preset: MonPreset::Follow,
            mon_w_buf: DEFAULT_WIDTH.to_string(),
            mon_h_buf: DEFAULT_HEIGHT.to_string(),
            mon_hz_buf: DEFAULT_HZ.to_string(),
            mon_field: None,
            mon_synced_dev: String::new(),
            mon_hits: Vec::new(),
            mon_closing: HashSet::new(),
            mon_hover: None,
            mon_hover_since: None,
            mon_pressed: None,
            chips: Vec::new(),
            chip_hover: None,
            chip_pressed: None,
            sliders: Vec::new(),
            slider_hover: None,
            slider_drag: None,
            hover: None,
            pressed: None,
            r_pressed: None,
            tip_shown: false,
            caption: Vec::new(),
            pop_hwnd,
            tip_hwnd,
            tab_hwnd,
            bar_glass,
            pop_glass,
            tip_glass,
            last_light: theme::light(),
            last_trans: theme::transparency_enabled(),
            parts: Vec::new(),
            bar_screen: RECT::default(),
            panel_screen: None,
            tip_text: String::new(),
            tab_x_ratio: 0.5,
            tab_hover: false,
            tab_pressed: false,
            tab_dragging: false,
            tab_drag_start_x: 0,
            tab_drag_start_ratio: 0.5,
            collapsed_drawn: false,
            collapsed_geom: (0, 0, 0, 0),
            last_stats_bar: None,
        }));
        win.toolbar.hwnd.store(hwnd.0 as isize, Ordering::Relaxed);
        if window::no_display() {
            post(WM_APP_UPDATE);
        }
        Ok(())
    }
}

/// Something shown changed: sync floating glass windows and, in windowed mode, repaint the title bar.
fn changed() {
    let hwnd = toolbar();
    sync_ui(hwnd, SyncDirty::ALL);
    if let Some((owner, full)) = with(|s| (s.owner, s.full))
        && !full
    {
        invalidate_caption(owner);
    }
}

/// Periodic network stats tick (`update`/`closed`): only repaint the bar when its
/// badge/tone/hold actually changed, and only repaint `pop_hwnd` when the stats
/// panel itself is open so static settings panels never redraw or churn Z-order.
fn stats_changed() {
    let win = crate::window::current_instance();
    let hwnd = toolbar();
    let sig = {
        let i = win.toolbar.info.lock().unwrap();
        (i.tone, if i.badge.is_empty() { tr("正在连接…", "Connecting…").to_owned() } else { i.badge.clone() }, win.toolbar.hold.load(Ordering::Relaxed))
    };
    let (owner, full, bar_changed, stats_open) = with(|s| {
        let bar_changed = s.last_stats_bar.as_ref() != Some(&sig);
        s.last_stats_bar = Some(sig);
        (s.owner, s.full, bar_changed, s.stats)
    })
    .unwrap_or((HWND::default(), false, true, false));
    if bar_changed || stats_open {
        sync_ui(hwnd, SyncDirty { bar: full && bar_changed, pop: stats_open, tip: false });
        if !full && bar_changed && !owner.0.is_null() {
            invalidate_caption(owner);
        }
    }
}

fn invalidate_caption(owner: HWND) {
    let px = gdi::scale(owner);
    let mut c = RECT::default();
    unsafe {
        let _ = GetClientRect(owner, &mut c);
        c.bottom = c.bottom.min(px(CAPTION));
        let _ = InvalidateRect(Some(owner), Some(&c), false);
    }
}

fn caption_at(x: i32, y: i32) -> Option<Hot> {
    with(|s| s.caption.iter().find(|(_, r)| gdi::inside(r, x, y)).map(|(k, _)| *k)).flatten()
}

/// What the title bar has at (`x`, `y`) in client pixels, for WM_NCHITTEST:
/// the controls are client area, the rest drags the window.
pub fn caption_hit(x: i32, y: i32) -> u32 {
    match caption_at(x, y) {
        Some(Hot::Part(_)) => HTCLIENT,
        Some(Hot::Min) => HTMINBUTTON,
        Some(Hot::Max) => HTMAXBUTTON,
        Some(Hot::Close) => HTCLOSE,
        None => HTCAPTION,
    }
}

fn cap_of(ht: usize) -> Option<Hot> {
    match ht as u32 {
        HTMINBUTTON => Some(Hot::Min),
        HTMAXBUTTON => Some(Hot::Max),
        HTCLOSE => Some(Hot::Close),
        _ => None,
    }
}

fn set_hover(owner: HWND, k: Option<Hot>) {
    let (changed, hide_tip) = with(|s| {
        if s.hover.map(|h| h.0) == k {
            return (false, false);
        }
        s.hover = k.map(|k| (k, Instant::now()));
        s.pressed = s.pressed.filter(|p| Some(*p) == k);
        s.r_pressed = s.r_pressed.filter(|p| Some(*p) == k);
        (true, s.tip_shown)
    })
    .unwrap_or((false, false));
    if changed {
        with(|s| sync_timers(toolbar(), s));
        invalidate_caption(owner);
        if hide_tip {
            sync_ui(toolbar(), SyncDirty::TIP_ONLY);
        }
    }
}

fn track(hwnd: HWND, nonclient: bool) {
    let flags = if nonclient { TME_LEAVE | TME_NONCLIENT } else { TME_LEAVE };
    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: flags, hwndTrack: hwnd, dwHoverTime: 0 };
    unsafe {
        let _ = TrackMouseEvent(&mut t);
    }
}

/// The title bar's mouse messages; None to leave the message to Windows
/// (dragging, the window menu).
pub fn caption_mouse(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    let point = || POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 };
    let client_at = || {
        let p = point();
        caption_at(p.x, p.y)
    };
    match msg {
        WM_MOUSEMOVE => {
            set_hover(hwnd, client_at().filter(|k| matches!(k, Hot::Part(_))));
            track(hwnd, false);
            Some(LRESULT(0))
        }
        WM_NCMOUSEMOVE => {
            set_hover(hwnd, cap_of(wp.0));
            track(hwnd, true);
            // Windows would draw its old buttons over the caption buttons.
            cap_of(wp.0).map(|_| LRESULT(0))
        }
        WM_MOUSELEAVE | super::WM_NCMOUSELEAVE => {
            // Leaving the client area for the caption buttons (or back) sends
            // a leave too: what is under the pointer now decides.
            let mut p = POINT::default();
            let mut k = None;
            unsafe {
                if GetCursorPos(&mut p).is_ok() && WindowFromPoint(p) == hwnd {
                    let _ = ScreenToClient(hwnd, &mut p);
                    k = caption_at(p.x, p.y);
                }
            }
            set_hover(hwnd, k);
            if let Some(k) = k {
                track(hwnd, !matches!(k, Hot::Part(_)));
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let k = client_at();
            with(|s| s.pressed = k);
            invalidate_caption(hwnd);
            Some(LRESULT(0))
        }
        WM_LBUTTONUP => {
            let k = client_at();
            let was = with(|s| s.pressed.take()).flatten();
            invalidate_caption(hwnd);
            if let (Some(Hot::Part(p)), true) = (was, was == k) {
                act(p);
            }
            Some(LRESULT(0))
        }
        WM_RBUTTONDOWN => {
            let k = client_at();
            if k == Some(Hot::Part(Part::Audio)) {
                with(|s| s.r_pressed = k);
                return Some(LRESULT(0));
            }
            None
        }
        WM_RBUTTONUP => {
            let k = client_at();
            let was = with(|s| s.r_pressed.take()).flatten();
            if was == Some(Hot::Part(Part::Audio)) && k == was && !window::detached() {
                audio::config::current().toggle_enabled();
                return Some(LRESULT(0));
            }
            None
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK => {
            let k = cap_of(wp.0)?;
            with(|s| s.pressed = Some(k));
            invalidate_caption(hwnd);
            Some(LRESULT(0))
        }
        WM_NCLBUTTONUP => {
            let k = cap_of(wp.0)?;
            let was = with(|s| s.pressed.take()).flatten();
            invalidate_caption(hwnd);
            if was == Some(k) {
                let cmd = match k {
                    Hot::Min => SC_MINIMIZE,
                    Hot::Max if unsafe { IsZoomed(hwnd) }.as_bool() => SC_RESTORE,
                    Hot::Max => SC_MAXIMIZE,
                    _ => SC_CLOSE,
                };
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
                }
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

fn submit_mon_create(st: &mut State) {
    if validate_mon_draft(st).is_some() {
        return;
    }
    let follow = quality::current().follow_vdisplay_spec();
    let follow_controller = st.mon_preset == MonPreset::Follow;
    let is_no_display = window::no_display();
    let has_fallback = is_no_display
        || window::monitors_list().1.iter().any(|m| {
            m.is_virtual
                && m.kind != VDISP_KIND_PERSISTENT
                && (m.kind == VDISP_KIND_AUTO || m.protected)
        });
    let (w, h, hz) = if follow_controller {
        (follow.width, follow.height, follow.hz)
    } else {
        let Ok(pw) = st.mon_w_buf.trim().parse::<u16>() else { return };
        let Ok(ph) = st.mon_h_buf.trim().parse::<u16>() else { return };
        let Ok(phz) = st.mon_hz_buf.trim().parse::<u16>() else { return };
        (pw & !1, ph & !1, phz)
    };
    window::clear_vdisplay_error();
    if !window::try_send_ctrl(Msg::VirtualDisplayCreate {
        width: w,
        height: h,
        hz,
        dpi_percent: follow.dpi_percent,
        auto: is_no_display,
    }) {
        window::set_vdisplay_error(tr("连接已断开，未发送创建请求", "Disconnected; display creation was not sent").into());
        return;
    }
    st.mon_field = None;
    st.monitor_menu = false;
    st.mon_view = MonView::List;
    st.no_disp_create_open = false;
    window::request_remote_windows(false);
    if let Some(dev) = quality::current_device_id() {
        quality::save_vdisp_pref(&dev, |p| {
            p.auto_mode = follow_controller;
            if has_fallback {
                p.has_auto = true;
            }
            if !follow_controller {
                p.custom_w = w;
                p.custom_h = h;
                p.custom_hz = hz;
            }
        });
    }
}

/// Selecting a display can synchronously re-enter the toolbar. Return its index to the caller.
pub(super) fn run_mon_action(st: &mut State, action: MonAction) -> Option<usize> {
    match action {
        MonAction::SetMonitorDpi(id, dpi) => window::set_monitor_dpi(id, dpi),
        MonAction::ToggleRememberMonitorDpi => {
            if !window::input() {
                return None;
            }
            window::toggle_remember_monitor_dpi();
        }
        MonAction::SelectMonitor(idx, id) => {
            let (_, list) = window::monitors_list();
            let index = resolve_monitor_row(&list, idx, &id)?;
            st.monitor_menu = false;
            st.mon_view = MonView::List;
            st.mon_field = None;
            st.mon_hover = None;
            st.mon_hover_since = None;
            st.mon_pressed = None;
            return Some(index);
        }
        MonAction::Detach(id, label, private) => {
            crate::view::detach_display(id, label, private);
            st.monitor_menu = false;
            st.mon_view = MonView::List;
            st.mon_field = None;
            st.mon_hover = None;
            st.mon_hover_since = None;
            st.mon_pressed = None;
            window::request_remote_windows(false);
        }
        MonAction::CloseVirtual(id) => {
            if st.mon_closing.contains(&id) {
                return None;
            }
            let (_, list) = window::monitors_list();
            if list.iter().any(|m| m.id == id && (m.protected || m.kind == VDISP_KIND_PERSISTENT)) {
                return None;
            }
            window::clear_vdisplay_error();
            if window::try_send_ctrl(Msg::VirtualDisplayClose { id: id.clone() }) {
                st.mon_closing.insert(id);
            } else {
                window::set_vdisplay_error(tr("连接已断开，未发送关闭请求", "Disconnected; display closure was not sent").into());
            }
        }
        MonAction::PullWindow(hwnd) => {
            let (cur, _) = window::monitors_list();
            window::move_window_to_monitor(hwnd, cur);
            st.monitor_menu = false;
            st.mon_view = MonView::List;
            st.mon_field = None;
            window::request_remote_windows(false);
        }
        MonAction::OpenCreate => {
            st.mon_view = MonView::Create;
            st.mon_field = None;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::BackToList => {
            st.mon_view = MonView::List;
            st.mon_field = None;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::SetPreset(p) => {
            st.mon_preset = p;
            if p == MonPreset::Follow {
                st.mon_field = None;
            }
        }
        MonAction::PickRes(w, h) => {
            st.mon_w_buf = w.to_string();
            st.mon_h_buf = h.to_string();
        }
        MonAction::PickHz(hz) => {
            st.mon_hz_buf = hz.to_string();
        }
        MonAction::FocusField(f) => {
            st.mon_field = Some(f);
        }
        MonAction::CreateSubmit => {
            submit_mon_create(st);
        }
        MonAction::InstallDriver => {
            window::clear_vdisplay_error();
            window::send_ctrl(Msg::VirtualDisplayDriverInstall);
        }
        MonAction::DismissErr => {
            window::clear_vdisplay_error();
            window::clear_privacy_error();
        }
        MonAction::TogglePrivacy => {
            if !window::privacy_allowed() {
                return None;
            }
            window::clear_vdisplay_error();
            window::request_privacy_screen(!window::privacy_screen());
        }
        MonAction::ToggleAutoPrivacy => {
            if !window::privacy_allowed() {
                return None;
            }
            quality::current().toggle_auto_privacy();
        }
        MonAction::ToggleLockOnDisconnect => {
            if !window::privacy_allowed() || window::privacy_screen() {
                return None;
            }
            let on = quality::current().toggle_lock_on_disconnect();
            window::send_ctrl(Msg::SetLockOnDisconnect { on });
        }
        MonAction::SetPrivacyMode(overlay) => {
            if window::privacy_screen() {
                return None;
            }
            quality::current().set_privacy_overlay(overlay);
        }
        MonAction::ToggleRememberVdisplays => {
            if !window::input() || window::detached() {
                return None;
            }
            window::toggle_remember_vdisplays();
        }
        MonAction::OpenNoDisplayCreate => {
            st.no_disp_create_open = true;
            st.mon_field = None;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::CancelNoDisplayCreate => {
            st.no_disp_create_open = false;
            st.mon_field = None;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::MoreGameMouse => {
            st.more_menu = false;
            st.more_privacy = false;
            st.more_guide = false;
            window::request_game_mouse(); // menu start runs after this no-activate popup closes
        }
        MonAction::MoreSendSas => {
            st.more_menu = false;
            st.more_privacy = false;
            st.more_guide = false;
            window::send_sas();
        }
        MonAction::MoreUnlock => {
            st.more_menu = false;
            st.more_privacy = false;
            st.more_guide = false;
            let _ = window::request_manual_unlock();
        }
        MonAction::MoreTerminal => {
            st.more_menu = false;
            st.more_privacy = false;
            st.more_guide = false;
            crate::term::open_for_session();
        }
        MonAction::MoreOpenPrivacy => {
            st.more_privacy = true;
            st.more_guide = false;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::MoreBackFromPrivacy => {
            st.more_privacy = false;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::MoreOpenGuide => {
            st.more_guide = true;
            st.more_privacy = false;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::MoreBackFromGuide => {
            st.more_guide = false;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::MoreOpenMacKeys => {
            st.more_mac_keys = true;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::MoreBackFromMacKeys => {
            st.more_mac_keys = false;
            st.mon_hover = None;
            st.mon_pressed = None;
        }
        MonAction::SendMacShortcut(i) => {
            if let Some(k) = crate::mac_keys::SHORTCUTS.get(i) {
                st.more_menu = false;
                st.more_mac_keys = false;
                window::send_chord(k.scans);
            }
        }
    }
    None
}

fn start_animation(hwnd: HWND, st: &mut State) {
    st.last_frame = Instant::now();
    unsafe {
        SetTimer(Some(hwnd), TIMER_ANIMATE, 15, None);
    }
}

/// Full screen: keeps the bar open while the pointer is on the expanded bar
/// or an open popup panel. Hovering at the top edge while collapsed never
/// auto-opens the bar (the user clicks the top pill handle to expand).
fn near(hwnd: HWND, st: &State) -> bool {
    let px = gdi::scale(st.owner);
    let mut p = POINT::default();
    unsafe {
        if GetCursorPos(&mut p).is_err() {
            return false;
        }
        let under = WindowFromPoint(p);
        if under != st.owner
            && under != hwnd
            && under != st.pop_hwnd
            && under != st.tip_hwnd
            && under != st.tab_hwnd
            && under != window::picture()
        {
            return false;
        }
    }
    let (origin, _) = owner_top(st.owner);
    let on_bar = st.t > 0.5
        && st.bar_screen.right > st.bar_screen.left
        && p.x >= st.bar_screen.left
        && p.x < st.bar_screen.right
        && p.y >= origin.y
        && p.y < st.bar_screen.bottom + px(8);
    let on_panel = st.panel_screen.is_some_and(|pr| gdi::inside(&pr, p.x, p.y));
    on_bar || on_panel
}

fn toolbar_hold_flags() -> bool {
    let win = crate::window::current_instance();
    win.toolbar.hold.load(Ordering::Relaxed) || (window::input() && !window::captured()) || window::no_display()
}

fn popup(st: &State) -> bool {
    st.stats || st.menu || st.audio_menu || st.monitor_menu || st.more_menu
}

pub(super) fn autohide_deadline(st: &mut State, held: bool, now: Instant) -> Option<Instant> {
    if st.held && !held { st.last_near = now; }
    st.held = held;
    (st.full && st.open && !held).then(|| (st.started + FIRST_SHOW).max(st.last_near + LINGER))
}

fn set_deadline(hwnd: HWND, id: usize, armed: &mut Option<Instant>, at: Option<Instant>, now: Instant) {
    if *armed == at { return; }
    unsafe {
        if let Some(at) = at {
            let delay = at.saturating_duration_since(now).as_millis().max(1) as u32;
            if SetTimer(Some(hwnd), id, delay, None) == 0 {
                log!("toolbar: could not arm timer {id}");
                *armed = None;
                return;
            }
        } else {
            let _ = KillTimer(Some(hwnd), id);
        }
    }
    *armed = at;
}

pub(super) fn sync_timers(hwnd: HWND, st: &mut State) {
    let now = Instant::now();
    let held = toolbar_hold_flags() || popup(st) || st.slider_drag.is_some();
    let hide = autohide_deadline(st, held, now);
    set_deadline(hwnd, TIMER_AUTOHIDE, &mut st.hide_at, hide, now);
    let tip = if st.monitor_menu && st.mon_pressed.is_none()
        && st.mon_hover.and_then(|i| st.mon_hits.get(i)).is_some_and(|(a, _)| matches!(a, MonAction::Detach(..) | MonAction::CloseVirtual(_))) {
        st.mon_hover_since.map(|t| t + POP_TIP_DELAY)
    } else if !popup(st) {
        st.hover.and_then(|(k, t)| matches!(k, Hot::Part(p) if has_tip(p)).then_some(t + TIP_DELAY))
    } else { None };
    set_deadline(hwnd, TIMER_TIP, &mut st.tip_at, tip.filter(|t| *t > now), now);
}

fn timer_fired(hwnd: HWND, id: usize) {
    let repaint_tip = with(|st| {
        let now = Instant::now();
        let slot = if id == TIMER_TIP { &mut st.tip_at } else { &mut st.hide_at };
        // A queued WM_TIMER can outlive a mouse move, hold transition or cancellation.
        if slot.is_none_or(|at| at > now) { return false; }
        set_deadline(hwnd, id, slot, None, now);
        if id == TIMER_TIP { return true; }
        let held = toolbar_hold_flags() || popup(st) || st.slider_drag.is_some();
        if autohide_deadline(st, held, now).is_some_and(|at| at <= now) {
            if near(hwnd, st) {
                st.last_near = now;
            } else {
                st.open = false;
                st.hover = None;
                st.pressed = None;
                st.r_pressed = None;
                start_animation(hwnd, st);
            }
        }
        sync_timers(hwnd, st);
        false
    }).unwrap_or(false);
    if repaint_tip { sync_ui(hwnd, SyncDirty::TIP_ONLY); }
}

fn animate(hwnd: HWND) {
    let (done, live_changed) = with(|st| {
        let was_live = st.t > 0.9;
        let now = Instant::now();
        let dt = (now - st.last_frame).as_secs_f32().min(0.05);
        st.last_frame = now;
        let target = if st.open { 1.0 } else { 0.0 };
        let step = dt / SLIDE;
        st.t = if st.t < target { (st.t + step).min(target) } else { (st.t - step).max(target) };
        (st.t == target, (st.t > 0.9) != was_live)
    })
    .unwrap_or((true, false));
    sync_ui(hwnd, SyncDirty { bar: live_changed, pop: false, tip: false });
    if done {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_ANIMATE);
        }
    }
}

/// The full-screen bar's control at a point in this window.
fn part_at(st: &State, lp: LPARAM) -> Option<Part> {
    let (x, y) = ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32);
    if !st.full || st.t < 0.9 {
        return None;
    }
    st.parts.iter().find(|(_, r)| gdi::inside(r, x, y)).map(|(p, _)| *p)
}

/// The 画面 menu's chip at a point in this window.
fn chip_at(st: &State, lp: LPARAM) -> Option<Chip> {
    let (x, y) = ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32);
    st.chips
        .iter()
        .find(|(_, r)| gdi::inside(r, x, y))
        .map(|(c, _)| *c)
        .filter(|c| !matches!(c, Chip::View(_)) || c.enabled(crate::view_scale::menu_state(st.owner)))
}

pub(super) fn slider_at(st: &State, lp: LPARAM) -> Option<(SliderId, RECT)> {
    let (x, y) = ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32);
    st.sliders
        .iter()
        .find(|(_, sr)| gdi::inside(&sr.hit, x, y))
        .map(|(id, sr)| (*id, sr.track))
}

fn slider_track(st: &State, id: SliderId) -> Option<RECT> {
    st.sliders.iter().find(|(sid, _)| *sid == id).map(|(_, sr)| sr.track)
}

fn apply_slider_live(id: SliderId, vol: u8) {
    match id {
        SliderId::Viewer => audio::config::current().set_volume_live(vol),
        SliderId::Host => audio::config::current().set_host_volume_live(vol),
    }
}

fn commit_slider(id: SliderId) {
    match id {
        SliderId::Viewer => audio::config::current().commit_volume(),
        SliderId::Host => audio::config::current().commit_host_volume(),
    }
}

pub(super) fn slider_vol(track: &RECT, x: i32) -> u8 {
    let w = (track.right - track.left).max(1);
    let t = (x - track.left).clamp(0, w);
    ((t * 100 + w / 2) / w) as u8
}

pub(super) fn mon_hit_at(st: &State, lp: LPARAM) -> Option<usize> {
    let (x, y) = ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32);
    st.mon_hits.iter().rposition(|(_, r)| gdi::inside(r, x, y))
}

fn toggle_audio_menu() {
    if window::detached() {
        return;
    }
    let mut stop_win_watch = false;
    with(|s| {
        stop_win_watch = s.monitor_menu;
        s.audio_menu = !s.audio_menu;
        s.stats = false;
        s.menu = false;
        s.monitor_menu = false;
        s.more_menu = false;
        s.mon_view = MonView::List;
        s.mon_field = None;
        s.chip_hover = None;
        s.sliders.clear();
        s.slider_hover = None;
        s.slider_drag = None;
    });
    if stop_win_watch {
        window::request_remote_windows(false);
    }
    changed();
}

fn act(part: Part) {
    match part {
        Part::Badge => {
            let has_rows = !look().rows.is_empty();
            let mut stop_win_watch = false;
            with(|s| {
                stop_win_watch = s.monitor_menu;
                s.stats = if s.stats { false } else { has_rows };
                s.menu = false;
                s.audio_menu = false;
                s.monitor_menu = false;
                s.more_menu = false;
                s.mon_view = MonView::List;
                s.mon_field = None;
                s.sliders.clear();
                s.slider_hover = None;
                s.slider_drag = None;
            });
            if stop_win_watch {
                window::request_remote_windows(false);
            }
            changed();
        }
        Part::Quality => {
            let mut stop_win_watch = false;
            with(|s| {
                stop_win_watch = s.monitor_menu;
                s.menu = !s.menu;
                s.stats = false;
                s.audio_menu = false;
                s.monitor_menu = false;
                s.more_menu = false;
                s.mon_view = MonView::List;
                s.mon_field = None;
                s.chip_hover = None;
                s.sliders.clear();
                s.slider_hover = None;
                s.slider_drag = None;
            });
            if stop_win_watch {
                window::request_remote_windows(false);
            }
            changed();
        }
        Part::Audio => toggle_audio_menu(),
        Part::Monitor => {
            let opened = with(|s| {
                s.monitor_menu = !s.monitor_menu;
                s.mon_view = MonView::List;
                s.stats = false;
                s.menu = false;
                s.audio_menu = false;
                s.more_menu = false;
                s.mon_field = None;
                s.mon_hover = None;
                s.mon_hover_since = None;
                s.mon_pressed = None;
                s.chip_hover = None;
                s.sliders.clear();
                s.slider_hover = None;
                s.slider_drag = None;
                s.monitor_menu
            })
            .unwrap_or(false);
            if !window::detached() {
                window::request_remote_windows(opened);
            }
            changed();
        }
        Part::More => {
            let mut stop_win_watch = false;
            with(|s| {
                stop_win_watch = s.monitor_menu;
                s.more_menu = !s.more_menu;
                s.more_privacy = false;
                s.more_guide = false;
                s.more_mac_keys = false;
                s.stats = false;
                s.menu = false;
                s.audio_menu = false;
                s.monitor_menu = false;
                s.mon_view = MonView::List;
                s.mon_field = None;
                s.mon_hover = None;
                s.mon_hover_since = None;
                s.mon_pressed = None;
                s.chip_hover = None;
                s.sliders.clear();
                s.slider_hover = None;
                s.slider_drag = None;
            });
            window::release_mouse_capture();
            if stop_win_watch {
                window::request_remote_windows(false);
            }
            changed();
        }
        Part::Full => window::toggle_fullscreen(),
        Part::Disconnect => window::disconnect(),
    }
    if has_popup() {
        window::release_remote_keys();
    }
}

/// Bar window proc (also the control/timer hub for `TOOLBAR`).
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::window::dispatch_ui(hwnd, msg, wp, lp, wndproc_message)
}

unsafe fn wndproc_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    unsafe {
        match msg {
            WM_NCCALCSIZE => LRESULT(0),
            WM_NCHITTEST => LRESULT(HTCLIENT as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_NCACTIVATE => DefWindowProcW(hwnd, WM_NCACTIVATE, WPARAM(1), lp),
            WM_PAINT => {
                paint_bar_window(hwnd);
                LRESULT(0)
            }
            WM_TIMER => {
                match wp.0 {
                    TIMER_ANIMATE => animate(hwnd),
                    TIMER_TIP | TIMER_AUTOHIDE => timer_fired(hwnd, wp.0),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_APP_DISPLAY_RESTORED => {
                with(|s| {
                    if s.no_disp_create_open {
                        s.no_disp_create_open = false;
                        if !(s.monitor_menu && s.mon_view == MonView::Create) {
                            s.mon_field = None;
                            s.mon_hover = None;
                            s.mon_pressed = None;
                        }
                    }
                });
                changed();
                LRESULT(0)
            }
            WM_APP_UPDATE => {
                changed();
                LRESULT(0)
            }
            WM_APP_STATS => {
                stats_changed();
                LRESULT(0)
            }
            WM_APP_FOLLOW => {
                with(|s| s.collapsed_drawn = false);
                sync_ui(hwnd, SyncDirty::MOVE_ONLY);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                let hand = with(|s| s.hover.is_some() && s.full).unwrap_or(false);
                if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                    SetCursor(Some(c));
                }
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                let again = with(|s| {
                    if !s.full {
                        return false;
                    }
                    let on = part_at(s, lp).map(Hot::Part);
                    s.r_pressed = s.r_pressed.filter(|p| Some(*p) == on);
                    if on != s.hover.map(|h| h.0) {
                        s.hover = on.map(|p| (p, Instant::now()));
                        s.pressed = s.pressed.filter(|p| Some(*p) == on);
                        return true;
                    }
                    false
                })
                .unwrap_or(false);
                if again {
                    sync_ui(hwnd, SyncDirty::BAR_AND_TIP);
                }
                track(hwnd, false);
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with(|s| { s.last_near = Instant::now(); sync_timers(hwnd, s); });
                let again = with(|s| {
                    if s.full && (s.hover.is_some() || s.pressed.is_some() || s.r_pressed.is_some()) {
                        s.hover = None;
                        s.pressed = None;
                        s.r_pressed = None;
                        return true;
                    }
                    false
                })
                .unwrap_or(false);
                if again {
                    sync_ui(hwnd, SyncDirty::BAR_AND_TIP);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                with(|s| {
                    s.pressed = part_at(s, lp).map(Hot::Part);
                });
                sync_ui(hwnd, SyncDirty::BAR_AND_TIP);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let hit = with(|s| {
                    let was = s.pressed.take();
                    was.filter(|p| part_at(s, lp).map(Hot::Part) == Some(*p))
                })
                .flatten();
                sync_ui(hwnd, SyncDirty::BAR_AND_TIP);
                if let Some(Hot::Part(p)) = hit {
                    act(p);
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                with(|s| {
                    s.r_pressed = part_at(s, lp).map(Hot::Part);
                });
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let hit = with(|s| {
                    let was = s.r_pressed.take();
                    was.filter(|p| part_at(s, lp).map(Hot::Part) == Some(*p))
                })
                .flatten();
                if hit == Some(Hot::Part(Part::Audio)) && !window::detached() {
                    audio::config::current().toggle_enabled();
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                with(|s| { s.measure_dc = None; });
                LRESULT(0)
            }
            WM_NCDESTROY => {
                if let Some((pop, tip, tab)) = with(|s| (s.pop_hwnd, s.tip_hwnd, s.tab_hwnd)) {
                    for h in [pop, tip, tab] {
                        if !h.0.is_null() {
                            let _ = DestroyWindow(h);
                        }
                    }
                }
                win.toolbar.hwnd.store(0, Ordering::Relaxed);
                native_ctx.toolbar.state.replace(None);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Popup window proc (Stats, Quality, Audio, Monitor, More, No-Display card).
unsafe extern "system" fn pop_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::window::dispatch_ui(hwnd, msg, wp, lp, pop_wndproc_message)
}

unsafe fn pop_wndproc_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE => LRESULT(0),
            WM_NCHITTEST => LRESULT(HTCLIENT as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_NCACTIVATE => DefWindowProcW(hwnd, WM_NCACTIVATE, WPARAM(1), lp),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_PAINT => {
                paint_pop_window(hwnd);
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let hand = with(|s| {
                    s.chip_hover.is_some()
                        || s.mon_hover.is_some()
                        || s.slider_hover.is_some()
                        || s.slider_drag.is_some()
                })
                .unwrap_or(false);
                if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                    SetCursor(Some(c));
                }
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                let (dragging_vol, again, hide_tip) = with(|s| {
                    if let Some(id) = s.slider_drag
                        && let Some(track) = slider_track(s, id)
                    {
                        let x = (lp.0 & 0xffff) as i16 as i32;
                        return (Some((id, slider_vol(&track, x))), false, false);
                    }
                    let chip = chip_at(s, lp);
                    let mon_h = mon_hit_at(s, lp);
                    let s_hover = slider_at(s, lp).map(|(id, _)| id);
                    let mon_changed = mon_h != s.mon_hover;
                    let again = chip != s.chip_hover || mon_changed || s_hover != s.slider_hover;
                    s.chip_hover = chip;
                    s.chip_pressed = s.chip_pressed.filter(|c| Some(*c) == chip);
                    if mon_changed {
                        s.mon_hover = mon_h;
                        s.mon_hover_since = mon_h.map(|_| Instant::now());
                    }
                    s.mon_pressed = s.mon_pressed.filter(|i| Some(*i) == mon_h);
                    s.slider_hover = s_hover;
                    (None, again, mon_changed && s.tip_shown)
                })
                .unwrap_or((None, false, false));
                if let Some((id, vol)) = dragging_vol {
                    apply_slider_live(id, vol);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    let _ = UpdateWindow(hwnd);
                } else if again {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    let _ = UpdateWindow(hwnd);
                }
                if again { with(|s| sync_timers(toolbar(), s)); }
                if hide_tip {
                    sync_ui(toolbar(), SyncDirty::TIP_ONLY);
                }
                track(hwnd, false);
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                let (again, hide_tip) = with(|s| {
                    if s.slider_drag.is_some() {
                        return (false, false);
                    }
                    if s.chip_hover.is_some() || s.mon_hover.is_some() || s.slider_hover.is_some() {
                        s.chip_hover = None;
                        s.chip_pressed = None;
                        s.mon_hover = None;
                        s.mon_hover_since = None;
                        s.mon_pressed = None;
                        s.slider_hover = None;
                        return (true, s.tip_shown);
                    }
                    (false, false)
                })
                .unwrap_or((false, false));
                with(|s| { s.last_near = Instant::now(); sync_timers(toolbar(), s); });
                if again {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    let _ = UpdateWindow(hwnd);
                }
                if hide_tip {
                    sync_ui(toolbar(), SyncDirty::TIP_ONLY);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (start_vol, hide_tip) = with(|s| {
                    s.mon_hover_since = None;
                    let hide_tip = s.tip_shown;
                    if let Some((id, track)) = slider_at(s, lp) {
                        s.slider_drag = Some(id);
                        s.slider_hover = Some(id);
                        s.chip_pressed = None;
                        s.mon_pressed = None;
                        let x = (lp.0 & 0xffff) as i16 as i32;
                        return (Some((id, slider_vol(&track, x))), hide_tip);
                    }
                    s.chip_pressed = chip_at(s, lp);
                    s.mon_pressed = mon_hit_at(s, lp);
                    (None, hide_tip)
                })
                .unwrap_or((None, false));
                if let Some((id, vol)) = start_vol {
                    SetCapture(hwnd);
                    apply_slider_live(id, vol);
                }
                if hide_tip {
                    sync_ui(toolbar(), SyncDirty::TIP_ONLY);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
                let _ = UpdateWindow(hwnd);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let drag_end = with(|s| {
                    let id = s.slider_drag.take()?;
                    s.slider_hover = slider_at(s, lp).map(|(hid, _)| hid);
                    let x = (lp.0 & 0xffff) as i16 as i32;
                    let vol = slider_track(s, id).map(|track| slider_vol(&track, x));
                    Some((id, vol))
                })
                .flatten();
                if let Some((id, vol_opt)) = drag_end {
                    if GetCapture() == hwnd {
                        let _ = ReleaseCapture();
                    }
                    if let Some(vol) = vol_opt {
                        apply_slider_live(id, vol);
                    }
                    commit_slider(id);
                    changed();
                    return LRESULT(0);
                }
                let (chip, mon) = with(|s| {
                    let chip = s
                        .chip_pressed
                        .take()
                        .filter(|c| chip_at(s, lp) == Some(*c))
                        .map(|c| (c, s.owner));
                    let mon = s
                        .mon_pressed
                        .take()
                        .filter(|i| mon_hit_at(s, lp) == Some(*i))
                        .and_then(|i| s.mon_hits.get(i).map(|(a, _)| a.clone()));
                    (chip, mon)
                })
                .unwrap_or_default();
                if let Some((c, owner)) = chip {
                    c.choose(owner);
                    changed();
                } else if let Some(action) = mon {
                    if let Some(index) = with(|s| run_mon_action(s, action)).flatten() {
                        window::select_monitor_index(index);
                        if !window::detached() {
                            window::request_remote_windows(false);
                        }
                    }
                    changed();
                } else {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    let _ = UpdateWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                let was_drag = with(|s| s.slider_drag.take()).flatten();
                if let Some(id) = was_drag {
                    commit_slider(id);
                    changed();
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Tooltip window proc (click-through Acrylic pill).
unsafe extern "system" fn tip_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::window::dispatch_ui(hwnd, msg, wp, lp, tip_wndproc_message)
}

unsafe fn tip_wndproc_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE => LRESULT(0),
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_NCACTIVATE => DefWindowProcW(hwnd, WM_NCACTIVATE, WPARAM(1), lp),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_PAINT => {
                paint_tip_window(hwnd);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Collapsed fullscreen grabber window proc (click-through tiny pill).
unsafe extern "system" fn tab_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::window::dispatch_ui(hwnd, msg, wp, lp, tab_wndproc_message)
}

unsafe fn tab_wndproc_message(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_NCHITTEST => LRESULT(HTCLIENT as isize),
            WM_SETCURSOR => {
                let dragging = with(|s| s.tab_dragging).unwrap_or(false);
                let cur = if dragging { IDC_SIZEWE } else { IDC_HAND };
                if let Ok(c) = LoadCursorW(None, cur) {
                    SetCursor(Some(c));
                }
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                let mut p = POINT::default();
                let have_cursor = GetCursorPos(&mut p).is_ok();
                let need_redraw = with(|s| {
                    if !s.full {
                        return false;
                    }
                    if s.tab_pressed && have_cursor {
                        let px = gdi::scale(s.owner);
                        let dx = p.x - s.tab_drag_start_x;
                        if !s.tab_dragging && dx.abs() >= px(BAR_TAB_DRAG_THRESHOLD) {
                            s.tab_dragging = true;
                        }
                        if s.tab_dragging {
                            let (_, client_w) = owner_top(s.owner);
                            let tab_w = px(BAR_TAB_W + 6) + px(BAR_TAB_PAD_X) * 2;
                            let next = dragged_tab_ratio(s.tab_drag_start_ratio, dx, client_w, tab_w, px(16));
                            if (next - s.tab_x_ratio).abs() > 1e-4 {
                                s.tab_x_ratio = next;
                                s.collapsed_drawn = false;
                                return true;
                            }
                        }
                        return false;
                    }
                    if !s.tab_hover {
                        s.tab_hover = true;
                        s.collapsed_drawn = false;
                        return true;
                    }
                    false
                })
                .unwrap_or(false);
                if need_redraw {
                    let bar = toolbar();
                    if !bar.is_invalid() {
                        sync_ui(bar, SyncDirty::MOVE_ONLY);
                    }
                }
                track(hwnd, false);
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                let need_redraw = with(|s| {
                    if s.tab_hover && !s.tab_pressed {
                        s.tab_hover = false;
                        s.collapsed_drawn = false;
                        return true;
                    }
                    false
                })
                .unwrap_or(false);
                if need_redraw {
                    let bar = toolbar();
                    if !bar.is_invalid() {
                        sync_ui(bar, SyncDirty::MOVE_ONLY);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let mut p = POINT::default();
                let _ = GetCursorPos(&mut p);
                let captured = with(|s| {
                    if !s.full {
                        return false;
                    }
                    s.tab_pressed = true;
                    s.tab_dragging = false;
                    s.tab_hover = true;
                    s.tab_drag_start_x = p.x;
                    s.tab_drag_start_ratio = s.tab_x_ratio;
                    s.collapsed_drawn = false;
                    true
                })
                .unwrap_or(false);
                if captured {
                    SetCapture(hwnd);
                    let bar = toolbar();
                    if !bar.is_invalid() {
                        sync_ui(bar, SyncDirty::MOVE_ONLY);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                // Take pressed/dragging state BEFORE ReleaseCapture(), because
                // ReleaseCapture() synchronously sends WM_CAPTURECHANGED which
                // clears tab_pressed/tab_dragging.
                let (was_pressed, expand, redraw) = with(|s| {
                    if !s.tab_pressed {
                        return (false, false, false);
                    }
                    let was_drag = s.tab_dragging;
                    s.tab_pressed = false;
                    s.tab_dragging = false;
                    s.collapsed_drawn = false;
                    if !was_drag && s.full {
                        let now = Instant::now();
                        s.open = true;
                        s.last_near = now;
                        s.tab_hover = false;
                        (true, true, true)
                    } else {
                        (true, false, true)
                    }
                })
                .unwrap_or((false, false, false));
                if was_pressed && GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                let bar = toolbar();
                if !bar.is_invalid() {
                    if expand {
                        with(|s| start_animation(bar, s));
                        sync_ui(bar, SyncDirty::BAR_AND_TIP);
                    } else if redraw {
                        sync_ui(bar, SyncDirty::MOVE_ONLY);
                    }
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                let redraw = with(|s| {
                    if s.tab_pressed || s.tab_dragging || s.tab_hover {
                        s.tab_pressed = false;
                        s.tab_dragging = false;
                        s.tab_hover = false;
                        s.collapsed_drawn = false;
                        return true;
                    }
                    false
                })
                .unwrap_or(false);
                if redraw {
                    let bar = toolbar();
                    if !bar.is_invalid() {
                        sync_ui(bar, SyncDirty::MOVE_ONLY);
                    }
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
