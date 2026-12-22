//! macOS: the host's cursor, as on Windows: each distinct image is sent once
//! under an id (`Msg::CursorShape`), repeats cost only the id, and the host's
//! own pointer position is sent while someone moves it on the Mac itself.
//! The image is the system-wide cursor (`NSCursor.currentSystemCursor`),
//! drawn at the display's pixel scale.

#![allow(dead_code)]

use std::{
    collections::HashMap,
    ffi::c_void,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use objc2::{ClassType, rc::autoreleasepool};
use objc2_app_kit::NSCursor;
use tokio::sync::mpsc::UnboundedSender;

use crate::{log, pipeline::PipeShared, proto::Msg};

pub use rc_proto::proto::{CursorImage, MAX_CURSOR_SIDE as MAX_SIDE};

const POLL: Duration = Duration::from_millis(30);
const HOST_CURSOR_CACHE: usize = 256;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(cs: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        info: u32,
    ) -> *mut c_void;
    fn CGContextRelease(c: *mut c_void);
    fn CGContextDrawImage(c: *mut c_void, rect: crate::macsys::CGRect, image: *const c_void);
    fn CGContextSetInterpolationQuality(c: *mut c_void, q: i32);
    fn CGCursorIsVisible() -> u32;
}

/// kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little: BGRA in memory.
const BGRA_PREMULTIPLIED: u32 = 2 | (2 << 12);

/// The cursor's image at `scale` pixels per point: straight-alpha BGRA.
fn render(cursor: &NSCursor, scale: f64) -> Option<CursorImage> {
    let image = cursor.image();
    let size = image.size();
    let hot = cursor.hotSpot();
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    let scale = scale.clamp(1.0, 4.0);
    let w = ((size.width * scale).round() as usize).clamp(1, MAX_SIDE as usize);
    let h = ((size.height * scale).round() as usize).clamp(1, MAX_SIDE as usize);
    let cg = unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;
    let mut px = vec![0u8; w * h * 4];
    unsafe {
        let cs = CGColorSpaceCreateDeviceRGB();
        let ctx = CGBitmapContextCreate(px.as_mut_ptr() as *mut c_void, w, h, 8, w * 4, cs, BGRA_PREMULTIPLIED);
        CGColorSpaceRelease(cs);
        if ctx.is_null() {
            return None;
        }
        CGContextSetInterpolationQuality(ctx, 3);
        let rect = crate::macsys::CGRect {
            origin: crate::macsys::CGPoint { x: 0.0, y: 0.0 },
            size: crate::macsys::CGSize { width: w as f64, height: h as f64 },
        };
        CGContextDrawImage(ctx, rect, &*cg as *const _ as *const c_void);
        CGContextRelease(ctx);
    }
    // Straight alpha, as Windows cursors are.
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let stride = CursorImage::stride(w as u16);
    let img = CursorImage {
        width: w as u16,
        height: h as u16,
        hot_x: ((hot.x * scale).round() as u16).min(w as u16 - 1),
        hot_y: ((hot.y * scale).round() as u16).min(h as u16 - 1),
        disp_w: w as u16,
        disp_h: h as u16,
        color: px,
        mask: vec![0u8; stride * h],
    };
    img.valid().then_some(img)
}

fn digest(img: &CursorImage) -> u64 {
    let mut h = DefaultHasher::new();
    img.hash(&mut h);
    h.finish()
}

fn point_in_rect(rect: &crate::macsys::Rect, x: f64, y: f64) -> bool {
    rect.left < rect.right
        && rect.top < rect.bottom
        && x.is_finite()
        && y.is_finite()
        && x >= rect.left as f64
        && x < rect.right as f64
        && y >= rect.top as f64
        && y < rect.bottom as f64
}

/// Refresh display geometry independently from the much faster cursor sampler.
fn display_scales() -> Vec<(crate::macsys::Rect, f64)> {
    crate::macsys::active_displays().into_iter().filter_map(|d| {
        let b = crate::macsys::display_bounds(d);
        let (pixels, _) = crate::macsys::display_pixels(d);
        (b.width() > 0 && pixels > 0).then(|| (b, pixels as f64 / b.width() as f64))
    }).collect()
}

