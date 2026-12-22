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
    Integer,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    pub(crate) rect: RECT,
    pub(crate) stream: Size,
    pub(crate) client: Size,
    pub(crate) mode: ViewMode,
    pub(crate) requested: ViewMode,
    integer_supported: bool,
}

impl Layout {
    fn new(stream: Size, client: Size, requested: ViewMode, integer_supported: bool) -> Self {
        let whole = if stream.0 > 0 && stream.1 > 0 {
            (client.0 / stream.0).min(client.1 / stream.1)
        } else { 0 };
        let (mode, factor) = match requested {
            ViewMode::Native if whole >= 1 => (ViewMode::Native, 1),
            ViewMode::Integer if whole >= 1 && integer_supported => (ViewMode::Integer, whole),
            _ => (ViewMode::Fit, 0),
        };
        let rect = if stream.0 == 0 || stream.1 == 0 || client.0 == 0 || client.1 == 0 {
            RECT::default()
        } else if factor > 0 {
            // Each product fits the corresponding physical client dimension by construction.
            let w = stream.0 * factor;
            let h = stream.1 * factor;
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
        Self { rect, stream, client, mode, requested, integer_supported }
    }

    fn menu(self) -> (ViewMode, bool, bool) {
        let fits = self.stream.0 != 0 && self.stream.1 != 0
            && self.stream.0 <= self.client.0 && self.stream.1 <= self.client.1;
        (self.mode, fits, fits && self.integer_supported)
    }
}

#[derive(Default)]
pub(crate) struct State {
    wanted: ViewMode,
    displayed: Option<Layout>,
}

impl State {
    fn menu(&self, client: Size) -> (ViewMode, bool, bool) {
        self.displayed.filter(|f| f.client == client).map(Layout::menu)
            .unwrap_or((ViewMode::Fit, false, false))
    }

    fn request(&mut self, client: Size, wanted: ViewMode) -> bool {
        let (_, native, integer) = self.menu(client);
        if self.wanted == wanted || !match wanted {
            ViewMode::Fit => true,
            ViewMode::Native => native,
            ViewMode::Integer => integer,
        } {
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

pub(crate) fn menu_state(hwnd: HWND) -> (ViewMode, bool, bool) {
    let Some(win) = context(hwnd) else { return (ViewMode::Fit, false, false) };
    if crate::window::no_display() { return (ViewMode::Fit, false, false); }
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

pub(crate) fn layout_for(hwnd: HWND, stream: Size, client: Size, integer_supported: bool) -> Layout {
    let choice = context(hwnd).map(|win| win.view_scale.lock().unwrap().wanted).unwrap_or_default();
    Layout::new(stream, client, choice, integer_supported)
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
    use ViewMode::{Fit, Integer, Native};

    fn bounds(layout: Layout) -> (i32, i32, i32, i32) {
        let r = layout.rect;
        (r.left, r.top, r.right, r.bottom)
    }

    #[test]
    fn local_scaling_4k_viewer_with_1080p_peer_uses_physical_sizes_and_exact_pixels() {
        let compose = |mode| Layout::new((1920, 1080), (3840, 2160), mode, true);
        assert_eq!(bounds(compose(Fit)), (0, 0, 3840, 2160));
        assert_eq!(bounds(compose(Native)), (960, 540, 2880, 1620));
        assert_eq!(bounds(compose(Integer)), (0, 0, 3840, 2160));
        assert_eq!(compose(Integer).mode, Integer);
        assert_eq!(compose(Fit).mode, Fit); // same rectangle but different filter
    }

    #[test]
    fn local_scaling_1440p_and_odd_dimensions_center_the_largest_whole_factor() {
        let src = (1920, 1080);
        assert_eq!(bounds(Layout::new(src, (2560, 1440), Integer, true)), (320, 180, 2240, 1260));
        assert_eq!(bounds(Layout::new(src, (3841, 2161), Integer, true)), (0, 0, 3840, 2160));
        assert_eq!(bounds(Layout::new(src, (3840, 2131), Integer, true)), (960, 525, 2880, 1605));
        assert_eq!(bounds(Layout::new((801, 599), (3457, 2161), Integer, true)), (527, 182, 2930, 1979));
        assert_eq!(bounds(Layout::new((3840, 2160), (1000, 1000), Fit, true)), (0, 218, 1000, 781));
    }

    #[test]
    fn local_scaling_reverse_link_and_vp_never_misrepresent_pixel_modes() {
        for choice in [Native, Integer] {
            let layout = Layout::new((3840, 2160), (1920, 1080), choice, true);
            assert_eq!(layout.menu(), (Fit, false, false));
            assert_eq!(bounds(layout), (0, 0, 1920, 1080));
        }
        let sw = Layout::new((1600, 900), (3840, 2160), Integer, true);
        let vp = Layout::new(sw.stream, sw.client, sw.requested, false);
        assert_eq!((sw.mode, bounds(sw)), (Integer, (320, 180, 3520, 1980)));
        assert_eq!((vp.menu(), bounds(vp)), ((Fit, true, false), (0, 0, 3840, 2160)));
        let one = Layout::new(sw.stream, sw.client, Native, false);
        assert_eq!(one.menu(), (Native, true, false));
        assert_eq!(bounds(one), (1120, 630, 2720, 1530));
        let zero = Layout::new((0, 0), (0, 0), Integer, false);
        assert_eq!((zero.menu(), bounds(zero)), ((Fit, false, false), (0, 0, 0, 0)));
    }

    #[test]
    fn local_scaling_resize_race_and_capability_fallback_wait_for_actual_present() {
        let mut s = State::default();
        let src = (1920, 1080);
        let big = (3840, 2160);
        let small = (1200, 800);
        let frame = |client, mode, gpu| Layout::new(src, client, mode, gpu);
        assert_eq!(s.menu(big), (Fit, false, false));
        assert!(!s.request(big, Native));
        s.displayed = Some(frame(big, Fit, true));
        assert!(s.request(big, Native));
        assert!(s.current(big).is_none() && s.needs_redraw());
        assert!(s.request(big, Integer));
        s.displayed = Some(frame(big, Native, true)); // old in-flight frame actually reached Present
        assert!(s.current(big).is_none() && s.needs_redraw());
        s.displayed = Some(frame(big, Integer, true));
        assert_eq!(s.current(big).unwrap().mode, Integer);
        assert!(!s.needs_redraw());
        assert_eq!(s.menu(small), (Fit, false, false)); // before first present at new window size
        assert!(s.current(small).is_none() && !s.request(small, Native));
        s.displayed = Some(frame(small, Integer, true));
        assert_eq!(s.current(small).unwrap().mode, Fit);
        assert!(!s.needs_redraw()); // no rerender loop for persistent fallback
        s.displayed = Some(frame(big, Integer, false));
        assert_eq!(s.menu(big), (Fit, true, false));
        assert!(!s.request(big, Integer));
        assert!(s.request(big, Fit)); // explicitly abandon a latent preference
        s.displayed = Some(frame(big, Fit, true));
        assert_eq!(s.current(big).unwrap().mode, Fit);
    }
}
