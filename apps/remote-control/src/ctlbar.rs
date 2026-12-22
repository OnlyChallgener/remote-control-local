//! The bar at the top of the host's screen while it is being controlled
//! (`target-plan` 6.5): "「name」正在控制 00:12 [隐藏] [断开]".
//!
//! When a session starts it slides down for a moment, then folds up into a
//! slim red pill at the top edge (`tab_hwnd`). Hovering the top edge never
//! auto-pops it; the local person clicks the red pill to expand it, or drags
//! the pill horizontally along the top edge to move it out of the way.
//! Clicking [隐藏] hides both the bar and the pill for the current session
//! (a hover tooltip explains how to disconnect from the main window); a new
//! session shows it again.
//!
//! The three windows request Windows capture exclusion. A low-level mouse
//! hook distinguishes local from injected input and tracks pill drags
//! without activating the window or taking focus from the controlled app.

use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetStockObject, InvalidateRect, NULL_PEN, PAINTSTRUCT, RoundRect, SelectObject},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, w},
};

use crate::{
    gdi::{self, Canvas, rect, rgb},
    i18n::{is_en, tr},
    log, theme,
};

#[cfg_attr(test, derive(Default))]
pub struct Bar {
    hwnd: Arc<AtomicIsize>,
    gone: Arc<AtomicBool>,
}

impl Drop for Bar {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Window units (96 DPI).
const HEIGHT: i32 = 36;
const FLOAT_Y: i32 = 10;
const MIN_BUTTON_W: i32 = 48;
const MIN_HIDE_W: i32 = 44;
const BUTTON_H: i32 = 26;
const BUTTON_R: i32 = 5;
const TAB_W: i32 = 64;
const TAB_H: i32 = 5;
const TAB_Y: i32 = 5;
const TAB_PAD_X: i32 = 6;
const TAB_PAD_B: i32 = 5;
const TAB_COLOR_KEY: u32 = 0x000000;
const TAB_DRAG_THRESHOLD: i32 = 8;
const SCREEN_MARGIN: i32 = 16;
/// Shown in full this long when the session starts.
const FIRST_SHOW: Duration = Duration::from_millis(1500);
/// Folds up this long after the pointer left the expanded bar.
const LINGER: Duration = Duration::from_secs(1);
/// Delay before showing the tooltip on [隐藏].
const TIP_DELAY: Duration = Duration::from_millis(300);
const SLIDE: f32 = 0.24;

const TIMER_ANIMATE: usize = 1;
const TIMER_WATCH: usize = 2;

const WM_REFRESH_BAR: u32 = WM_APP + 1;
#[cfg(test)]
const WM_TEST_TAB_MOUSE: u32 = WM_APP + 2;

thread_local! {
    static BAR: Cell<HWND> = Cell::new(HWND::default());
    static TAB: Cell<HWND> = Cell::new(HWND::default());
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static HOOK: Cell<Option<HHOOK>> = const { Cell::new(None) };
    static LOCAL: Cell<bool> = const { Cell::new(false) };
    static REFRESH_POSTED: Cell<bool> = const { Cell::new(false) };
}

// Win32 can re-enter while positioning or destroying any of the windows.
// Defer drawing to WM_PAINT and never manufacture a second mutable borrow.
fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|cell| cell.try_borrow_mut().ok().and_then(|mut state| state.as_mut().map(f)))
}

