//! Top-level physical window geometry. Only the child below the client-drawn caption is video.
use windows::Win32::{
    Foundation::RECT,
    UI::WindowsAndMessaging::{
        WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_BOTTOMRIGHT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Resize {
    Fit,
    Drag(u32),
}

// A shell-owned or displayless window has no normal video rectangle to negotiate.
pub(super) fn may_fit(fullscreen: bool, maximized: bool, minimized: bool, unavailable: bool) -> bool {
    !(fullscreen || maximized || minimized || unavailable)
}

/// Maximise within a restored box; on a side drag follow that dimension, and on a
/// diagonal drag project the mouse corner onto the aspect line. Keep the opposite
/// corner fixed unless the monitor's usable area makes that impossible.
pub(super) fn constrain(
    r: RECT,
    work: RECT,
    chrome: (i32, i32),
    minimum: (i32, i32),
    source: (u32, u32),
    how: Resize,
) -> Option<RECT> {
    let (sw, sh) = (f64::from(source.0), f64::from(source.1));
    let (cx, cy) = chrome;
    let (ww, wh) = (work.right.checked_sub(work.left)?, work.bottom.checked_sub(work.top)?);
    if cx < 0 || cy < 0 || ww <= cx || wh <= cy || sw == 0.0 || sh == 0.0 {
        return None;
    }
    let (rw, rh) = (r.right.checked_sub(r.left)?, r.bottom.checked_sub(r.top)?);
    if rw <= 0 || rh <= 0 {
        return None;
    }
    let w = f64::from((rw - cx).max(1));
    let h = f64::from((rh - cy).max(1));
    let edge = match how {
        Resize::Fit => 0,
        Resize::Drag(e) => e,
    };
    let from_left = matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT);
    let from_top = matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT);
    let wanted = match how {
        Resize::Fit => (w / sw).min(h / sh),
        Resize::Drag(WMSZ_LEFT | WMSZ_RIGHT) => w / sw,
        Resize::Drag(WMSZ_TOP | WMSZ_BOTTOM) => h / sh,
        Resize::Drag(WMSZ_TOPLEFT | WMSZ_TOPRIGHT | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT) => {
            (w * sw + h * sh) / (sw * sw + sh * sh)
        }
        Resize::Drag(_) => return None,
    };
    let max = (f64::from(ww - cx) / sw).min(f64::from(wh - cy) / sh);
    let min = (f64::from((minimum.0 - cx).max(1)) / sw)
        .max(f64::from((minimum.1 - cy).max(1)) / sh)
        .min(max);
    let mut room = max;
    if how != Resize::Fit {
        let avail_w = if from_left {
            r.right.saturating_sub(work.left)
        } else {
            work.right.saturating_sub(r.left)
        };
        let avail_h = if from_top {
            r.bottom.saturating_sub(work.top)
        } else {
            work.bottom.saturating_sub(r.top)
        };
        room = room
            .min(f64::from(avail_w.saturating_sub(cx)) / sw)
            .min(f64::from(avail_h.saturating_sub(cy)) / sh)
            .max(min);
    }
    let scale = wanted.clamp(min, room);
    let width = ((sw * scale).round() as i32).clamp(1, ww - cx) + cx;
    let height = ((sh * scale).round() as i32).clamp(1, wh - cy) + cy;
    let x = if from_left {
        r.right.saturating_sub(width)
    } else {
        r.left
    };
    let y = if from_top {
        r.bottom.saturating_sub(height)
    } else {
        r.top
    };
    let x = x.clamp(work.left, work.right - width);
    let y = y.clamp(work.top, work.bottom - height);
    Some(RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    })
}

/// Retain the original fit budget across rotations only while the previous
/// result is still on screen. Snap and other shell resizes supply a new box.
#[derive(Clone, Copy)]
pub(super) struct FitBox {
    pub budget: (i32, i32),
    pub applied: (i32, i32),
}