/// Host side, on its own thread until `sh.stop`. `_caps`: the viewer's; a
/// Mac host sends no relative-mouse (game) hints, so they do not matter here.
pub fn watch(out: UnboundedSender<(u64, Msg)>, sh: Arc<PipeShared>, _caps: u8) {
    // Shapes that mean "click here" or "type here" (`Msg::CursorMeta`), as
    // digests at each scale they were seen at.
    let mut kinds: HashMap<(u64, u64), u8> = HashMap::new();
    let known = |scale: f64, kinds: &mut HashMap<(u64, u64), u8>| {
        let sk = scale.to_bits();
        if kinds.keys().any(|(s, _)| *s == sk) {
            return;
        }
        autoreleasepool(|_| {
            // Asked by name: without an NSApplication (the `host` command)
            // AppKit may answer nil, which the typed bindings do not allow.
            let list: [(objc2::runtime::Sel, u8); 8] = [
                (objc2::sel!(IBeamCursor), 2),
                (objc2::sel!(pointingHandCursor), 1),
                (objc2::sel!(resizeLeftRightCursor), 1),
                (objc2::sel!(resizeUpDownCursor), 1),
                (objc2::sel!(crosshairCursor), 1),
                (objc2::sel!(openHandCursor), 1),
                (objc2::sel!(closedHandCursor), 1),
                (objc2::sel!(arrowCursor), 3),
            ];
            for (sel, k) in list {
                let c: Option<objc2::rc::Retained<NSCursor>> = unsafe { objc2::msg_send![NSCursor::class(), performSelector: sel] };
                if let Some(img) = c.and_then(|c| render(&c, scale)) {
                    kinds.insert((sk, digest(&img)), k);
                }
            }
        });
    };
    let mut ids: HashMap<u64, (u32, u64)> = HashMap::new();
    let mut next_id = 1u32;
    let mut tick = 0u64;
    let mut last_key: Option<(usize, u64)> = None;
    let mut last_meta: Option<u8> = None;
    let mut last_pos: Option<(f64, f64)> = None;
    // Missing SPI only disables the shortcut; never hide cursor changes.
    let seed = unsafe {
        let ptr = libc::dlsym(libc::RTLD_DEFAULT, c"CGSCurrentCursorSeed".as_ptr());
        (!ptr.is_null()).then(|| std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> u32>(ptr))
    };
    let mut last_seed = None;
    let mut scales = Vec::new();
    let mut refresh_scales = Instant::now();
    let mut shown = false;
    let mut last_norm: Option<(u16, u16)> = None;
    let mut shapes_sent = 0u64;
    let mut repeats = 0u64;
    let mut was_hidden = false;
    let mut hidden_while_shown = false;
    let mut previous = sh.output.generation();
    while !sh.stop.load(Ordering::Relaxed) {
        std::thread::sleep(if sh.viewer_away.load(Ordering::Relaxed) { Duration::from_millis(250) } else { POLL });
        let generation = sh.output.generation();
        if !sh.output.permits(generation) {
            continue;
        }
        if previous != generation {
            if out.send((generation, Msg::CursorPos { visible: false, x: 0, y: 0 })).is_err() {
                break;
            }
            previous = generation;
            ids.clear();
            last_key = None;
            last_meta = None;
            last_pos = None;
            shown = false;
            last_norm = None;
            was_hidden = false;
            hidden_while_shown = false;
        }
        let (x, y) = crate::inject::cursor_location();
        let moved = last_pos.is_some_and(|p| p != (x, y));
        last_pos = Some((x, y));
        let visible = unsafe { CGCursorIsVisible() } != 0;
        if !visible {
            if !was_hidden {
                was_hidden = true;
                hidden_while_shown = shown;
                shown = false;
                last_norm = None;
                last_key = None;
                last_meta = None;
                if out.send((generation, Msg::CursorHidden)).is_err() {
                    break;
                }
            }
            continue;
        }
        let restore_pos = was_hidden && hidden_while_shown;
        was_hidden = false;
        hidden_while_shown = false;
        let disp = *sh.display.lock().unwrap();
        let inside = point_in_rect(&disp, x, y);
        // The host's own pointer, while someone moves it on the Mac.
        let send_pos = if sh.ms_since_pointer_inject() < 150 {
            shown.then_some(None)
        } else if (moved || restore_pos) && inside {
            let p = crate::inject::desktop_to_stream(&disp, x, y);
            (!shown || last_norm != Some(p)).then_some(Some(p))
        } else if shown && !inside {
            Some(None)
        } else {
            None
        };
        if let Some(p) = send_pos {
            shown = p.is_some();
            last_norm = p;
            let (x, y) = p.unwrap_or((0, 0));
            if out.send((generation, Msg::CursorPos { visible: shown, x, y })).is_err() {
                break;
            }
        }
        if Instant::now() >= refresh_scales {
            scales = display_scales();
            refresh_scales = Instant::now() + Duration::from_secs(1);
        }
        let scale = scales.iter().find(|(b, _)| point_in_rect(b, x, y)).map_or(1.0, |(_, s)| *s);
        let signature = seed.map(|f| (unsafe { f() }, scale.to_bits()));
        if last_key.is_some() && signature.is_some() && signature == last_seed {
            continue;
        }
        known(scale, &mut kinds);
        let img = autoreleasepool(|_| {
            // We send the system-wide cursor separately, not composited into ScreenCaptureKit frames.
            #[allow(deprecated)]
            let img = NSCursor::currentSystemCursor().and_then(|cursor| render(&cursor, scale));
            img.or_else(|| {
                // AppKit can return nil without an NSApplication, even for the arrow.
                let arrow: Option<objc2::rc::Retained<NSCursor>> =
                    unsafe { objc2::msg_send![NSCursor::class(), performSelector: objc2::sel!(arrowCursor)] };
                arrow.and_then(|cursor| render(&cursor, scale))
            })
        });
        let Some(img) = img else { continue };
        last_seed = signature;
        let hash = digest(&img);
        let key = (img.width as usize, hash);
        if last_key == Some(key) {
            continue;
        }
        last_key = Some(key);
        let kind = kinds.get(&(scale.to_bits(), hash)).copied().unwrap_or(0);
        tick += 1;
        let msg = if let Some((id, t)) = ids.get_mut(&hash) {
            *t = tick;
            repeats += 1;
            Msg::CursorUse { id: *id }
        } else {
            if ids.len() >= HOST_CURSOR_CACHE
                && let Some(evict) = ids.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| *k)
            {
                ids.remove(&evict);
            }
            let id = next_id;
            next_id = next_id.wrapping_add(1).max(1);
            ids.insert(hash, (id, tick));
            shapes_sent += 1;
            Msg::CursorShape { id, image: img }
        };
        if out.send((generation, msg)).is_err() {
            break;
        }
        if last_meta != Some(kind) {
            last_meta = Some(kind);
            if out.send((generation, Msg::CursorMeta { kind })).is_err() {
                break;
            }
        }
    }
    log!("cursor watch stopped: {shapes_sent} shapes sent, {repeats} repeats sent as ids");
}