fn request_refresh() {
    let hwnd = BAR.get();
    if !hwnd.0.is_null()
        && !REFRESH_POSTED.replace(true)
        && unsafe { PostMessageW(Some(hwnd), WM_REFRESH_BAR, WPARAM(0), LPARAM(0)) }.is_err()
    {
        REFRESH_POSTED.set(false);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Btn {
    Hide,
    Disconnect,
}

struct BarPal {
    tint: u32,
    tint_a: f32,
    solid: u32,
    text: u32,
    clock: u32,
    clock_a: f32,
    red: u32,
    dot_halo_a: f32,
    hide_bg: u32,
    hide_bg_a: f32,
    hide_hot_a: f32,
    hide_down_a: f32,
    hide_fg: u32,
    stop_bg: u32,
    stop_bg_a: f32,
    stop_fg: u32,
    stop_hot: u32,
    stop_down: u32,
    tip_bg: u32,
}

const BAR_DARK: BarPal = BarPal {
    tint: 0x0b0e17,
    tint_a: 0.16,
    solid: 0x1b1d24,
    text: 0xf5f5f7,
    clock: 0xebebf5,
    clock_a: 0.65,
    red: 0xff453a,
    dot_halo_a: 0.24,
    hide_bg: 0xffffff,
    hide_bg_a: 0.08,
    hide_hot_a: 0.16,
    hide_down_a: 0.22,
    hide_fg: 0xd1d1d6,
    stop_bg: 0xff453a,
    stop_bg_a: 0.22,
    stop_fg: 0xff756c,
    stop_hot: 0xe03b31,
    stop_down: 0xc42d24,
    tip_bg: 0x22242c,
};

const BAR_LIGHT: BarPal = BarPal {
    tint: 0xffffff,
    tint_a: 0.38,
    solid: 0xf3f4f7,
    text: 0x1d1d1f,
    clock: 0x3c3c43,
    clock_a: 0.68,
    red: 0xe0352b,
    dot_halo_a: 0.16,
    hide_bg: 0x000000,
    hide_bg_a: 0.06,
    hide_hot_a: 0.12,
    hide_down_a: 0.18,
    hide_fg: 0x3c3c43,
    stop_bg: 0xff3b30,
    stop_bg_a: 0.14,
    stop_fg: 0xd92d20,
    stop_hot: 0xe0352b,
    stop_down: 0xc42820,
    tip_bg: 0xfafbfc,
};

fn bar_pal() -> &'static BarPal {
    if theme::light() { &BAR_LIGHT } else { &BAR_DARK }
}

struct State {
    name: String,
    on_click: Box<dyn Fn() + Send>,
    started: Instant,
    /// Width in pixels, and the parts' places (from `recompute_layout`).
    width: i32,
    text_w: i32,
    clock_w: i32,
    hide_w: i32,
    button_w: i32,
    /// 0 folded up, 1 down.
    t: f32,
    open: bool,
    last_frame: Instant,
    /// The pointer was on the expanded bar, or the bar just opened.
    last_near: Instant,
    hover: Option<Btn>,
    hover_since: Option<Instant>,
    pressed: Option<Btn>,
    pending: Option<Btn>,
    /// Normalized horizontal center along the top edge (`0.0..=1.0`).
    tab_x_ratio: f32,
    tab_hover: bool,
    tab_pressed: bool,
    tab_dragging: bool,
    tab_drag_start_x: i32,
    tab_drag_start_ratio: f32,
    /// Hidden for the rest of the current session.
    hidden: bool,
    /// The timer's text last drawn.
    shown_clock: String,
    receiving: Box<dyn Fn() -> bool + Send>,
    receiving_files: bool,
    x: i32,
    y: i32,
    glass: bool,
    bar_visible: bool,
    tab_hwnd: isize,
    tab_visible: bool,
    tip_hwnd: isize,
    tip_glass: bool,
    tip_visible: bool,
    tip_rect: RECT,
}

impl State {
    fn tab(&self) -> Option<HWND> {
        (self.tab_hwnd != 0).then_some(HWND(self.tab_hwnd as *mut _))
    }

    fn tip(&self) -> Option<HWND> {
        (self.tip_hwnd != 0).then_some(HWND(self.tip_hwnd as *mut _))
    }
}

/// Shows the bar until the returned value is dropped.
pub fn show(name: &str, on_click: impl Fn() + Send + 'static) -> Bar {
    show_with_receiving(name, on_click, || false)
}

pub(crate) fn show_with_receiving(name: &str, on_click: impl Fn() + Send + 'static,
    receiving: impl Fn() -> bool + Send + 'static,
) -> Bar {
    let hwnd = Arc::new(AtomicIsize::new(0));
    let now = Instant::now();
    let st = State {
        name: name.to_string(),
        on_click: Box::new(on_click),
        started: now,
        width: 0,
        text_w: 0,
        clock_w: 0,
        hide_w: 0,
        button_w: 0,
        t: 0.0,
        open: true,
        last_frame: now,
        last_near: now,
        hover: None,
        hover_since: None,
        pressed: None,
        pending: None,
        tab_x_ratio: 0.5,
        tab_hover: false,
        tab_pressed: false,
        tab_dragging: false,
        tab_drag_start_x: 0,
        tab_drag_start_ratio: 0.5,
        hidden: false,
        shown_clock: String::new(),
        receiving: Box::new(receiving),
        receiving_files: false,
        x: 0,
        y: 0,
        glass: false,
        bar_visible: false,
        tab_hwnd: 0,
        tab_visible: false,
        tip_hwnd: 0,
        tip_glass: false,
        tip_visible: false,
        tip_rect: RECT::default(),
    };
    let gone = Arc::new(AtomicBool::new(false));
    let (h, g) = (hwnd.clone(), gone.clone());
    let r = std::thread::Builder::new().name("control-bar".into()).spawn(move || {
        let mut st = st;
        // A window stays on the desktop it was made on: a bar made on the
        // lock screen would stay there after a remote unlock, unseen by the
        // person at this computer. So wait for their desktop, then show it.
        if crate::desktop::enabled() {
            while !crate::desktop::user_desktop_shown() {
                if g.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            st.last_near = Instant::now();
        }
        if let Err(e) = crate::desktop::follow() {
            log!("control bar: {e:#}");
        }
        if let Err(e) = run(st, &h, &g) {
            log!("control bar could not open: {e:#}");
        }
    });
    if let Err(e) = r {
        log!("control bar thread: {e}");
    }
    Bar { hwnd, gone }
}

fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

fn label(st: &State) -> String {
    let name = &st.name;
    let mut label = if is_en() { format!("{name} is controlling this PC") } else { format!("「{name}」正在控制") };
    if st.receiving_files { label.push_str(tr(" · 正在接收文件", " · Receiving files")); }
    label
}

fn hide_label() -> &'static str {
    tr("隐藏", "Hide")
}

fn button_label() -> &'static str {
    tr("断开", "Disconnect")
}

fn hide_tip_text() -> &'static str {
    tr("本次隐藏，如需断开请打开主界面", "Hide for this session — disconnect from the main window")
}

/// Computes the left X coordinate for a top-edge element of width `w` anchored
/// at `ratio` (`0.0..=1.0`) within `[0, screen_w]`, clamped with `margin`.
fn anchored_left(screen_w: i32, w: i32, ratio: f32, margin: i32) -> i32 {
    let min_l = margin;
    let max_l = (screen_w - margin - w).max(min_l);
    let center = screen_w as f32 * ratio.clamp(0.0, 1.0);
    let ideal = (center - w as f32 / 2.0).round() as i32;
    ideal.clamp(min_l, max_l)
}