pub(super) fn fit_budget(previous: Option<FitBox>, actual: (i32, i32)) -> (i32, i32) {
    previous.filter(|p| p.applied == actual).map_or(actual, |p| p.budget)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }
    fn size(r: RECT) -> (i32, i32) {
        (r.right - r.left, r.bottom - r.top)
    }
    #[test]
    fn rotation_restores_original_budget_but_external_resize_replaces_it() {
        let work = rect(0, 0, 1920, 1080);
        let old = (1600, 900);
        let fit = |(w, h), src| size(constrain(rect(0, 0, w, h), work, (0, 0), (100, 100), src, Resize::Fit).unwrap());
        let portrait = fit(old, (1080, 1920));
        let saved = Some(FitBox { budget: old, applied: portrait });
        assert_eq!(fit(fit_budget(saved, portrait), (1920, 1080)), old);
        assert_eq!(fit_budget(saved, (960, 1080)), (960, 1080));
    }

    #[test]
    fn only_a_normal_desktop_window_is_constrained() {
        for mask in 0..16 {
            assert_eq!(
                may_fit(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0, mask & 8 != 0),
                mask == 0
            );
        }
    }
    #[test]
    fn saved_normal_window_loses_black_bars_without_stretch_or_resolution_change() {
        // A 16:9 stream inside a formerly unrestricted frame on a 16:10 monitor.
        let old = rect(30, 15, 1850, 1219);
        let work = rect(0, 0, 1920, 1240);
        let chrome = (16, 72);
        let fitted = constrain(old, work, chrome, (320, 240), (1920, 1080), Resize::Fit).unwrap();
        assert_eq!(fitted, rect(30, 15, 1850, 1104));
        assert_eq!(
            constrain(fitted, work, chrome, (320, 240), (1920, 1080), Resize::Fit),
            Some(fitted)
        );
    }
    #[test]
    fn every_grip_preserves_ratio_and_its_opposite_anchor_across_dpi() {
        let work = rect(-3840, -200, 3840, 2160);
        for chrome in [(16, 54), (24, 81), (32, 108)] {
            for edge in [
                WMSZ_LEFT,
                WMSZ_RIGHT,
                WMSZ_TOP,
                WMSZ_BOTTOM,
                WMSZ_TOPLEFT,
                WMSZ_TOPRIGHT,
                WMSZ_BOTTOMLEFT,
                WMSZ_BOTTOMRIGHT,
            ] {
                let proposed = rect(-2920, 310, 1144, 801);
                let r = constrain(proposed, work, chrome, (320, 240), (1920, 1080), Resize::Drag(edge)).unwrap();
                let (w, h) = size(r);
                assert!(((w - chrome.0) * 9 - (h - chrome.1) * 16).abs() <= 13);
                if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
                    assert_eq!(r.right, proposed.right);
                } else {
                    assert_eq!(r.left, proposed.left);
                }
                if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
                    assert_eq!(r.bottom, proposed.bottom);
                } else {
                    assert_eq!(r.top, proposed.top);
                }
            }
        }
    }
    #[test]
    fn unusual_streams_tiny_work_areas_and_invalid_events_are_safe() {
        let work = rect(-400, 0, 400, 260);
        let huge = rect(-1000, 0, 5200, 2550);
        for src in [(3440, 1440), (1080, 1920), (1, 9000), (9000, 1)] {
            let r = constrain(huge, work, (8, 41), (320, 240), src, Resize::Fit).unwrap();
            assert!(r.left >= work.left && r.right <= work.right && r.top >= work.top && r.bottom <= work.bottom);
            let (w, h) = size(r);
            assert!(w > 8 && h > 41);
        }
        assert!(constrain(huge, work, (8, 41), (320, 240), (0, 720), Resize::Fit).is_none());
        assert!(constrain(huge, rect(0, 0, 5, 4), (8, 41), (320, 240), (1280, 720), Resize::Fit).is_none());
    }
}
