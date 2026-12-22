//! The physical picture-child viewport of the last successful Present. Hit testing,
//! cursor drawing and the renderer must agree even while a window is resizing.
use windows::Win32::Foundation::{HWND, RECT};

type Size = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    pub(crate) rect: RECT,
    pub(crate) stream: Size,
    pub(crate) client: Size,
    epoch: u64,
}

impl Layout {
    fn new(stream: Size, client: Size, epoch: u64) -> Self {
        let rect = if stream.0 == 0 || stream.1 == 0 || client.0 == 0 || client.1 == 0 {
            RECT::default()
        } else {
            let mut r = crate::vp::letterbox(stream, client);
            r.right = r.right.max(r.left + 1);
            r.bottom = r.bottom.max(r.top + 1);
            r
        };
        Self {
            rect,
            stream,
            client,
            epoch,
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    displayed: Option<Layout>,
    // Retain the actual source size while the swap chain changes under the same display.
    pub(crate) source: Option<Size>,
    epoch: u64,
}

impl State {
    fn needs_present(&self) -> bool {
        self.source.is_some() && self.displayed.is_none()
    }

    fn current(&self, client: Size) -> Option<Layout> {
        self.displayed.filter(|f| f.client == client)
    }

    fn accept(&mut self, f: Layout) -> Option<(bool, bool)> {
        if f.epoch != self.epoch || f.rect.right <= f.rect.left || f.rect.bottom <= f.rect.top {
            return None;
        }
        let aspect_changed = self
            .source
            .is_none_or(|(w, h)| u64::from(w) * u64::from(f.stream.1) != u64::from(h) * u64::from(f.stream.0));
        self.source = Some(f.stream);
        Some((self.displayed.replace(f) != Some(f), aspect_changed))
    }

    fn invalidate(&mut self, reset_source: bool) -> bool {
        self.epoch = self.epoch.wrapping_add(1);
        if reset_source {
            self.source = None;
        }
        self.displayed.take().is_some()
    }
}

fn context(hwnd: HWND) -> Option<std::sync::Arc<crate::window::WindowInstance>> {
    let win = crate::window::current_instance();
    win.owns_presentation_hwnd(hwnd).then_some(win)
}

pub(crate) fn layout_for(hwnd: HWND, stream: Size, client: Size) -> Layout {
    let epoch = context(hwnd).map_or(0, |win| win.view_scale.lock().unwrap().epoch);
    Layout::new(stream, client, epoch)
}

pub(crate) fn published(hwnd: HWND, f: Layout) {
    let Some(win) = context(hwnd) else { return };
    let result = {
        let mut state = win.view_scale.lock().unwrap();
        if crate::window::no_display() {
            return;
        }
        state.accept(f)
    };
    if let Some((changed, aspect_changed)) = result {
        if changed {
            win.refresh_presentation_ui();
        }
        if aspect_changed {
            crate::window::request_picture_fit();
        }
    }
}

fn invalidate(hwnd: HWND, reset_source: bool) {
    let Some(win) = context(hwnd) else { return };
    let changed = win.view_scale.lock().unwrap().invalidate(reset_source);
    if changed {
        win.refresh_presentation_ui();
    }
}

pub(crate) fn unpublish(hwnd: HWND) {
    invalidate(hwnd, true);
}
pub(crate) fn viewport_changed(hwnd: HWND) {
    invalidate(hwnd, false);
}

// A rapid resize out and back can leave buffer dimensions unchanged while its
// viewport epoch is stale. Present the cached frame once, also on an idle host.
pub(crate) fn needs_present(hwnd: HWND) -> bool {
    context(hwnd).is_some_and(|win| win.view_scale.lock().unwrap().needs_present())
}

pub(crate) fn current(hwnd: HWND, client: Size) -> Option<Layout> {
    let win = context(hwnd)?;
    if crate::window::no_display() {
        return None;
    }
    win.view_scale.lock().unwrap().current(client)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fit_keeps_the_entire_frame_at_4k_and_at_mismatched_aspects() {
        let src = (1920, 1080);
        assert_eq!(
            Layout::new(src, (3840, 2160), 0).rect,
            RECT {
                left: 0,
                top: 0,
                right: 3840,
                bottom: 2160
            }
        );
        assert_eq!(
            Layout::new(src, (1920, 1200), 0).rect,
            RECT {
                left: 0,
                top: 60,
                right: 1920,
                bottom: 1140
            }
        );
        assert_eq!(Layout::new(src, (0, 10), 0).rect, RECT::default());
    }
    #[test]
    fn viewport_epoch_rejects_late_frames_even_after_resizing_back() {
        let mut state = State::default();
        let src = (1920, 1080);
        let client = (1800, 1000);
        let first = Layout::new(src, client, state.epoch);
        assert_eq!(state.accept(first), Some((true, true)));
        state.invalidate(false);
        assert_eq!(state.accept(first), None);
        assert!(state.needs_present());
        assert_eq!(state.current(client), None);
        let next = Layout::new((1280, 720), client, state.epoch);
        assert_eq!(state.accept(next), Some((true, false)));
        assert!(!state.needs_present());
        assert_eq!(state.current((1800, 1001)), None);
        state.invalidate(true);
        assert_eq!(state.source, None);
        assert!(!state.needs_present());
        assert_eq!(state.accept(next), None);
    }
}