/// Updates the normalized horizontal center ratio after dragging by `dx` pixels.
fn dragged_tab_ratio(start_ratio: f32, dx: i32, screen_w: i32, tab_w: i32, margin: i32) -> f32 {
    if screen_w <= 0 {
        return start_ratio.clamp(0.0, 1.0);
    }
    let min_center = (margin + tab_w / 2) as f32;
    let max_center = (screen_w - margin - tab_w / 2).max(margin + tab_w / 2) as f32;
    let start_center = (screen_w as f32 * start_ratio.clamp(0.0, 1.0)).clamp(min_center, max_center);
    let next_center = (start_center + dx as f32).clamp(min_center, max_center);
    (next_center / screen_w as f32).clamp(0.0, 1.0)
}

fn exclude_from_capture(hwnd: HWND) {
    if let Err(e) = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) } {
        log!("control bar: SetWindowDisplayAffinity: {e}");
    }
}

fn recompute_layout(hwnd: HWND, st: &mut State) {
    let px = gdi::scale(hwnd);
    let pal = bar_pal();
    let mut m = Canvas::offscreen(1, 1, rgb(pal.solid));
    let f = m.font(px(12), false);
    let clock_sample = if st.started.elapsed().as_secs() >= 3600 { "0:00:00" } else { "00:00" };
    st.text_w = m.text_width(&label(st), f);
    st.clock_w = m.text_width(clock_sample, f);
    st.hide_w = px(MIN_HIDE_W).max(m.text_width(hide_label(), f) + px(18));
    st.button_w = px(MIN_BUTTON_W).max(m.text_width(button_label(), f) + px(22));
    let text_x = if is_en() { px(28) } else { px(26) };
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let controls_w = text_x + px(8) + st.clock_w + px(14) + st.hide_w + px(6) + st.button_w + px(5);
    st.text_w = st.text_w.min((screen_w - 2 * px(SCREEN_MARGIN) - controls_w).max(0));
    st.width = controls_w + st.text_w;
    st.x = anchored_left(screen_w, st.width, st.tab_x_ratio, px(SCREEN_MARGIN));
    st.y = 0;
    st.tip_rect = RECT::default();
}

unsafe extern "system" fn tip_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE => LRESULT(0),
            WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
            WM_ERASEBKGND => LRESULT(1),
            WM_NCACTIVATE => DefWindowProcW(hwnd, WM_NCACTIVATE, WPARAM(1), lp),
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_PAINT if with_state(|st| paint_tip_window(hwnd, st)).is_some() => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn track_leave(hwnd: HWND) {
    let mut t = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut t);
    }
}

unsafe extern "system" fn tab_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                paint_tab(hwnd);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_NCHITTEST => LRESULT(if LOCAL.get() { HTCLIENT as isize } else { HTTRANSPARENT as isize }),
            WM_SETCURSOR => {
                let dragging = with_state(|st| st.tab_dragging).unwrap_or(false);
                if let Ok(c) = LoadCursorW(None, if dragging { IDC_SIZEWE } else { IDC_HAND }) {
                    SetCursor(Some(c));
                }
                LRESULT(1)
            }
            WM_MOUSEMOVE if LOCAL.get() => {
                if with_state(|st| !std::mem::replace(&mut st.tab_hover, true)).unwrap_or(false) {
                    request_refresh();
                }
                track_leave(hwnd);
                LRESULT(0)
            }
            0x02A3 /* WM_MOUSELEAVE */ => {
                if with_state(|st| std::mem::take(&mut st.tab_hover)).unwrap_or(false) {
                    request_refresh();
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn run(mut st: State, hwnd_out: &AtomicIsize, gone: &AtomicBool) -> windows::core::Result<()> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let class = w!("remote-control-bar");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let tab_class = w!("remote-control-bar-tab");
        let tab_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(tab_wndproc),
            hInstance: inst.into(),
            lpszClassName: tab_class,
            ..Default::default()
        };
        RegisterClassW(&tab_wc);
        let tip_class = w!("remote-control-bar-tip");
        let tip_wc = WNDCLASSW {
            lpfnWndProc: Some(tip_wndproc),
            hInstance: inst.into(),
            lpszClassName: tip_class,
            ..Default::default()
        };
        RegisterClassW(&tip_wc);

        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let style = WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN;
        let hwnd = CreateWindowExW(
            ex,
            class,
            &HSTRING::from("remote control"),
            style,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(inst.into()),
            None,
        )?;
        st.glass = theme::floating_backdrop(hwnd);
        exclude_from_capture(hwnd);

        let tab_ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let tab = CreateWindowExW(
            tab_ex,
            tab_class,
            &HSTRING::from(""),
            WS_POPUP,
            0,
            0,
            1,
            1,
            Some(hwnd),
            None,
            Some(inst.into()),
            None,
        );
        let tab_hwnd = match tab {
            Ok(tab) => {
                // Older DWM versions reject capture exclusion on per-pixel UpdateLayeredWindow surfaces.
                match SetLayeredWindowAttributes(tab, rgb(TAB_COLOR_KEY), 0, LWA_ALPHA | LWA_COLORKEY) {
                    Ok(()) => {
                        exclude_from_capture(tab);
                        st.tab_hwnd = tab.0 as isize;
                        tab
                    }
                    Err(e) => {
                        log!("control bar: could not initialize pill paint: {e}");
                        let _ = DestroyWindow(tab);
                        HWND::default()
                    }
                }
            }
            Err(e) => {
                log!("control bar: could not create the pill: {e}");
                HWND::default()
            }
        };

        let tip_ex = ex | WS_EX_TRANSPARENT;
        match CreateWindowExW(
            tip_ex,
            tip_class,
            &HSTRING::from(""),
            style,
            0,
            0,
            10,
            10,
            Some(hwnd),
            None,
            Some(inst.into()),
            None,
        ) {
            Ok(tip) => {
                st.tip_glass = theme::floating_backdrop(tip);
                exclude_from_capture(tip);
                st.tip_hwnd = tip.0 as isize;
            }
            Err(e) => log!("control bar: could not create the tooltip: {e}"),
        }

        recompute_layout(hwnd, &mut st);
        st.last_near = Instant::now();
        STATE.with(|cell| *cell.borrow_mut() = Some(st));
        BAR.set(hwnd);
        TAB.set(tab_hwnd);
        match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), Some(inst.into()), 0) {
            Ok(h) => HOOK.set(Some(h)),
            Err(e) => log!("control bar: mouse hook unavailable; controls are disabled: {e}"),
        }
        set_transparent(hwnd, true);
        set_transparent(tab_hwnd, true);
        hwnd_out.store(hwnd.0 as isize, Ordering::SeqCst);
        if gone.load(Ordering::SeqCst) {
            let _ = DestroyWindow(hwnd);
        } else {
            with_state(|st| sync_windows(hwnd, st));
            SetTimer(Some(hwnd), TIMER_ANIMATE, 15, None);
            SetTimer(Some(hwnd), TIMER_WATCH, 50, None);
        }
        let mut msg = MSG::default();
        loop {
            let result = GetMessageW(&mut msg, None, 0, 0).0;
            if result <= 0 {
                if result < 0 {
                    let _ = DestroyWindow(hwnd);
                }
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if let Some(h) = HOOK.take() {
            let _ = UnhookWindowsHookEx(h);
        }
        BAR.set(HWND::default());
        TAB.set(HWND::default());
        STATE.with(|cell| *cell.borrow_mut() = None);
        hwnd_out.store(0, Ordering::SeqCst);
        Ok(())
    }
}

