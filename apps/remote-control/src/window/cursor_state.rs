use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, WPARAM},
    Graphics::Gdi::ScreenToClient,
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            DestroyCursor, GetClientRect, GetCursorPos, HCURSOR, HTCLIENT, PostMessageW, SendMessageW,
            SetCursor, WM_MOUSEMOVE, WM_SETCURSOR, WindowFromPoint,
        },
    },
};

use crate::{
    cursor::{self, CursorImage},
    log,
    proto::Msg,
    view_scale,
};

use super::{WM_APP_CURSOR, active, current_monitor_wh, fullscreen, game_mouse, picture};

/// Maximum cached cursor images kept on the viewer (LRU).
const MAX_CURSORS: usize = 512;

/// Logical pixels from the top edge of the fullscreen picture where the local
/// arrow is always kept visible even when the host requests `Msg::CursorHidden`,
/// so the user can never fly blind while reaching the top fullscreen pill.
const FULLSCREEN_TOP_CURSOR_SAFE_PX: i32 = 20;

enum Shown {
    /// Nothing heard from the host yet: the local arrow.
    Local,
    Hidden,
    Remote(u32),
}

struct CursorEntry {
    image: CursorImage,
    revision: u64,
    last_used: u64,
    bgra: Option<Arc<Vec<u8>>>,
}

struct CursorStore {
    images: HashMap<u32, CursorEntry>,
    tick: u64,
    shown: Shown,
    evicted: Vec<u32>,
}

impl CursorStore {
    fn new() -> Self {
        Self { images: HashMap::new(), tick: 0, shown: Shown::Local, evicted: Vec::new() }
    }

    fn set_cursor_shape(&mut self, id: u32, image: CursorImage) {
        self.tick += 1;
        let t = self.tick;
        if self.images.contains_key(&id) {
            self.evicted.push(id);
        } else if self.images.len() >= MAX_CURSORS
            && let Some(old_id) = self.images.iter().min_by_key(|(_, e)| e.last_used).map(|(k, _)| *k)
        {
            self.images.remove(&old_id);
            self.evicted.push(old_id);
        }
        self.images.insert(id, CursorEntry { image, revision: t, last_used: t, bgra: None });
        self.shown = Shown::Remote(id);
    }

    fn set_cursor_use(&mut self, id: u32) {
        self.tick += 1;
        let t = self.tick;
        if let Some(e) = self.images.get_mut(&id) {
            e.last_used = t;
        }
        self.shown = Shown::Remote(id);
    }
}

