//! Local presentation only. Each viewer owns its selection and its last successfully displayed
//! frame. The physical picture-child client rect (not monitor DPI, settings, or transport caps)
//! is the coordinate space shared by DXGI, the cursor and hit testing.
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::GetClientRect,
};

type Size = (u32, u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ViewMode {
    #[default]
    Fit,
    Native,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    pub(crate) rect: RECT,
    pub(crate) stream: Size,
    pub(crate) client: Size,
    pub(crate) mode: ViewMode,
    pub(crate) requested: ViewMode,
}

impl Layout {
    fn native_fits(stream: Size, client: Size) -> bool {
        stream.0 != 0 && stream.1 != 0 && stream.0 <= client.0 && stream.1 <= client.1
    }

    fn new(stream: Size, client: Size, requested: ViewMode) -> Self {
        let mode = if requested == ViewMode::Native && Self::native_fits(stream, client) {
            ViewMode::Native
        } else {
            ViewMode::Fit
        };
        let rect = if stream.0 == 0 || stream.1 == 0 || client.0 == 0 || client.1 == 0 {
            RECT::default()
        } else if mode == ViewMode::Native {
            let (w, h) = stream;
            let x = (client.0 - w) / 2;
            let y = (client.1 - h) / 2;
            RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
        } else {
            let mut r = crate::vp::letterbox(stream, client);
            // A highly elongated surface can round the other extent to zero on a tiny window.
            r.right = r.right.max(r.left + 1);
            r.bottom = r.bottom.max(r.top + 1);
            r
        };
        Self { rect, stream, client, mode, requested }
    }

    fn menu(self) -> (ViewMode, bool) {
        (self.mode, Self::native_fits(self.stream, self.client))
    }
}

#[derive(Default)]
pub(crate) struct State {
    wanted: ViewMode,
    displayed: Option<Layout>,
}

impl State {
    fn menu(&self, client: Size) -> (ViewMode, bool) {
        self.displayed.filter(|f| f.client == client).map(Layout::menu)
            .unwrap_or((ViewMode::Fit, false))
    }

    fn request(&mut self, client: Size, wanted: ViewMode) -> bool {
        let (_, native_enabled) = self.menu(client);
        if self.wanted == wanted || (wanted == ViewMode::Native && !native_enabled) {
            return false;
        }
        self.wanted = wanted;
        true
    }

    fn current(&self, client: Size) -> Option<Layout> {
        // Never target a future frame or use geometry from before a window resize.
        self.displayed.filter(|f| f.client == client && f.requested == self.wanted)
    }

    fn needs_redraw(&self) -> bool {
        self.displayed.is_some_and(|s| s.requested != self.wanted)
    }
}

fn context(hwnd: HWND) -> Option<std::sync::Arc<crate::window::WindowInstance>> {
    let win = crate::window::current_instance();
    win.owns_presentation_hwnd(hwnd).then_some(win)
}

fn picture_size() -> Size {
    let hwnd = crate::window::picture();
    let mut r = RECT::default();
    if hwnd.is_invalid() || unsafe { GetClientRect(hwnd, &mut r) }.is_err() { return (0, 0); }
    (r.right.max(0) as u32, r.bottom.max(0) as u32)
}

pub(crate) fn menu_state(hwnd: HWND) -> (ViewMode, bool) {
    let Some(win) = context(hwnd) else { return (ViewMode::Fit, false) };
    if crate::window::no_display() { return (ViewMode::Fit, false); }
    let size = picture_size();
    win.view_scale.lock().unwrap().menu(size)
}

pub(crate) fn request(hwnd: HWND, mode: ViewMode) -> bool {
    let Some(win) = context(hwnd) else { return false };
    let size = picture_size();
    if crate::window::no_display() { return false; }
    let changed = win.view_scale.lock().unwrap().request(size, mode);
    if changed { win.wake_presentation(); }
    changed
}

pub(crate) fn layout_for(hwnd: HWND, stream: Size, client: Size) -> Layout {
    let choice = context(hwnd).map(|win| win.view_scale.lock().unwrap().wanted).unwrap_or_default();
    Layout::new(stream, client, choice)
}

pub(crate) fn published(hwnd: HWND, layout: Layout) {
    let Some(win) = context(hwnd) else { return };
    let changed = {
        let mut state = win.view_scale.lock().unwrap();
        // A late frame must not revive a pointer target during a no-display transition.
        if crate::window::no_display() { return; }
        state.displayed.replace(layout) != Some(layout)
    };
    if changed { win.refresh_presentation_ui(); }
}

pub(crate) fn unpublish(hwnd: HWND) {
    let Some(win) = context(hwnd) else { return };
    let changed = win.view_scale.lock().unwrap().displayed.take().is_some();
    if changed { win.refresh_presentation_ui(); }
}

pub(crate) fn current(hwnd: HWND, client: Size) -> Option<Layout> {
    let win = context(hwnd)?;
    if crate::window::no_display() { return None; }
    win.view_scale.lock().unwrap().current(client)
}

pub(crate) fn needs_redraw(hwnd: HWND) -> bool {
    context(hwnd).is_some_and(|win| win.view_scale.lock().unwrap().needs_redraw())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ViewMode::{Fit, Native};

    fn bounds(layout: Layout) -> (i32, i32, i32, i32) {
        let r = layout.rect;
        (r.left, r.top, r.right, r.bottom)
    }

    #[test]
    fn local_scaling_4k_viewer_with_1080p_peer_uses_physical_sizes_and_exact_pixels() {
        let compose = |mode| Layout::new((1920, 1080), (3840, 2160), mode);
        assert_eq!((bounds(compose(Fit)), compose(Fit).mode), ((0, 0, 3840, 2160), Fit));
        assert_eq!((bounds(compose(Native)), compose(Native).mode), ((960, 540, 2880, 1620), Native));
    }

    #[test]
    fn local_scaling_native_centers_exact_pixels_and_fit_keeps_aspect_ratio() {
        let src = (1920, 1080);
        assert_eq!(bounds(Layout::new(src, (2560, 1440), Native)), (320, 180, 2240, 1260));
        assert_eq!(bounds(Layout::new(src, (3841, 2161), Native)), (960, 540, 2880, 1620));
        assert_eq!(bounds(Layout::new(src, (3840, 2131), Native)), (960, 525, 2880, 1605));
        assert_eq!(bounds(Layout::new((3840, 2160), (1000, 1000), Fit)), (0, 218, 1000, 781));
    }

    #[test]
    fn local_scaling_smaller_or_empty_window_never_misrepresents_native_pixels() {
        let layout = Layout::new((3840, 2160), (1920, 1080), Native);
        assert_eq!((layout.menu(), bounds(layout)), ((Fit, false), (0, 0, 1920, 1080)));
        for (stream, client) in [((0, 0), (0, 0)), ((0, 3), (10, 10)), ((10, 10), (20, 0))] {
            let zero = Layout::new(stream, client, Native);
            assert_eq!((zero.menu(), bounds(zero)), ((Fit, false), (0, 0, 0, 0)));
        }
    }

    #[test]
    fn local_scaling_resize_and_stale_frames_wait_for_actual_present() {
        let mut s = State::default();
        let src = (1920, 1080);
        let big = (3840, 2160);
        let small = (1200, 800);
        let frame = |client, mode| Layout::new(src, client, mode);
        assert_eq!(s.menu(big), (Fit, false));
        assert!(!s.request(big, Native));
        s.displayed = Some(frame(big, Fit));
        assert!(s.request(big, Native));
        s.displayed = Some(frame(big, Fit)); // stale in-flight frame reached Present
        assert!(s.current(big).is_none() && s.needs_redraw());
        s.displayed = Some(frame(big, Native));
        assert_eq!(s.current(big).unwrap().mode, Native);
        assert!(!s.needs_redraw());
        assert_eq!(s.menu(small), (Fit, false)); // awaiting the first present at the new size
        assert!(s.current(small).is_none());
        s.displayed = Some(frame(small, Native));
        assert_eq!(s.current(small).unwrap().mode, Fit);
        assert!(!s.needs_redraw()); // no rerender loop for persistent fallback
        s.displayed = Some(frame(big, Native));
        assert_eq!(s.menu(big), (Native, true));
        s.displayed = Some(frame(small, Native));
        assert!(s.request(small, Fit)); // abandon latent 1:1 without waiting for another resize
        s.displayed = Some(frame(big, Fit));
        assert_eq!(s.current(big).unwrap().mode, Fit);
    }
}