/// How far the bar is down, eased.
fn eased(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// [断开] button rect in bar client coordinates.
fn button_rect(st: &State, px: &impl Fn(i32) -> i32) -> RECT {
    let (bw, bh) = (st.button_w, px(BUTTON_H));
    let l = st.width - px(5) - bw;
    let t = (px(HEIGHT) - bh) / 2;
    rect(l, t, l + bw, t + bh)
}

/// [隐藏] button rect in bar client coordinates.
fn hide_button_rect(st: &State, px: &impl Fn(i32) -> i32) -> RECT {
    let disc = button_rect(st, px);
    let (hw, bh) = (st.hide_w, px(BUTTON_H));
    let l = disc.left - px(6) - hw;
    let t = (px(HEIGHT) - bh) / 2;
    rect(l, t, l + hw, t + bh)
}

fn bar_y(st: &State, px: &impl Fn(i32) -> i32) -> i32 {
    let travel = px(FLOAT_Y) + px(HEIGHT) + px(14);
    let off = ((1.0 - eased(st.t)) * travel as f32).round() as i32;
    st.y + px(FLOAT_Y) - off
}

fn draw_tab(hwnd: HWND, st: &mut State, tab_a: f32) {
    let Some(tab_hwnd) = st.tab() else {
        return;
    };
    if st.hidden || tab_a <= 0.01 {
        if st.tab_visible {
            unsafe {
                let _ = ShowWindow(tab_hwnd, SW_HIDE);
            }
            st.tab_visible = false;
        }
        return;
    }
    let px = gdi::scale(hwnd);
    let th = px(TAB_H).max(3);
    let tw = px(TAB_W);
    let pad_x = px(TAB_PAD_X);
    let pad_t = px(TAB_Y);
    let pad_b = px(TAB_PAD_B);
    let (w, h) = (tw + pad_x * 2, pad_t + th + pad_b);
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let tx = anchored_left(screen_w, w, st.tab_x_ratio, px(SCREEN_MARGIN));
    let max_alpha = if st.tab_hover || st.tab_pressed { 245.0 } else { 204.0 };
    unsafe {
        let _ = SetLayeredWindowAttributes(tab_hwnd, rgb(TAB_COLOR_KEY), (tab_a * max_alpha).round() as u8, LWA_ALPHA | LWA_COLORKEY);
        let flags = SWP_NOACTIVATE | if st.tab_visible { SWP_NOZORDER } else { SWP_SHOWWINDOW };
        let _ = SetWindowPos(tab_hwnd, Some(HWND_TOPMOST), tx, st.y, w, h, flags);
    }
    st.tab_visible = true;
}

fn paint_tab(hwnd: HWND) {
    let px = gdi::scale(BAR.get());
    let (x, y) = (px(TAB_PAD_X), px(TAB_Y));
    let (w, h) = (px(TAB_W), px(TAB_H).max(3));
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let key = CreateSolidBrush(rgb(TAB_COLOR_KEY));
        FillRect(dc, &ps.rcPaint, key);
        let _ = DeleteObject(key.into());

        let red = CreateSolidBrush(rgb(0xff453a));
        let brush = SelectObject(dc, red.into());
        let pen = SelectObject(dc, GetStockObject(NULL_PEN));
        // With NULL_PEN, GDI RoundRect excludes the bottom-right 1px boundary.
        let _ = RoundRect(dc, x, y, x + w + 1, y + h + 1, h, h);
        SelectObject(dc, pen);
        SelectObject(dc, brush);
        let _ = DeleteObject(red.into());
        let _ = EndPaint(hwnd, &ps);
    }
}