struct HostCursorState {
    /// Host-local cursor position in normalized stream coordinates (0..=65535), when not driven by controller.
    pos: Mutex<Option<(u16, u16)>>,
    dirty: AtomicBool,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl HostCursorState {
    const fn new() -> Self {
        Self {
            pos: Mutex::new(None),
            dirty: AtomicBool::new(false),
            wake: Mutex::new(None),
        }
    }
}

#[derive(Clone, Copy)]
struct CachedCursor {
    generation: u64,
    rect: RECT,
    stream: (u32, u32),
    dpi: u32,
    fullscreen: bool,
    manual_off: bool,
    hidden: bool,
    top_safe_px: i32,
    resolved: Option<Option<HCURSOR>>,
}

pub(crate) struct CursorUi {
    /// Cursors built from the host's images, by id (`(scaled_w, scaled_h, HCURSOR)`).
    built: RefCell<HashMap<u32, (u16, u16, HCURSOR)>>,
    /// Cached resolved cursor for zero-lock `WM_SETCURSOR` hot path.
    cached: Cell<Option<CachedCursor>>,
}

impl CursorUi {
    pub(crate) fn new() -> Self {
        Self {
            built: RefCell::default(),
            cached: Cell::new(None),
        }
    }
}

pub struct HostCursorOverlay {
    pub x_norm: u16,
    pub y_norm: u16,
    pub shape_id: u32,
    pub revision: u64,
    pub width: u16,
    pub height: u16,
    pub disp_w: u16,
    pub disp_h: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub monitor_wh: Option<(u32, u32)>,
    pub bgra: Arc<Vec<u8>>,
}

pub fn set_cursor_dump(dir: PathBuf) {
    let win = crate::window::current_instance();
    let _ = win.cursor.cursor_dump.set(dir);
}

pub(super) fn clear_cursor_wake() {
    let win = crate::window::current_instance();
    win.cursor.host_cursor_state.wake.lock().unwrap().take();
}

/// Registers a callback invoked when the host-local cursor moves.
pub fn set_cursor_wake(cb: Arc<dyn Fn() + Send + Sync>) {
    let win = crate::window::current_instance();
    *win.cursor.host_cursor_state.wake.lock().unwrap() = Some(cb);
}

fn wake_host_cursor(win: &super::WindowInstance) {
    win.cursor.host_cursor_state.dirty.store(true, Ordering::Relaxed);
    if let Some(cb) = win.cursor.host_cursor_state.wake.lock().unwrap().clone() {
        cb();
    }
}

pub fn set_host_cursor(pos: Option<(u16, u16)>) {
    let win = crate::window::current_instance();
    let changed = {
        let mut g = win.cursor.host_cursor_state.pos.lock().unwrap();
        if *g == pos {
            false
        } else {
            *g = pos;
            true
        }
    };
    if changed {
        wake_host_cursor(&win);
    }
}

pub fn take_host_cursor_dirty() -> bool {
    let win = crate::window::current_instance();
    win.cursor.host_cursor_state.dirty.swap(false, Ordering::Relaxed)
}

pub fn host_cursor_overlay() -> Option<HostCursorOverlay> {
    let win = crate::window::current_instance();
    if game_mouse::active() {
        return None;
    }
    let (x_norm, y_norm) = (*win.cursor.host_cursor_state.pos.lock().unwrap())?;
    let monitor_wh = current_monitor_wh();
    let mut store = win.cursor.cursors.lock().unwrap();
    let Shown::Remote(id) = store.shown else { return None };
    let e = store.images.get_mut(&id)?;
    let img = &e.image;
    let (disp_w, disp_h) = img.display_size();
    let bgra = e.bgra.get_or_insert_with(|| Arc::new(cursor::to_bgra(img))).clone();
    Some(HostCursorOverlay {
        x_norm, y_norm, shape_id: id, revision: e.revision,
        width: img.width, height: img.height, disp_w, disp_h,
        hot_x: img.hot_x, hot_y: img.hot_y, monitor_wh, bgra,
    })
}

/// Target viewer cursor size in physical pixels so the cursor keeps the exact
/// proportion it has on the host's physical display inside the letterboxed picture.
pub fn viewer_cursor_target_size(
    disp_w: u16,
    disp_h: u16,
    stream: (u32, u32),
    r: RECT,
    monitor_wh: Option<(u32, u32)>,
) -> (u16, u16) {
    let pic_w = (r.right - r.left).max(1) as f64;
    let stream_w = stream.0.max(1) as f64;
    let stream_h = stream.1.max(1) as f64;
    let stream_aspect = stream_w / stream_h;
    let desktop_w = monitor_wh
        .filter(|&(mw, mh)| mw > 0 && mh > 0)
        .filter(|&(mw, mh)| {
            let ma = mw as f64 / mh as f64;
            (ma - stream_aspect).abs() <= stream_aspect * 0.03
        })
        .map_or(stream_w, |(mw, _)| mw as f64);
    let scale = (pic_w / desktop_w).max(0.01);
    let tw = ((disp_w.max(1) as f64) * scale).round().clamp(8.0, cursor::MAX_SIDE as f64) as u16;
    let th = ((disp_h.max(1) as f64) * scale).round().clamp(8.0, cursor::MAX_SIDE as f64) as u16;
    (tw, th)
}

/// A cursor message from the host (any thread).
pub fn remote_cursor(m: Msg) {
    let win = crate::window::current_instance();
    let hidden = matches!(m, Msg::CursorHidden);
    {
        let mut c = win.cursor.cursors.lock().unwrap();
        match m {
            Msg::CursorShape { id, image } => {
                let (dw, dh) = image.display_size();
                log!(
                    "cursor {id}: {}x{} (host {}x{}) {}, hotspot ({}, {})",
                    image.width,
                    image.height,
                    dw,
                    dh,
                    if image.is_color() { "colour" } else { "monochrome" },
                    image.hot_x,
                    image.hot_y
                );
                c.set_cursor_shape(id, image);
            }
            Msg::CursorUse { id } => c.set_cursor_use(id),
            Msg::CursorHidden => {
                if !matches!(c.shown, Shown::Hidden) {
                    log!("cursor hidden");
                }
                c.shown = Shown::Hidden;
            }
            _ => return,
        }
    }
    if hidden {
        set_host_cursor(None);
    } else if win.cursor.host_cursor_state.pos.lock().unwrap().is_some() {
        wake_host_cursor(&win);
    }
    invalidate_cursor(&win);
}

pub(super) fn invalidate_cursor(win: &super::WindowInstance) {
    win.cursor.generation.fetch_add(1, Ordering::Release);
    let h = win.picture.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_APP_CURSOR, WPARAM(0), LPARAM(0));
        }
    }
}