/// Premultiplied BGRA for drawing (the viewer's overlay).
pub fn to_bgra(img: &CursorImage) -> Vec<u8> {
    let (w, h) = (img.width as usize, img.height as usize);
    let stride = CursorImage::stride(img.width);
    let bit = |row: usize, x: usize| -> bool { img.mask.get(row * stride + x / 8).is_some_and(|b| (b & (0x80 >> (x % 8))) != 0) };
    if img.is_color() {
        let mut out = img.color.clone();
        if !out.chunks_exact(4).any(|px| px[3] != 0) {
            for y in 0..h {
                for x in 0..w {
                    let i = (y * w + x) * 4;
                    if bit(y, x) {
                        out[i..i + 4].fill(0);
                    } else {
                        out[i + 3] = 255;
                    }
                }
            }
        } else if out.chunks_exact(4).any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]) {
            for px in out.chunks_exact_mut(4) {
                let a = px[3] as u16;
                for c in &mut px[..3] {
                    *c = ((*c as u16 * a + 127) / 255) as u8;
                }
            }
        }
        return out;
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let px = match (bit(y, x), bit(h + y, x)) {
                (false, false) => [0, 0, 0, 255],
                (false, true) => [255, 255, 255, 255],
                (true, false) => [0, 0, 0, 0],
                (true, true) => [220, 220, 220, 220],
            };
            let i = (y * w + x) * 4;
            out[i..i + 4].copy_from_slice(&px);
        }
    }
    out
}

/// Nearest-neighbour scaling of a cursor image to `target_w` x `target_h`.
pub fn scale_image(img: &CursorImage, target_w: u16, target_h: u16) -> CursorImage {
    let (tw, th) = (target_w.clamp(1, MAX_SIDE), target_h.clamp(1, MAX_SIDE));
    if (tw, th) == (img.width, img.height) {
        return img.clone();
    }
    let bgra = to_bgra(img);
    let (w, h) = (img.width as usize, img.height as usize);
    let mut color = vec![0u8; tw as usize * th as usize * 4];
    for y in 0..th as usize {
        let sy = (y * h / th as usize).min(h - 1);
        for x in 0..tw as usize {
            let sx = (x * w / tw as usize).min(w - 1);
            let s = (sy * w + sx) * 4;
            let d = (y * tw as usize + x) * 4;
            color[d..d + 4].copy_from_slice(&bgra[s..s + 4]);
        }
    }
    CursorImage {
        width: tw,
        height: th,
        hot_x: ((img.hot_x as u32 * tw as u32) / img.width.max(1) as u32).min(tw as u32 - 1) as u16,
        hot_y: ((img.hot_y as u32 * th as u32) / img.height.max(1) as u32).min(th as u32 - 1) as u16,
        disp_w: tw,
        disp_h: th,
        color,
        mask: vec![0u8; CursorImage::stride(tw) * th as usize],
    }
}