fn sync_tip(hwnd: HWND, st: &mut State) {
    let Some(tip_hwnd) = st.tip() else {
        return;
    };
    let show_tip = !st.hidden
        && st.t > 0.9
        && st.hover == Some(Btn::Hide)
        && st.pressed.is_none()
        && st.hover_since.is_some_and(|since| since.elapsed() >= TIP_DELAY);
    if !show_tip {
        if st.tip_visible {
            unsafe {
                let _ = ShowWindow(tip_hwnd, SW_HIDE);
            }
            st.tip_visible = false;
        }
        return;
    }
    if st.tip_visible && st.tip_rect != RECT::default() {
        return;
    }
    let px = gdi::scale(hwnd);
    let pal = bar_pal();
    let mut m = Canvas::offscreen(1, 1, rgb(pal.tip_bg));
    let f = m.font(px(12), false);
    let text = hide_tip_text();
    let tw = m.text_width(text, f) + px(18);
    let th = px(26);
    let hb = hide_button_rect(st, &px);
    let btn_cx = st.x + (hb.left + hb.right) / 2;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let tip_x = (btn_cx - tw / 2).clamp(px(8), (screen_w - px(8) - tw).max(px(8)));
    let tip_y = bar_y(st, &px) + px(HEIGHT) + px(6);
    let target = rect(tip_x, tip_y, tip_x + tw, tip_y + th);
    st.tip_rect = target;
    unsafe {
        let mut flags = SWP_NOACTIVATE;
        if !st.tip_visible {
            flags |= SWP_SHOWWINDOW;
            st.tip_visible = true;
        }
        let _ = SetWindowPos(tip_hwnd, Some(HWND_TOPMOST), tip_x, tip_y, tw, th, flags);
        let _ = InvalidateRect(Some(tip_hwnd), None, false);
    }
}

fn paint_tip_window(tip_hwnd: HWND, st: &State) {
    let px = gdi::scale(tip_hwnd);
    let pal = bar_pal();
    let (tint, tint_a) =
        if st.tip_glass && theme::transparency_enabled() { (pal.tint, pal.tint_a) } else { (pal.tip_bg, 1.0) };
    let mut c = Canvas::begin_glass(tip_hwnd, rgb(tint), tint_a);
    let f = c.font(px(12), false);
    let r = c.size;
    if !c.is_glass() {
        c.round(&r, px(8), Some(rgb(pal.tip_bg)), None);
    }
    c.text(&r, hide_tip_text(), f, rgb(pal.text), true);
}

fn sync_windows(hwnd: HWND, st: &mut State) {
    if st.hidden {
        if st.bar_visible {
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            st.bar_visible = false;
        }
        draw_tab(hwnd, st, 0.0);
        sync_tip(hwnd, st);
        return;
    }
    let px = gdi::scale(hwnd);
    let e = eased(st.t);
    let show_bar = e > 0.02;
    if show_bar {
        let y = bar_y(st, &px);
        let h = px(HEIGHT);
        unsafe {
            let mut flags = SWP_NOACTIVATE;
            if !st.bar_visible {
                flags |= SWP_SHOWWINDOW;
                st.bar_visible = true;
            }
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), st.x, y, st.width, h, flags);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    } else if st.bar_visible {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        st.bar_visible = false;
    }
    draw_tab(hwnd, st, (1.0 - e * 1.4).clamp(0.0, 1.0));
    sync_tip(hwnd, st);
}

fn paint_bar(hwnd: HWND, st: &mut State) {
    let px = gdi::scale(hwnd);
    let pal = bar_pal();
    let (tint, tint_a) =
        if st.glass && theme::transparency_enabled() { (pal.tint, pal.tint_a) } else { (pal.solid, 1.0) };
    let mut c = Canvas::begin_glass(hwnd, rgb(tint), tint_a);
    let ph = px(HEIGHT);
    let cy = ph / 2;
    c.circle_alpha(px(15), cy, px(6), Some((rgb(pal.red), pal.dot_halo_a)), None);
    c.circle(px(15), cy, px(3) + 1, Some(rgb(pal.red)), None);
    let f = c.font(px(12), false);
    let text_x = if is_en() { px(28) } else { px(26) };
    c.text(&rect(text_x, 0, text_x + st.text_w + 2, ph), &label(st), f, rgb(pal.text), false);
    st.shown_clock = clock(st.started.elapsed());
    let cx = text_x + st.text_w + px(8);
    c.text_alpha(&rect(cx, 0, cx + st.clock_w + 2, ph), &st.shown_clock, f, rgb(pal.clock), pal.clock_a, false);

    let hb = hide_button_rect(st, &px);
    let hide_a = if st.hover == Some(Btn::Hide) {
        if st.pressed == Some(Btn::Hide) { pal.hide_down_a } else { pal.hide_hot_a }
    } else {
        pal.hide_bg_a
    };
    c.round_alpha(&hb, px(BUTTON_R), Some((rgb(pal.hide_bg), hide_a)), None);
    c.text(&hb, hide_label(), f, rgb(pal.hide_fg), true);

    let b = button_rect(st, &px);
    let (fill, fill_a, fg) = if st.hover == Some(Btn::Disconnect) {
        (if st.pressed == Some(Btn::Disconnect) { pal.stop_down } else { pal.stop_hot }, 0.95, 0xffffff)
    } else {
        (pal.stop_bg, pal.stop_bg_a, pal.stop_fg)
    };
    c.round_alpha(&b, px(BUTTON_R), Some((rgb(fill), fill_a)), None);
    c.text(&b, button_label(), f, rgb(fg), true);
}

fn repaint(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn set_transparent(hwnd: HWND, transparent: bool) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let t = WS_EX_TRANSPARENT.0 as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, if transparent { ex | t } else { ex & !t });
    }
}

fn tab_contains(tab: HWND, p: POINT) -> bool {
    let mut r = RECT::default();
    !tab.0.is_null() && unsafe { GetWindowRect(tab, &mut r) }.is_ok() && gdi::inside(&r, p.x, p.y)
}