/// Only hide the local pointer on `Msg::CursorHidden` in full screen; windowed
/// mode falls back to the local arrow so the user never flies blind.
pub(super) fn should_hide_cursor(is_fullscreen: bool) -> bool {
    is_fullscreen
}

fn should_hide_cursor_at(is_fullscreen: bool, cursor_y_in_pic: Option<i32>, top_safe_px: i32) -> bool {
    if !should_hide_cursor(is_fullscreen) {
        return false;
    }
    !matches!(cursor_y_in_pic, Some(y) if y <= top_safe_px)
}

fn hide_remote_cursor(is_fullscreen: bool, cursor_y: Option<i32>, safe_px: i32, manual_off: bool) -> bool {
    !manual_off && should_hide_cursor_at(is_fullscreen, cursor_y, safe_px)
}

fn drain_evicted_built(evicted: &[u32]) -> Vec<HCURSOR> {
    let native_ctx = crate::window::ui_ctx();
    if evicted.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    {
        let mut built = native_ctx.cursor.built.borrow_mut();
        for id in evicted {
            if let Some((_, _, h)) = built.remove(id) {
                out.push(h);
            }
        }
    };
    out
}

fn destroy_cursors(list: Vec<HCURSOR>) {
    for h in list {
        unsafe {
            let _ = DestroyCursor(h);
        }
    }
}

fn picture_client_size(pic: HWND) -> (u32, u32) {
    let mut pic_rect = RECT::default();
    if !pic.is_invalid() {
        unsafe {
            let _ = GetClientRect(pic, &mut pic_rect);
        }
    }
    (pic_rect.right.max(1) as u32, pic_rect.bottom.max(1) as u32)
}

fn cursor_in_picture(pic: HWND) -> Option<POINT> {
    if pic.is_invalid() {
        return None;
    }
    let mut pt = POINT::default();
    unsafe {
        if GetCursorPos(&mut pt).is_ok() && ScreenToClient(pic, &mut pt).as_bool() {
            Some(pt)
        } else {
            None
        }
    }
}

/// The cursor to show over the picture: None for the local arrow, Some(None) for no cursor.
/// Scaled strictly to the host's physical screen proportion inside the displayed video frame.
fn remote_hcursor(
    pic: HWND,
    frame: Option<((u32, u32), RECT)>,
    is_fullscreen: bool,
    manual_off: bool,
) -> (Option<Option<HCURSOR>>, bool, i32, Vec<HCURSOR>) {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    let mut c = win.cursor.cursors.lock().unwrap();
    let evicted = std::mem::take(&mut c.evicted);
    let mut to_destroy = drain_evicted_built(&evicted);
    let id = match c.shown {
        Shown::Local => return (None, false, FULLSCREEN_TOP_CURSOR_SAFE_PX, to_destroy),
        Shown::Hidden => {
            let safe_px = if !pic.is_invalid() {
                let dpi = unsafe { GetDpiForWindow(pic) }.max(96) as i32;
                FULLSCREEN_TOP_CURSOR_SAFE_PX * dpi / 96
            } else {
                FULLSCREEN_TOP_CURSOR_SAFE_PX
            };
            let cursor_y = cursor_in_picture(pic).map(|p| p.y);
            return (
                if hide_remote_cursor(is_fullscreen, cursor_y, safe_px, manual_off) {
                    Some(None)
                } else {
                    None
                },
                true,
                safe_px,
                to_destroy,
            );
        }
        Shown::Remote(id) => id,
    };
    let Some((stream, rect)) = frame else {
        return (None, false, FULLSCREEN_TOP_CURSOR_SAFE_PX, to_destroy);
    };
    let mon_wh = current_monitor_wh();
    let res = (|| {
        let mut built = native_ctx.cursor.built.borrow_mut();
        let img = &c.images.get(&id)?.image;
        let (disp_w, disp_h) = img.display_size();
        let (tw, th) = viewer_cursor_target_size(disp_w, disp_h, stream, rect, mon_wh);
        if let Some(&(cw, ch, h)) = built.get(&id)
            && (cw, ch) == (tw, th)
        {
            return Some(Some(h));
        }
        match cursor::build_scaled(img, tw, th) {
            Ok(h) => {
                if let Some(dir) = win.cursor.cursor_dump.get() {
                    let scaled = cursor::scale_image(img, tw, th);
                    match cursor::dump(h, &scaled, &dir.join(format!("cursor-{id}.png"))) {
                        Ok(()) => log!("cursor {id} built at {}x{}, saved", scaled.width, scaled.height),
                        Err(e) => log!("cursor {id}: dump failed: {e:#}"),
                    }
                }
                if let Some((_, _, old)) = built.insert(id, (tw, th, h)) {
                    to_destroy.push(old);
                }
                Some(Some(h))
            }
            Err(e) => {
                log!("cursor {id}: {e:#}");
                None
            }
        }
    })();
    (res, false, FULLSCREEN_TOP_CURSOR_SAFE_PX, to_destroy)
}