/// Saves the cursor as a PNG (for tests).
pub fn dump(img: &CursorImage, path: &Path) -> Result<()> {
    if !img.valid() {
        bail!("invalid cursor image");
    }
    let bgra = to_bgra(img);
    let rgba: Vec<u8> = bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let png = crate::clipboard::png_encode(&crate::clipboard::Image { width: img.width as u32, height: img.height as u32, rgba })?;
    std::fs::write(path, png)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macsys::Rect;

    #[test]
    fn point_in_rect_handles_negative_fractional_edges_and_invalid_inputs() {
        let left = Rect { left: -1920, top: 0, right: 0, bottom: 1080 };
        let primary = Rect { left: 0, top: 0, right: 1512, bottom: 982 };
        let above = Rect { left: 0, top: -1080, right: 1920, bottom: 0 };

        // Negative fractional x just left of the primary display belongs to `left`, not `primary`.
        assert!(point_in_rect(&left, -0.5, 500.0));
        assert!(!point_in_rect(&primary, -0.5, 500.0));

        // Negative fractional y just above the primary display belongs to `above`, not `primary`.
        assert!(point_in_rect(&above, 500.0, -0.5));
        assert!(!point_in_rect(&primary, 500.0, -0.5));

        // Exact inclusive start edges and exclusive end edges.
        assert!(point_in_rect(&left, -1920.0, 0.0));
        assert!(point_in_rect(&left, -1.0, 1079.9));
        assert!(!point_in_rect(&left, 0.0, 0.0));
        assert!(!point_in_rect(&left, -1920.1, 0.0));
        assert!(!point_in_rect(&left, -10.0, 1080.0));

        assert!(point_in_rect(&primary, 0.0, 0.0));
        assert!(point_in_rect(&primary, 1511.9, 981.9));
        assert!(!point_in_rect(&primary, 1512.0, 0.0));
        assert!(!point_in_rect(&primary, 0.0, 982.0));

        // Empty or inverted rects never contain any point.
        let zero_w = Rect { left: 0, top: 0, right: 0, bottom: 100 };
        let zero_h = Rect { left: 0, top: 0, right: 100, bottom: 0 };
        let inverted = Rect { left: 100, top: 100, right: 0, bottom: 0 };
        assert!(!point_in_rect(&zero_w, 0.0, 50.0));
        assert!(!point_in_rect(&zero_h, 50.0, 0.0));
        assert!(!point_in_rect(&inverted, 50.0, 50.0));

        // Non-finite coordinates are rejected.
        assert!(!point_in_rect(&primary, f64::NAN, 100.0));
        assert!(!point_in_rect(&primary, 100.0, f64::NAN));
        assert!(!point_in_rect(&primary, f64::INFINITY, 100.0));
        assert!(!point_in_rect(&primary, f64::NEG_INFINITY, 100.0));
        assert!(!point_in_rect(&primary, 100.0, f64::INFINITY));
        assert!(!point_in_rect(&primary, 100.0, f64::NEG_INFINITY));

        // Extreme finite coordinates must not saturate into i32::MIN/i32::MAX rects,
        // and wide rects spanning i32::MIN..i32::MAX must not overflow width/height.
        let min_anchored = Rect { left: i32::MIN, top: i32::MIN, right: i32::MIN + 100, bottom: i32::MIN + 100 };
        let max_anchored = Rect { left: i32::MAX - 100, top: i32::MAX - 100, right: i32::MAX, bottom: i32::MAX };
        let wide = Rect { left: i32::MIN, top: i32::MIN, right: i32::MAX, bottom: i32::MAX };

        assert!(point_in_rect(&min_anchored, i32::MIN as f64, i32::MIN as f64));
        assert!(!point_in_rect(&min_anchored, -1e20, i32::MIN as f64));
        assert!(!point_in_rect(&min_anchored, f64::MIN, i32::MIN as f64));
        assert!(!point_in_rect(&min_anchored, i32::MIN as f64, -1e20));

        assert!(point_in_rect(&max_anchored, (i32::MAX - 1) as f64, (i32::MAX - 1) as f64));
        assert!(!point_in_rect(&max_anchored, 1e20, (i32::MAX - 1) as f64));
        assert!(!point_in_rect(&max_anchored, f64::MAX, (i32::MAX - 1) as f64));
        assert!(!point_in_rect(&max_anchored, (i32::MAX - 1) as f64, 1e20));

        assert!(point_in_rect(&wide, 0.0, 0.0));
        assert!(point_in_rect(&wide, i32::MIN as f64, i32::MIN as f64));
        assert!(!point_in_rect(&wide, i32::MAX as f64, 0.0));
        assert!(!point_in_rect(&wide, -1e20, 0.0));
        assert!(!point_in_rect(&wide, 1e20, 0.0));
        assert!(!point_in_rect(&wide, f64::MIN, f64::MAX));
    }
}