fn tab_hit(hwnd: HWND, tab: HWND, p: POINT) -> bool {
    let mut r = RECT::default();
    if tab.0.is_null() || unsafe { GetWindowRect(tab, &mut r) }.is_err() || !gdi::inside(&r, p.x, p.y) {
        return false;
    }
    // Color-keyed padding around the pill is click-through to WindowFromPoint,
    // so fall back to the painted pill center to confirm the tab is unobstructed.
    if unsafe { WindowFromPoint(p) } == tab {
        return true;
    }
    let px = gdi::scale(hwnd);
    let center = POINT {
        x: (r.left + r.right) / 2,
        y: (r.top + px(TAB_Y) + px(TAB_H).max(3) / 2).clamp(r.top, (r.bottom - 1).max(r.top)),
    };
    unsafe { WindowFromPoint(center) == tab }
}

fn tab_motion(hwnd: HWND, st: &mut State, x: i32) {
    let px = gdi::scale(hwnd);
    let dx = x.saturating_sub(st.tab_drag_start_x);
    st.tab_dragging |= dx.unsigned_abs() >= px(TAB_DRAG_THRESHOLD) as u32;
    if st.tab_dragging {
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let tab_w = px(TAB_W) + px(TAB_PAD_X) * 2;
        let ratio = dragged_tab_ratio(st.tab_drag_start_ratio, dx, screen_w, tab_w, px(SCREEN_MARGIN));
        if (ratio - st.tab_x_ratio).abs() > 1e-4 {
            st.tab_x_ratio = ratio;
            st.x = anchored_left(screen_w, st.width, ratio, px(SCREEN_MARGIN));
            request_refresh();
        }
    }
}

fn tab_click_opens(dragged: bool, inside: bool) -> bool {
    !dragged && inside
}

/// Observe the full physical gesture without SetCapture: the pill is never
/// foreground, so Win32 capture cannot reliably follow it outside its bounds.
fn tab_mouse(event: u32, pt: POINT) -> bool {
    let hwnd = BAR.get();
    let tab = TAB.get();
    with_state(|st| {
        if st.hidden || !st.tab_visible {
            return false;
        }
        match event {
            WM_LBUTTONDOWN if tab_hit(hwnd, tab, pt) => {
                st.tab_pressed = true;
                st.tab_dragging = false;
                st.tab_hover = true;
                st.tab_drag_start_x = pt.x;
                st.tab_drag_start_ratio = st.tab_x_ratio;
                request_refresh();
                true
            }
            WM_MOUSEMOVE if st.tab_pressed => {
                tab_motion(hwnd, st, pt.x);
                false
            }
            WM_MOUSEMOVE => {
                let over = tab_hit(hwnd, tab, pt);
                if std::mem::replace(&mut st.tab_hover, over) != over {
                    request_refresh();
                }
                false
            }
            WM_LBUTTONUP if st.tab_pressed => {
                tab_motion(hwnd, st, pt.x);
                let now = Instant::now();
                if tab_click_opens(st.tab_dragging, tab_contains(tab, pt)) {
                    st.open = true;
                    st.last_near = now;
                    st.last_frame = now;
                    unsafe {
                        SetTimer(Some(hwnd), TIMER_ANIMATE, 15, None);
                    }
                }
                st.tab_pressed = false;
                st.tab_dragging = false;
                st.tab_hover = false;
                request_refresh();
                true
            }
            _ => false,
        }
    })
    .unwrap_or(false)
}

/// Injected input must not complete a physical gesture, even if it arrives
/// inside the bar or before a queued release is dispatched.
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let m = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let injected = m.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED) != 0;
        let local = !injected;
        if LOCAL.replace(local) != local {
            set_transparent(BAR.get(), !local);
            set_transparent(TAB.get(), !local);
        }
        if !local {
            if with_state(|st| {
                let dirty = st.tab_pressed || st.tab_hover || st.hover.is_some() || st.pressed.is_some();
                st.tab_pressed = false;
                st.tab_dragging = false;
                st.tab_hover = false;
                st.hover = None;
                st.hover_since = None;
                st.pressed = None;
                dirty
            })
            .unwrap_or(false)
            {
                request_refresh();
            }
        } else {
            let event = wp.0 as u32;
            if tab_mouse(event, m.pt) || bar_click(event, m.pt) {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// True only while the local person's pointer is on the already-expanded bar
/// (hovering the top edge while collapsed never auto-expands it).
fn near(hwnd: HWND, st: &State) -> bool {
    if st.hidden || !LOCAL.get() || st.t <= 0.5 {
        return false;
    }
    let px = gdi::scale(hwnd);
    let mut p = POINT::default();
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return false;
    }
    p.x >= st.x && p.x < st.x + st.width && p.y >= st.y && p.y < st.y + px(FLOAT_Y + HEIGHT) + px(6)
}

fn watch(hwnd: HWND, st: &mut State) {
    if st.hidden {
        return;
    }
    let now = Instant::now();
    let receiving = (st.receiving)();
    if receiving || near(hwnd, st) {
        st.last_near = now;
    }
    if receiving != st.receiving_files {
        st.receiving_files = receiving;
        recompute_layout(hwnd, st);
        sync_windows(hwnd, st);
        repaint(hwnd);
    }
    let open =
        st.tab().is_none() || HOOK.get().is_none() || st.started.elapsed() < FIRST_SHOW || now - st.last_near < LINGER;
    if open != st.open {
        st.open = open;
        st.last_frame = now;
        if !open {
            st.hover = None;
            st.hover_since = None;
            st.pressed = None;
            sync_tip(hwnd, st);
        }
        unsafe {
            SetTimer(Some(hwnd), TIMER_ANIMATE, 15, None);
        }
    }
    if st.t > 0.0 {
        let next = clock(st.started.elapsed());
        if next != st.shown_clock {
            if next.len() != st.shown_clock.len() {
                recompute_layout(hwnd, st);
                sync_windows(hwnd, st);
            } else {
                repaint(hwnd);
            }
        }
    }
    sync_tip(hwnd, st);
}

fn animate(hwnd: HWND, st: &mut State) {
    if st.hidden {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_ANIMATE);
        }
        return;
    }
    let now = Instant::now();
    let dt = (now - st.last_frame).as_secs_f32().min(0.05);
    st.last_frame = now;
    let target = if st.open { 1.0 } else { 0.0 };
    let step = dt / SLIDE;
    st.t = if st.t < target { (st.t + step).min(target) } else { (st.t - step).max(target) };
    sync_windows(hwnd, st);
    if st.t == target {
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_ANIMATE);
        }
    }
}