/// Shows the current cursor now if the pointer is over the window, instead
/// of waiting for the next mouse move.
pub(super) fn refresh_cursor(hwnd: HWND) {
    crate::window::ui_ctx().cursor.cached.set(None);
    let mut p = Default::default();
    unsafe {
        if GetCursorPos(&mut p).is_ok() && WindowFromPoint(p) == hwnd {
            SendMessageW(
                hwnd,
                WM_SETCURSOR,
                Some(WPARAM(hwnd.0 as usize)),
                Some(LPARAM((WM_MOUSEMOVE << 16 | HTCLIENT) as isize)),
            );
        }
    }
}

pub(super) fn set_cursor(lparam: LPARAM) -> bool {
    let win = crate::window::current_instance();
    // Inactive or released input means the pointer is the local one again; watching
    // only (no input) still shows the host's cursor.
    let local = win.state.get().is_some_and(|s| s.input) && !active();
    if (lparam.0 & 0xffff) as u32 != HTCLIENT
        || local
        || crate::toolbar::has_modal_popup()
        || crate::toolbar::has_popup()
    {
        return false;
    }
    if game_mouse::active() {
        unsafe {
            SetCursor(None);
        }
        return true;
    }
    let generation = win.cursor.generation.load(Ordering::Acquire);
    let pic = picture();
    let Some(layout) = view_scale::current(pic, picture_client_size(pic)) else {
        return false;
    };
    let point = cursor_in_picture(pic);
    if !point.is_some_and(|p| !super::input::outside(p.x, p.y, layout.rect)) {
        return false;
    }
    let dpi = unsafe { GetDpiForWindow(pic) };
    let is_full = fullscreen();
    let manual_off = game_mouse::show_arrow_after_manual_off();
    let native_ctx = crate::window::ui_ctx();
    if let Some(c) = native_ctx.cursor.cached.get()
        && c.generation == generation
        && c.rect == layout.rect
        && c.stream == layout.stream
        && c.dpi == dpi
        && c.fullscreen == is_full
        && c.manual_off == manual_off
    {
        if c.hidden {
            if hide_remote_cursor(is_full, point.map(|p| p.y), c.top_safe_px, manual_off) {
                unsafe { SetCursor(None) };
                return true;
            }
            return false;
        }
        return match c.resolved {
            Some(h) => {
                unsafe { SetCursor(h) };
                true
            }
            None => false,
        };
    }
    let (res, hidden, top_safe_px, to_destroy) = remote_hcursor(pic, Some((layout.stream, layout.rect)), is_full, manual_off);
    native_ctx.cursor.cached.set(Some(CachedCursor {
        generation,
        rect: layout.rect,
        stream: layout.stream,
        dpi,
        fullscreen: is_full,
        manual_off,
        hidden,
        top_safe_px,
        resolved: res,
    }));
    let handled = match res {
        Some(h) => {
            unsafe { SetCursor(h) };
            true
        }
        None => false,
    };
    destroy_cursors(to_destroy);
    handled
}

pub(super) fn handle_app_cursor(hwnd: HWND) {
    let win = crate::window::current_instance();
    crate::window::ui_ctx().cursor.cached.set(None);
    if win.cursor.cursor_dump.get().is_some() {
        let pic = picture();
        let (_, _, _, to_destroy) = remote_hcursor(
            pic,
            view_scale::current(pic, picture_client_size(pic)).map(|l| (l.stream, l.rect)),
            fullscreen(),
            game_mouse::show_arrow_after_manual_off(),
        );
        destroy_cursors(to_destroy);
    }
    refresh_cursor(hwnd);
    let leftover = {
        let mut c = win.cursor.cursors.lock().unwrap();
        std::mem::take(&mut c.evicted)
    };
    destroy_cursors(drain_evicted_built(&leftover));
}