fn hit_button(hwnd: HWND, st: &State, x: i32, y: i32) -> Option<Btn> {
    if st.t <= 0.9 || st.hidden {
        return None;
    }
    let px = gdi::scale(hwnd);
    if gdi::inside(&button_rect(st, &px), x, y) {
        Some(Btn::Disconnect)
    } else if gdi::inside(&hide_button_rect(st, &px), x, y) {
        Some(Btn::Hide)
    } else {
        None
    }
}

/// Authorize both halves of a button click in the physical input hook,
/// not in queued WM_LBUTTON messages whose input source is no longer known.
fn bar_click(event: u32, point: POINT) -> bool {
    if !matches!(event, WM_LBUTTONDOWN | WM_LBUTTONUP) {
        return false;
    }
    let hwnd = BAR.get();
    with_state(|s| {
        let hit = if s.bar_visible && unsafe { WindowFromPoint(point) } == hwnd {
            let mut bounds = RECT::default();
            if unsafe { GetWindowRect(hwnd, &mut bounds) }.is_ok() {
                hit_button(hwnd, s, point.x - bounds.left, point.y - bounds.top)
            } else {
                None
            }
        } else {
            None
        };
        if event == WM_LBUTTONDOWN {
            s.pressed = hit;
        } else if let Some(pressed) = s.pressed.take() {
            if hit == Some(pressed) {
                s.pending.get_or_insert(pressed);
            }
            request_refresh();
            return true;
        }
        if hit.is_some() {
            request_refresh();
        }
        event == WM_LBUTTONDOWN && hit.is_some()
    })
    .unwrap_or(false)
}