pub(super) fn clear_built_cursors() {
    let win = crate::window::current_instance();
    let native_ctx = crate::window::ui_ctx();
    native_ctx.cursor.cached.set(None);
    win.cursor.generation.fetch_add(1, Ordering::Release);
    {
        let mut built = native_ctx.cursor.built.borrow_mut();
        for (_, (_, _, h)) in built.drain() {
            unsafe {
                let _ = DestroyCursor(h);
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::{should_hide_cursor_at, viewer_cursor_target_size};

    #[test]
    fn cursor_waits_for_real_stream_and_rebuilds_with_the_same_shape() {
        use super::*;
        use crate::{audio::config::AudioSession, proto::MonitorDesc, quality::QualitySession, view::CtrlTx, window};
        let win = Arc::new(window::WindowInstance::empty());
        win.bind_sessions(Arc::new(QualitySession::empty()), Arc::new(AudioSession::empty())).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let state = window::WindowState::new(CtrlTx::new(tx, std::time::Instant::now()), (0, 0), true, false);
        assert!(win.state.set(state.clone()).is_ok());
        window::ViewerWindowHandle(win.clone()).with(|| {
            let resolve = || remote_hcursor(
                HWND::default(),
                state.stream_size().map(|stream| (stream, crate::vp::letterbox(stream, (960, 540)))),
                false,
                false,
            );
            let built_size = || window::ui_ctx().cursor.built.borrow().get(&7).map(|&(w, h, _)| (w, h));
            remote_cursor(Msg::CursorShape { id: 7, image: CursorImage {
                width: 32, height: 32, disp_w: 32, disp_h: 32, hot_x: 0, hot_y: 0,
                color: vec![255; 32 * 32 * 4], mask: vec![0; CursorImage::stride(32) * 32],
            }});
            assert!(resolve().0.is_none());
            window::set_stream((0, 1080));
            let before = win.cursor.generation.load(Ordering::Acquire);
            let mut monitor = MonitorDesc { width: 1920, height: 1080, ..Default::default() };
            window::set_monitors(0, std::slice::from_ref(&monitor));
            assert!(win.cursor.generation.load(Ordering::Acquire) > before);
            assert!(state.stream_size().is_none() && resolve().0.is_none() && built_size().is_none());
            let before = win.cursor.generation.load(Ordering::Acquire);
            window::set_stream((1920, 1080));
            assert!(win.cursor.generation.load(Ordering::Acquire) > before);
            assert!(resolve().0.flatten().is_some());
            assert_eq!(built_size(), Some((16, 16)));
            monitor.width = 3840;
            monitor.height = 2160;
            window::set_monitors(0, &[monitor]);
            let (h, _, _, old) = resolve();
            assert!(h.flatten().is_some());
            assert_eq!(built_size(), Some((8, 8)));
            assert_eq!(old.len(), 1);
            destroy_cursors(old);
            clear_built_cursors();
        });
    }


    #[test]
    fn cursor_target_size_matches_host_physical_screen_proportion() {
        // PETERBOOK (2880x1920, 175% DPI, CursorBaseSize=48 -> disp=72x72)
        // viewed fullscreen on 2560x1440 monitor -> letterboxed picture is 2160x1440 (0.75x) -> 54x54.
        assert_eq!(
            viewer_cursor_target_size(72, 72, (2880, 1920), crate::vp::letterbox((2880, 1920), (2560, 1440)), Some((2880, 1920))),
            (54, 54)
        );
        // Same host streamed at 720p (1080x720) in 2560x1440 fullscreen still uses 2880 monitor width -> 54x54.
        assert_eq!(
            viewer_cursor_target_size(72, 72, (1080, 720), crate::vp::letterbox((1080, 720), (2560, 1440)), Some((2880, 1920))),
            (54, 54)
        );
        // Local PC (2560x1440, 100% DPI, CursorBaseSize=48 -> disp=48x48) viewed fullscreen on 2560x1440 -> 48x48.
        assert_eq!(
            viewer_cursor_target_size(48, 48, (2560, 1440), crate::vp::letterbox((2560, 1440), (2560, 1440)), Some((2560, 1440))),
            (48, 48)
        );
        // Windowed 85% (2176x1180 -> letterbox 1770x1180) of 2880x1920 -> 72 * 1770 / 2880 = 44.25 -> 44x44.
        assert_eq!(
            viewer_cursor_target_size(72, 72, (2880, 1920), crate::vp::letterbox((2880, 1920), (2176, 1180)), Some((2880, 1920))),
            (44, 44)
        );
    }

    #[test]
    fn cursor_tracks_the_picture_not_the_monitor_or_window_size() {
        use super::RECT;
        let stream = (1920, 1080);
        let native = RECT { left: 960, top: 540, right: 2880, bottom: 1620 };
        let fit = RECT { left: 0, top: 0, right: 3840, bottom: 2160 };
        assert_eq!(viewer_cursor_target_size(32, 40, stream, native, Some(stream)), (32, 40));
        assert_eq!(viewer_cursor_target_size(32, 40, stream, fit, Some(stream)), (64, 80));
    }

    #[test]
    fn manual_off_uses_the_local_arrow_for_a_hidden_fullscreen_cursor() {
        assert!(!super::hide_remote_cursor(true, Some(300), 20, true));
        assert!(super::hide_remote_cursor(true, Some(300), 20, false));
        assert!(!super::hide_remote_cursor(true, Some(20), 20, false));
        assert!(!super::hide_remote_cursor(false, Some(300), 20, false));
    }

    #[test]
    fn fullscreen_hidden_cursor_stays_visible_in_top_safe_zone() {
        assert!(!should_hide_cursor_at(false, Some(0), 20));
        assert!(!should_hide_cursor_at(false, Some(500), 20));
        assert!(!should_hide_cursor_at(false, None, 20));
        assert!(!should_hide_cursor_at(true, Some(-2), 20));
        assert!(!should_hide_cursor_at(true, Some(0), 20));
        assert!(!should_hide_cursor_at(true, Some(20), 20));
        assert!(should_hide_cursor_at(true, Some(21), 20));
        assert!(should_hide_cursor_at(true, None, 20));
    }

    #[test]
    fn remote_cursor_shape_change_wakes_visible_host_cursor_overlay() {
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use crate::{audio::config::AudioSession, quality::QualitySession, view::CtrlTx, window};

        let win = Arc::new(window::WindowInstance::empty());
        win.bind_sessions(Arc::new(QualitySession::empty()), Arc::new(AudioSession::empty())).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let state = window::WindowState::new(CtrlTx::new(tx, std::time::Instant::now()), (0, 0), true, false);
        assert!(win.state.set(state).is_ok());

        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = wakes.clone();
        let img = |b: u8| CursorImage {
            width: 2, height: 2, disp_w: 2, disp_h: 2, hot_x: 0, hot_y: 0,
            color: vec![b; 2 * 2 * 4], mask: vec![0; CursorImage::stride(2) * 2],
        };

        window::ViewerWindowHandle(win).with(|| {
            set_cursor_wake(Arc::new(move || { wakes_cb.fetch_add(1, Ordering::Relaxed); }));

            // Without an active host cursor overlay, shape updates do not wake the overlay presenter.
            remote_cursor(Msg::CursorShape { id: 1, image: img(10) });
            assert!(!take_host_cursor_dirty());
            assert_eq!(wakes.load(Ordering::Relaxed), 0);

            // Once the overlay is visible, shape and use updates must dirty and wake it.
            set_host_cursor(Some((1000, 2000)));
            assert!(take_host_cursor_dirty());
            assert_eq!(wakes.load(Ordering::Relaxed), 1);

            remote_cursor(Msg::CursorShape { id: 2, image: img(20) });
            assert!(take_host_cursor_dirty());
            assert_eq!(wakes.load(Ordering::Relaxed), 2);

            remote_cursor(Msg::CursorUse { id: 1 });
            assert!(take_host_cursor_dirty());
            assert_eq!(wakes.load(Ordering::Relaxed), 3);

            clear_cursor_wake();
            clear_built_cursors();
        });
    }
}

pub(crate) struct CursorState {
    /// Where `--cursor-dump` saves a picture of each cursor built (for tests).
    cursor_dump: OnceLock<PathBuf>,
    /// The host's cursor images by id, filled from the network thread.
    cursors: Mutex<CursorStore>,
    /// Monotonic counter bumped on every cursor shape/visibility change for lock-free `WM_SETCURSOR`.
    generation: AtomicU64,
    host_cursor_state: HostCursorState,
}

impl CursorState {
    pub(crate) fn new() -> Self {
        Self {
            cursor_dump: OnceLock::new(),
            cursors: Mutex::new(CursorStore::new()),
            generation: AtomicU64::new(1),
            host_cursor_state: HostCursorState::new(),
        }
    }
}