fn refresh(hwnd: HWND, st: &mut State) {
    match st.pending.take() {
        Some(Btn::Disconnect) => (st.on_click)(),
        Some(Btn::Hide) => {
            st.hidden = true;
            st.open = false;
            st.hover = None;
            st.hover_since = None;
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ANIMATE);
                let _ = KillTimer(Some(hwnd), TIMER_WATCH);
            }
        }
        None => {}
    }
    sync_windows(hwnd, st);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCALCSIZE => LRESULT(0),
            WM_NCHITTEST => LRESULT(if LOCAL.get() { HTCLIENT as isize } else { HTTRANSPARENT as isize }),
            WM_ERASEBKGND => LRESULT(1),
            WM_NCACTIVATE => DefWindowProcW(hwnd, WM_NCACTIVATE, WPARAM(1), lp),
            WM_PAINT if with_state(|s| paint_bar(hwnd, s)).is_some() => LRESULT(0),
            #[cfg(test)]
            WM_TEST_TAB_MOUSE => {
                LOCAL.set(true);
                set_transparent(TAB.get(), false);
                let p = POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 };
                LRESULT(tab_mouse(wp.0 as u32, p) as isize)
            }
            WM_REFRESH_BAR => {
                REFRESH_POSTED.set(false);
                with_state(|s| refresh(hwnd, s));
                LRESULT(0)
            }
            WM_TIMER => {
                with_state(|s| match wp.0 {
                    TIMER_ANIMATE => animate(hwnd, s),
                    TIMER_WATCH => watch(hwnd, s),
                    _ => {}
                });
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                let hand = with_state(|s| s.hover.is_some()).unwrap_or(false);
                if let Ok(c) = LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }) {
                    SetCursor(Some(c));
                }
                LRESULT(1)
            }
            WM_MOUSEMOVE if LOCAL.get() => {
                with_state(|s| {
                    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
                    let on = hit_button(hwnd, s, x, y);
                    if on != s.hover {
                        s.hover = on;
                        s.hover_since = (on == Some(Btn::Hide)).then(Instant::now);
                        repaint(hwnd);
                        sync_tip(hwnd, s);
                    }
                });
                track_leave(hwnd);
                LRESULT(0)
            }
            0x02A3 /* WM_MOUSELEAVE */ => {
                with_state(|s| {
                    if s.hover.is_some() || s.pressed.is_some() {
                        s.hover = None;
                        s.hover_since = None;
                        s.pressed = None;
                        repaint(hwnd);
                        sync_tip(hwnd, s);
                    }
                });
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                with_state(|s| {
                    s.tab_pressed = false;
                    s.tab_dragging = false;
                    recompute_layout(hwnd, s);
                    sync_windows(hwnd, s);
                    if let Some(tab) = s.tab() {
                        repaint(tab);
                    }
                });
                LRESULT(0)
            }
            WM_SETTINGCHANGE => {
                let light_changed = theme::refresh_light();
                let trans_changed = theme::refresh_transparency();
                if light_changed || trans_changed {
                    theme::refresh_floating_backdrop(hwnd);
                    repaint(hwnd);
                    with_state(|s| {
                        if let Some(tip) = s.tip() {
                            theme::refresh_floating_backdrop(tip);
                            if s.tip_visible { repaint(tip); }
                        }
                    });
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                // The pill and tooltip are owned popups, so Windows closes
                // both before it destroys their owner.
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                PostQuitMessage(0);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchored_left_centers_and_clamps() {
        assert_eq!(anchored_left(1920, 200, 0.5, 16), 860);
        assert_eq!(anchored_left(1920, 200, 0.0, 16), 16);
        assert_eq!(anchored_left(1920, 200, 1.0, 16), 1920 - 16 - 200);
    }

    #[test]
    fn dragged_tab_ratio_moves_linearly_and_clamps() {
        let next = dragged_tab_ratio(0.5, 240, 1920, 76, 16);
        assert!((next - 0.625).abs() < 1e-4);
        let left = dragged_tab_ratio(0.5, -5000, 1920, 76, 16);
        assert!((left - (16.0 + 38.0) / 1920.0).abs() < 1e-4);
        let right = dragged_tab_ratio(0.5, 5000, 1920, 76, 16);
        assert!((right - (1920.0 - 16.0 - 38.0) / 1920.0).abs() < 1e-4);
    }

    #[test]
    fn tab_release_only_opens_on_a_click_inside_the_pill() {
        assert!(tab_click_opens(false, true));
        assert!(!tab_click_opens(false, false));
        assert!(!tab_click_opens(true, true));
        assert!(!tab_click_opens(true, false));
    }

    // Opens a non-activating preview on the interactive Windows desktop.
    #[test]
    #[ignore = "needs the interactive Windows desktop"]
    fn native_windows_are_excluded_and_close_with_owner() {
        fn wait_for(mut f: impl FnMut() -> bool) {
            let until = Instant::now() + Duration::from_secs(4);
            while !f() {
                assert!(Instant::now() < until, "control bar window did not reach expected state");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        struct Owned {
            owner: HWND,
            children: Vec<HWND>,
            tab: HWND,
        }
        unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> windows::core::BOOL {
            let state = unsafe { &mut *(data.0 as *mut Owned) };
            if unsafe { GetWindow(hwnd, GW_OWNER) }.ok() == Some(state.owner) {
                let mut class = [0u16; 64];
                let len = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
                match String::from_utf16_lossy(&class[..len]).as_str() {
                    "remote-control-bar-tab" => {
                        state.tab = hwnd;
                        state.children.push(hwnd);
                    }
                    "remote-control-bar-tip" => state.children.push(hwnd),
                    _ => {}
                }
            }
            true.into()
        }

        let bar = show("Tool bar test", || {});
        wait_for(|| bar.hwnd.load(Ordering::SeqCst) != 0);
        let hwnd = HWND(bar.hwnd.load(Ordering::SeqCst) as *mut _);
        let mut linked = Owned { owner: hwnd, children: Vec::new(), tab: HWND::default() };
        unsafe {
            EnumWindows(Some(collect), LPARAM(&mut linked as *mut _ as isize)).unwrap();
        }
        assert_eq!(linked.children.len(), 2);
        for window in [hwnd, linked.children[0], linked.children[1]] {
            let mut affinity = 0;
            unsafe {
                GetWindowDisplayAffinity(window, &mut affinity).unwrap();
            }
            assert_eq!(affinity, WDA_EXCLUDEFROMCAPTURE.0);
        }
        // Drive the same gesture handler against live Win32 windows,
        // without moving or clicking the person's real mouse.
        let bounds = || {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(linked.tab, &mut rect).unwrap(); }
            rect
        };
        let send = |event: u32, x: i32, y: i32| {
            let lp = LPARAM(((i64::from(y as u16) << 16) | i64::from(x as u16)) as isize);
            unsafe { SendMessageW(hwnd, WM_TEST_TAB_MOUSE, Some(WPARAM(event as usize)), Some(lp)) }.0
        };
        wait_for(|| unsafe { IsWindowVisible(linked.tab) }.as_bool() && !unsafe { IsWindowVisible(hwnd) }.as_bool());
        let old = bounds();
        let (x, y) = ((old.left + old.right) / 2, (old.top + old.bottom) / 2);
        assert_eq!(send(WM_LBUTTONDOWN, x, y), 1);
        let _ = send(WM_MOUSEMOVE, x + 160, y + 80);
        assert_eq!(send(WM_LBUTTONUP, x + 160, y + 80), 1);
        wait_for(|| bounds().left > old.left);
        assert!(!unsafe { IsWindowVisible(hwnd) }.as_bool(), "drag must not pop open the bar");

        let moved = bounds();
        // Top-edge transparent padding (y == moved.top) must still open the bar.
        let (x, y) = ((moved.left + moved.right) / 2, moved.top);
        assert_eq!(send(WM_LBUTTONDOWN, x, y), 1);
        assert_eq!(send(WM_LBUTTONUP, x, y), 1);
        wait_for(|| unsafe { IsWindowVisible(hwnd) }.as_bool());

        drop(bar);
        wait_for(|| {
            [hwnd, linked.children[0], linked.children[1]]
                .iter()
                .all(|window| !unsafe { IsWindow(Some(*window)) }.as_bool())
        });
    }

    #[test]
    fn clock_formats_minutes_and_hours() {
        assert_eq!(clock(Duration::from_secs(12)), "00:12");
        assert_eq!(clock(Duration::from_secs(3661)), "1:01:01");
    }
}
