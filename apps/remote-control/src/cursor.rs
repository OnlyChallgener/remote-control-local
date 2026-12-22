//! Remote cursor shape. The host reads the cursor Windows shows (GetCursorInfo,
//! GetIconInfo) and sends each distinct image once under an id; after that a
//! repeat costs only the id. The viewer builds an HCURSOR from the same masks,
//! so colour, alpha and inverting (monochrome) cursors look as they do on the host.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use tokio::sync::mpsc::UnboundedSender;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree, POINT, RECT},
        Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateCompatibleDC, CreateDIBSection,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, GetBitmapBits, GetDC, GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
            MONITOR_DEFAULTTONEAREST, MonitorFromPoint, ReleaseDC, SelectObject,
        },
        Security::{
            Authorization::ConvertSidToStringSidW,
            GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken},
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
        UI::{
            HiDpi::{GetDpiForMonitor, GetDpiForSystem, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                CURSOR_CREATION_SCALING_NONE, CURSOR_SHOWING, CURSOR_SUPPRESSED, CURSORINFO, CreateIconIndirect,
                DI_NORMAL, DrawIconEx, GetClipCursor, GetCursorInfo, GetForegroundWindow, GetIconInfo,
                GetSystemMetrics, GetWindowRect, HCURSOR, HICON, ICONINFO, IDC_ARROW, IDC_CROSS,
                IDC_HAND, IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE,
                IsIconic, LoadCursorW, SM_CXCURSOR,
                SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_MOUSEPRESENT, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
            },
        },
    },
    core::{PWSTR, s, w},
};
use crate::reg::{HKEY_CURRENT_USER, HKEY_USERS, Key};

use crate::{log, pipeline::PipeShared, proto::Msg};

/// The cursor image and its size limit are shared with the Android viewer.
pub use rc_proto::proto::{CursorImage, MAX_CURSOR_SIDE as MAX_SIDE};
const POLL: Duration = Duration::from_millis(20);

/// Converts either a color or monochrome cursor into top-down premultiplied
/// 32-bit BGRA pixels for the D3D11 overlay (blended with `ONE`, see `torgb`).
pub fn to_bgra(img: &CursorImage) -> Vec<u8> {
    let (w, h) = (img.width as usize, img.height as usize);
    let stride = CursorImage::stride(img.width);
    let bit = |row: usize, x: usize| -> bool {
        img.mask
            .get(row * stride + x / 8)
            .is_some_and(|b| (b & (0x80 >> (x % 8))) != 0)
    };
    if img.is_color() {
        let mut out = img.color.clone();
        let has_alpha = out.chunks_exact(4).any(|px| px[3] != 0);
        if !has_alpha {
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
            // A color above its alpha: straight alpha, premultiply it.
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
            let and_b = bit(y, x);
            let xor_b = bit(h + y, x);
            let i = (y * w + x) * 4;
            let px = match (and_b, xor_b) {
                (false, false) => [0, 0, 0, 255],
                (false, true) => [255, 255, 255, 255],
                (true, false) => [0, 0, 0, 0],
                (true, true) => [220, 220, 220, 220],
            };
            out[i..i + 4].copy_from_slice(&px);
        }
    }
    out
}

struct Bitmaps(ICONINFO);

impl Drop for Bitmaps {
    fn drop(&mut self) {
        unsafe {
            if !self.0.hbmMask.is_invalid() {
                let _ = DeleteObject(self.0.hbmMask.into());
            }
            if !self.0.hbmColor.is_invalid() {
                let _ = DeleteObject(self.0.hbmColor.into());
            }
        }
    }
}

fn header(width: u16, height: u16) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The image of a cursor handle, or None if it cannot be read or is too large.
pub fn read(cursor: HCURSOR) -> Option<CursorImage> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(HICON(cursor.0), &mut ii).ok()?;
        let ii = Bitmaps(ii);
        let mut bm = BITMAP::default();
        if GetObjectW(ii.0.hbmMask.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut BITMAP as *mut _)) == 0 {
            return None;
        }
        let color = !ii.0.hbmColor.is_invalid();
        let (w, mask_h) = (bm.bmWidth, bm.bmHeight);
        let h = if color { mask_h } else { mask_h / 2 };
        if w < 1 || h < 1 || mask_h < 1 || bm.bmWidthBytes <= 0 || w > MAX_SIDE as i32 || h > MAX_SIDE as i32 {
            return None;
        }
        let (w, h) = (w as u16, h as u16);
        let stride = CursorImage::stride(w);
        let width_bytes = bm.bmWidthBytes as usize;
        let mask_rows = mask_h as usize;
        let raw_len = width_bytes.checked_mul(mask_rows)?;
        if raw_len > i32::MAX as usize {
            return None;
        }
        let mut raw = vec![0u8; raw_len];
        if GetBitmapBits(ii.0.hbmMask, raw_len as i32, raw.as_mut_ptr() as *mut _) as usize != raw_len {
            return None;
        }
        let mut mask = vec![0u8; stride * mask_rows];
        let row_bytes = width_bytes.min(stride);
        for (dst, src) in mask.chunks_exact_mut(stride).zip(raw.chunks_exact(width_bytes)) {
            dst[..row_bytes].copy_from_slice(&src[..row_bytes]);
        }
        let mut bgra = Vec::new();
        if color {
            bgra = vec![0u8; w as usize * h as usize * 4];
            let dc = GetDC(None);
            let mut bi = header(w, h);
            let n = GetDIBits(dc, ii.0.hbmColor, 0, h as u32, Some(bgra.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            if n != h as i32 {
                return None;
            }
        }
        let img = CursorImage {
            width: w,
            height: h,
            hot_x: ii.0.xHotspot.min((w - 1) as u32) as u16,
            hot_y: ii.0.yHotspot.min((h - 1) as u32) as u16,
            disp_w: w,
            disp_h: h,
            color: bgra,
            mask,
        };
        img.valid().then_some(img)
    }
}

/// Computes the cursor's true physical pixel dimensions on the host monitor,
/// factoring in Windows Accessibility `CursorBaseSize` (default `32`) and
/// per-monitor DPI cursor scaling buckets (`SM_CXCURSOR`).
pub fn compute_host_physical_cursor_size(
    raw_w: u16,
    raw_h: u16,
    sys_metric: u32,
    mon_metric: u32,
    cursor_base_size: u32,
) -> (u16, u16) {
    let sys_m = sys_metric.max(1);
    let mon_m = mon_metric.max(1);
    let base = cursor_base_size.clamp(32, 256);
    if raw_w as u32 == sys_m && raw_h as u32 == sys_m {
        let scale = (base as f64 / 32.0) * (mon_m as f64 / sys_m as f64);
        let disp_w = (raw_w as f64 * scale).round().clamp(1.0, 2048.0) as u16;
        let disp_h = (raw_h as f64 * scale).round().clamp(1.0, 2048.0) as u16;
        (disp_w, disp_h)
    } else {
        (raw_w, raw_h)
    }
}

fn token_user_sid_string(tok: HANDLE) -> Option<String> {
    unsafe {
        let mut need = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, None, 0, &mut need);
        if need == 0 {
            return None;
        }
        let mut buf = vec![0u8; need as usize];
        GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr() as *mut _), need, &mut need).ok()?;
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut ps = PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut ps).ok()?;
        let mut len = 0usize;
        while *ps.0.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(ps.0, len));
        let _ = LocalFree(Some(HLOCAL(ps.0 as *mut _)));
        Some(sid)
    }
}

/// Opens the active console user's `Control Panel\Cursors` registry key.
/// Works both from SYSTEM service `helper` (via `WTSQueryUserToken` -> `HKEY_USERS\<SID>`)
/// and from a regular user process (`HKEY_CURRENT_USER`).
fn open_console_cursors_key() -> Option<Key> {
    unsafe {
        let mut tok = HANDLE::default();
        if WTSQueryUserToken(WTSGetActiveConsoleSessionId(), &mut tok).is_ok() {
            let sid = token_user_sid_string(tok);
            let _ = CloseHandle(tok);
            if let Some(sid) = sid
                && let Ok(key) = Key::open(HKEY_USERS, &format!(r"{sid}\Control Panel\Cursors"))
            {
                return Some(key);
            }
        }
        let mut own = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut own).is_ok() {
            let sid = token_user_sid_string(own);
            let _ = CloseHandle(own);
            if let Some(sid) = sid
                && let Ok(key) = Key::open(HKEY_USERS, &format!(r"{sid}\Control Panel\Cursors"))
            {
                return Some(key);
            }
        }
    }

    Key::open(HKEY_CURRENT_USER, r"Control Panel\Cursors").ok()
}

/// Reads the active console user's `CursorBaseSize` (32..=256, default 32).
pub fn read_console_cursor_base_size() -> u32 {
    open_console_cursors_key()
        .and_then(|key| key.dword("CursorBaseSize").ok())
        .map(|v| v.clamp(32, 256))
        .unwrap_or(32)
}

/// Only annotate the cursor Windows already supplied. The watcher can run as SYSTEM:
/// never resolve or reopen cursor image paths from the interactive user's theme.
fn set_captured_display_size(img: &mut CursorImage, sys_metric: u32, mon_metric: u32, base_size: u32) {
    (img.disp_w, img.disp_h) =
        compute_host_physical_cursor_size(img.width, img.height, sys_metric, mon_metric, base_size);
}

fn cursor_dpi_metrics(pt: POINT) -> (u32, u32) {
    unsafe {
        let sys_dpi = GetDpiForSystem().max(96);
        let sys_metric = GetSystemMetricsForDpi(SM_CXCURSOR, sys_dpi).max(1) as u32;
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut dx = 0u32;
        let mut dy = 0u32;
        let mon_dpi = if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            dx.max(96)
        } else {
            sys_dpi
        };
        let mon_metric = GetSystemMetricsForDpi(SM_CXCURSOR, mon_dpi).max(1) as u32;
        (sys_metric, mon_metric)
    }
}

/// Resizes `img` to `target_w x target_h` pixels (preserving hotspot, alpha, and
/// monochrome/XOR masks) so the Windows viewer can display it at strict host proportion.
pub fn scale_image(img: &CursorImage, target_w: u16, target_h: u16) -> CursorImage {
    let tw = target_w.clamp(1, MAX_SIDE);
    let th = target_h.clamp(1, MAX_SIDE);
    if tw == img.width && th == img.height {
        return img.clone();
    }
    let (sw, sh) = (img.width as usize, img.height as usize);
    let (dw, dh) = (tw as usize, th as usize);
    let hot_x = ((img.hot_x as u32 * tw as u32 + img.width as u32 / 2) / img.width as u32).min((tw - 1) as u32) as u16;
    let hot_y = ((img.hot_y as u32 * th as u32 + img.height as u32 / 2) / img.height as u32).min((th - 1) as u32) as u16;

    let src_stride = CursorImage::stride(img.width);
    let dst_stride = CursorImage::stride(tw);
    let src_mask_bit = |row: usize, x: usize| -> bool {
        let b = img.mask.get(row * src_stride + (x >> 3)).copied().unwrap_or(0);
        (b & (0x80 >> (x & 7))) != 0
    };
    let set_mask_bit = |mask: &mut [u8], row: usize, x: usize| {
        mask[row * dst_stride + (x >> 3)] |= 0x80 >> (x & 7);
    };

    if img.is_color() {
        let has_alpha = img.color.chunks_exact(4).any(|p| p[3] != 0);
        let mut color = vec![0u8; dw * dh * 4];
        let mut mask = vec![0u8; dst_stride * dh];
        if has_alpha {
            let is_premul = img.color.chunks_exact(4).all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
            let px = |x: usize, y: usize| -> [f64; 4] {
                let i = (y * sw + x) * 4;
                let a = img.color[i + 3] as f64;
                if is_premul {
                    [img.color[i] as f64, img.color[i + 1] as f64, img.color[i + 2] as f64, a]
                } else {
                    let s = a / 255.0;
                    [img.color[i] as f64 * s, img.color[i + 1] as f64 * s, img.color[i + 2] as f64 * s, a]
                }
            };
            for y in 0..dh {
                let sy = ((y as f64 + 0.5) * sh as f64 / dh as f64 - 0.5).clamp(0.0, (sh - 1) as f64);
                let y0 = sy.floor() as usize;
                let y1 = (y0 + 1).min(sh - 1);
                let fy = sy - y0 as f64;
                for x in 0..dw {
                    let sx = ((x as f64 + 0.5) * sw as f64 / dw as f64 - 0.5).clamp(0.0, (sw - 1) as f64);
                    let x0 = sx.floor() as usize;
                    let x1 = (x0 + 1).min(sw - 1);
                    let fx = sx - x0 as f64;
                    let c00 = px(x0, y0);
                    let c10 = px(x1, y0);
                    let c01 = px(x0, y1);
                    let c11 = px(x1, y1);
                    let mut out = [0.0f64; 4];
                    for k in 0..4 {
                        let top = c00[k] * (1.0 - fx) + c10[k] * fx;
                        let bot = c01[k] * (1.0 - fx) + c11[k] * fx;
                        out[k] = top * (1.0 - fy) + bot * fy;
                    }
                    let a = out[3].round().clamp(0.0, 255.0) as u8;
                    let (b, g, r) = if a == 0 {
                        (0, 0, 0)
                    } else if is_premul {
                        (
                            out[0].round().clamp(0.0, a as f64) as u8,
                            out[1].round().clamp(0.0, a as f64) as u8,
                            out[2].round().clamp(0.0, a as f64) as u8,
                        )
                    } else {
                        let inv = 255.0 / out[3].max(1.0);
                        (
                            (out[0] * inv).round().clamp(0.0, 255.0) as u8,
                            (out[1] * inv).round().clamp(0.0, 255.0) as u8,
                            (out[2] * inv).round().clamp(0.0, 255.0) as u8,
                        )
                    };
                    let di = (y * dw + x) * 4;
                    color[di] = b;
                    color[di + 1] = g;
                    color[di + 2] = r;
                    color[di + 3] = a;
                    if a == 0 {
                        set_mask_bit(&mut mask, y, x);
                    }
                }
            }
        } else {
            for y in 0..dh {
                let sy = ((y * sh + dh / 2) / dh).min(sh - 1);
                for x in 0..dw {
                    let sx = ((x * sw + dw / 2) / dw).min(sw - 1);
                    let si = (sy * sw + sx) * 4;
                    let di = (y * dw + x) * 4;
                    color[di..di + 4].copy_from_slice(&img.color[si..si + 4]);
                    if src_mask_bit(sy, sx) {
                        set_mask_bit(&mut mask, y, x);
                    }
                }
            }
        }
        CursorImage { width: tw, height: th, hot_x, hot_y, disp_w: tw, disp_h: th, color, mask }
    } else {
        let mut mask = vec![0u8; dst_stride * dh * 2];
        for y in 0..dh {
            let sy = ((y * sh + dh / 2) / dh).min(sh - 1);
            for x in 0..dw {
                let sx = ((x * sw + dw / 2) / dw).min(sw - 1);
                if src_mask_bit(sy, sx) {
                    set_mask_bit(&mut mask, y, x);
                }
                if src_mask_bit(sh + sy, sx) {
                    set_mask_bit(&mut mask, dh + y, x);
                }
            }
        }
        CursorImage { width: tw, height: th, hot_x, hot_y, disp_w: tw, disp_h: th, color: Vec::new(), mask }
    }
}

/// Calls Windows 11's `SetThreadCursorCreationScaling` (Build 22000+) if present,
/// returning the previous value so custom pre-scaled bitmaps aren't double-scaled.
fn set_thread_cursor_creation_scaling(dpi: u32) -> Option<u32> {
    type FnType = unsafe extern "system" fn(u32) -> u32;
    unsafe {
        let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(user32, s!("SetThreadCursorCreationScaling"))?;
        let func: FnType = std::mem::transmute(proc);
        Some(func(dpi))
    }
}

/// Builds a cursor scaled to `target_w x target_h` physical pixels (viewer side).
pub fn build_scaled(img: &CursorImage, target_w: u16, target_h: u16) -> Result<HCURSOR> {
    let scaled = scale_image(img, target_w, target_h);
    let prev = set_thread_cursor_creation_scaling(CURSOR_CREATION_SCALING_NONE);
    let res = build(&scaled);
    if let Some(p) = prev {
        let _ = set_thread_cursor_creation_scaling(p);
    }
    res
}

/// Builds a cursor from an image (viewer side). Destroy it with DestroyCursor.
pub fn build(img: &CursorImage) -> Result<HCURSOR> {
    if !img.valid() {
        bail!("bad cursor image");
    }
    unsafe {
        let mask = CreateBitmap(img.width as i32, img.mask_rows() as i32, 1, 1, Some(img.mask.as_ptr() as *const _));
        let mut color = HBITMAP::default();
        if img.is_color() {
            let mut bits = std::ptr::null_mut();
            color = CreateDIBSection(None, &header(img.width, img.height), DIB_RGB_COLORS, &mut bits, None, 0)?;
            std::ptr::copy_nonoverlapping(img.color.as_ptr(), bits as *mut u8, img.color.len());
        }
        let ii = ICONINFO {
            fIcon: false.into(),
            xHotspot: img.hot_x as u32,
            yHotspot: img.hot_y as u32,
            hbmMask: mask,
            hbmColor: color,
        };
        let r = CreateIconIndirect(&ii);
        let _ = DeleteObject(HGDIOBJ(mask.0));
        if !color.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(color.0));
        }
        Ok(HCURSOR(r?.0))
    }
}

/// Draws a built cursor over white (left) and black (right) and saves it as
/// a PNG four times enlarged, so inverting pixels show up (for tests).
pub fn dump(cursor: HCURSOR, img: &CursorImage, path: &Path) -> Result<()> {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut px = vec![0u8; w * 2 * h * 4];
    unsafe {
        let mut bits = std::ptr::null_mut();
        let dib = CreateDIBSection(None, &header(img.width * 2, img.height), DIB_RGB_COLORS, &mut bits, None, 0)?;
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, dib.into());
        let buf = std::slice::from_raw_parts_mut(bits as *mut u32, w * 2 * h);
        for (i, p) in buf.iter_mut().enumerate() {
            *p = if i % (w * 2) < w { 0xFFFF_FFFF } else { 0xFF00_0000 };
        }
        let r = DrawIconEx(dc, 0, 0, HICON(cursor.0), w as i32, h as i32, 0, None, DI_NORMAL)
            .and_then(|_| DrawIconEx(dc, w as i32, 0, HICON(cursor.0), w as i32, h as i32, 0, None, DI_NORMAL));
        for (i, p) in buf.iter().enumerate() {
            let [b, g, r, _] = p.to_le_bytes();
            px[i * 4..i * 4 + 4].copy_from_slice(&[r, g, b, 255]);
        }
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(dib.into());
        r?;
    }
    const Z: usize = 4;
    let (zw, zh) = (w * 2 * Z, h * Z);
    let mut big = Vec::with_capacity(zw * zh * 4);
    for y in 0..zh {
        for x in 0..zw {
            let i = ((y / Z) * w * 2 + x / Z) * 4;
            big.extend_from_slice(&px[i..i + 4]);
        }
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, zw as u32, zh as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&big)?;
    Ok(())
}

const HOST_CURSOR_CACHE: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorDecision {
    /// Report the cursor handle from `GetCursorInfo`.
    Handle(isize),
    /// Fall back to the system default arrow (`IDC_ARROW`).
    FallbackArrow,
    /// Host application intentionally hid the cursor (`Msg::CursorHidden`).
    Hidden,
}

/// Decides what cursor shape the host should report to viewers.
///
/// Windows clears `CURSOR_SHOWING` (and may leave `hCursor` null) when the host
/// has no physical mouse (`SM_MOUSEPRESENT == 0`) or suppresses the pointer
/// after touch/pen input (`CURSOR_SUPPRESSED`), even while remote `SendInput`
/// moves the pointer. Treating that as `CursorHidden` makes the cursor vanish
/// on every viewer because WGC captures without the cursor.
fn decide_host_cursor(
    flags: u32,
    hcursor_raw: isize,
    mouse_present: bool,
    ever_showed: bool,
    on_display: bool,
    clipped_on_display: bool,
) -> CursorDecision {
    // GetCursorInfo describes the whole desktop, including apps on other monitors.
    if !on_display {
        return CursorDecision::FallbackArrow;
    }
    let has_handle = hcursor_raw != 0;
    let flag_showing = flags & CURSOR_SHOWING.0 != 0;
    let flag_suppressed = flags & CURSOR_SUPPRESSED.0 != 0;
    if flag_showing && has_handle {
        return CursorDecision::Handle(hcursor_raw);
    }
    // An active sub-screen cursor clip on the streamed display with no visible
    // cursor (ShowCursor(FALSE) or SetCursor(NULL)) is an explicit pointer lock /
    // game hide, even on initial connect (!ever_showed), touch-suppressed hosts,
    // or headless hosts.
    if clipped_on_display {
        return CursorDecision::Hidden;
    }
    if !mouse_present || flag_suppressed || (!flag_showing && !ever_showed) {
        return if has_handle { CursorDecision::Handle(hcursor_raw) } else { CursorDecision::FallbackArrow };
    }
    CursorDecision::Hidden
}

fn rect_non_empty(r: RECT) -> bool {
    r.right > r.left && r.bottom > r.top
}

fn is_clipped_on_display(
    disp: RECT,
    clip: Option<RECT>,
    virtual_screen: RECT,
    fg_rect: Option<RECT>,
) -> bool {
    if !rect_non_empty(disp) || !rect_non_empty(virtual_screen) {
        return false;
    }
    let Some(clip) = clip else {
        return false;
    };
    if !rect_non_empty(clip) {
        return false;
    }
    let strictly_smaller = clip.left > virtual_screen.left
        || clip.top > virtual_screen.top
        || clip.right < virtual_screen.right
        || clip.bottom < virtual_screen.bottom;
    if !strictly_smaller {
        return false;
    }
    let Some(fg) = fg_rect else {
        return false;
    };
    let left = clip.left.max(fg.left).max(disp.left);
    let top = clip.top.max(fg.top).max(disp.top);
    let right = clip.right.min(fg.right).min(disp.right);
    let bottom = clip.bottom.min(fg.bottom).min(disp.bottom);
    left < right && top < bottom
}

fn query_clipped_on_display(disp: RECT) -> bool {
    if !rect_non_empty(disp) {
        return false;
    }
    unsafe {
        let mut clip = RECT::default();
        let clip_opt = GetClipCursor(&mut clip).is_ok().then_some(clip);
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let vs = RECT { left: vx, top: vy, right: vx + vw, bottom: vy + vh };
        let fg = GetForegroundWindow();
        let fg_rect = if !fg.is_invalid() && !IsIconic(fg).as_bool() {
            let mut r = RECT::default();
            GetWindowRect(fg, &mut r).is_ok().then_some(r)
        } else {
            None
        };
        is_clipped_on_display(disp, clip_opt, vs, fg_rect)
    }
}

// CursorPos describes the host person's pointer, not an echo of remote input.
#[derive(Default)]
struct HostPointer {
    sent: Option<(u16, u16)>,
    restore: bool,
}

impl HostPointer {
    fn observe(&mut self, inside: bool, hidden_here: bool, injected: bool, moved: bool,
               position: impl FnOnce() -> (u16, u16)) -> Option<Msg> {
        if injected || !inside {
            self.restore = !injected && hidden_here && (self.restore || self.sent.is_some());
            return self.sent.take().map(|_| Msg::CursorPos { visible: false, x: 0, y: 0 });
        }
        let restore = std::mem::take(&mut self.restore);
        if !moved && !restore { return None; }
        let (x, y) = position();
        (self.sent.replace((x, y)) != Some((x, y))).then_some(Msg::CursorPos { visible: true, x, y })
    }
}

/// Two positive samples to enter; one negative/unknown sample to release.
#[derive(Default)]
struct RelativeMouseHint(u8);

impl RelativeMouseHint {
    fn for_viewer(caps: u8) -> Option<Self> {
        (caps & crate::proto::CAN_RELATIVE_MOUSE != 0).then(Self::default)
    }

    fn observe(&mut self, wanted: bool) -> Option<Msg> {
        let was_active = self.0 == 2;
        self.0 = if wanted { (self.0 + 1).min(2) } else { 0 };
        let active = self.0 == 2;
        (was_active != active).then_some(Msg::RelativeMouse { active })
    }
}

/// Host side, on its own thread until `sh.stop`: watches the cursor and
/// sends its shape when it changes, at the size the host shows it.
/// Also emits semantic `Msg::CursorMeta` (`0` other/custom, `1` interactive/resize, `2` text, `3` standard arrow)
/// for mobile trackpad Hover Assist without falsely popping up the soft keyboard.
pub fn watch(out: UnboundedSender<(u64, Msg)>, sh: Arc<PipeShared>, caps: u8) {
    let arrow_cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.ok();
    let ibeam_cursor = unsafe { LoadCursorW(None, IDC_IBEAM) }.ok();
    let ibeam_img = ibeam_cursor.and_then(read);
    let interactive_cursors: Vec<HCURSOR> = [
        IDC_HAND,
        IDC_SIZEWE,
        IDC_SIZENS,
        IDC_SIZENWSE,
        IDC_SIZENESW,
        IDC_SIZEALL,
        IDC_CROSS,
    ]
    .into_iter()
    .filter_map(|id| unsafe { LoadCursorW(None, id) }.ok())
    .collect();
    const DESKTOP_FOLLOW_TTL: Duration = Duration::from_millis(250);
    const BASE_SIZE_TTL: Duration = Duration::from_secs(5);
    const MOUSE_PRESENT_TTL: Duration = Duration::from_secs(5);
    const DPI_CACHE_TTL: Duration = Duration::from_secs(1);

    let mut ids: HashMap<u64, (u32, u64)> = HashMap::new();
    let mut next_id = 0u32;
    let mut tick = 0u64;
    // None = nothing sent yet; Some(None) = Hidden; Some(Some(id)) = shape id.
    let mut last_sent: Option<Option<u32>> = None;
    let mut last_meta: Option<u8> = None;

    let mut desktop_name: Option<String> = None;
    let mut ever_showed = false;
    let mut dpi_cache: Option<(bool, RECT, (i32, i32), u32, u32, Instant)> = None;
    // Requested handle + size inputs, and whether its own pixels still need a retry.
    let mut last_sample: Option<((HCURSOR, u32, u32, u32), bool)> = None;
    let mut base_size = read_console_cursor_base_size();
    let mut base_size_at = Instant::now();
    let mut mouse_present_cache: Option<(bool, Instant)> = None;
    let mut last_screen_pos: Option<(i32, i32)> = None;
    let mut host_pointer = HostPointer::default();

    let mut relative_hint = RelativeMouseHint::for_viewer(caps);
    let mut shapes_sent = 0u64;
    let mut repeats = 0u32;
    let mut follow_failed = 0u64;
    let mut previous = sh.output.generation();
    while !sh.stop.load(Ordering::Relaxed) {
        // Nothing to show while the viewer is in the background: look less often.
        std::thread::sleep(if sh.viewer_away.load(Ordering::Relaxed) { Duration::from_millis(250) } else { POLL });
        let generation = sh.output.generation();
        if !sh.output.permits(generation) { continue; }
        let send = |m| out.send((generation, m)).is_ok();
        if previous != generation {
            previous = generation;
            ids.clear();
            last_sent = None;
            last_meta = None;
            last_sample = None;
            dpi_cache = None;
            last_screen_pos = None;
            host_pointer = HostPointer::default();
            if let Some(m) = relative_hint.as_mut().and_then(|h| h.observe(false)) && !send(m) { break; }
        }
        // In service mode the cursor of the UAC prompt or lock screen is only
        // visible from a thread on that desktop.
        let mut desktop = crate::desktop::follow_cached(DESKTOP_FOLLOW_TTL);
        let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        let mut info = unsafe { GetCursorInfo(&mut ci) };
        if info.is_err() {
            desktop = crate::desktop::follow();
            info = unsafe { GetCursorInfo(&mut ci) };
        }
        match &desktop {
            Ok(name) if desktop_name != *name => {
                desktop_name.clone_from(name);
                ever_showed = false;
                dpi_cache = None;
                last_sample = None;
            }
            Ok(_) => {}
            Err(e) => {
                desktop_name = None;
                ever_showed = false;
                dpi_cache = None;
                last_sample = None;
                follow_failed += 1;
                if follow_failed.is_power_of_two() {
                    log!("cursor: cannot follow the input desktop ({follow_failed} times): {e:#}");
                }
            }
        }
        if desktop.is_err() || info.is_err() {
            last_sample = None;
            if let Some(m) = relative_hint.as_mut().and_then(|h| h.observe(false)) && !send(m) { break; }
            continue;
        }
        let now = Instant::now();
        let pt_now = (ci.ptScreenPos.x, ci.ptScreenPos.y);
        let pt_changed = last_screen_pos.is_some_and(|p| p != pt_now);
        last_screen_pos = Some(pt_now);
        let disp = *sh.display.lock().unwrap();
        let has_disp = disp.right > disp.left && disp.bottom > disp.top;
        let on_display = has_disp
            && pt_now.0 >= disp.left
            && pt_now.0 < disp.right
            && pt_now.1 >= disp.top
            && pt_now.1 < disp.bottom;

        let showing = ci.flags.0 & CURSOR_SHOWING.0 != 0 && !ci.hCursor.is_invalid();
        if showing {
            ever_showed = true;
        }
        let clipped_on_display = !showing && on_display && query_clipped_on_display(disp);
        let mouse_present = if showing || !on_display || clipped_on_display {
            true
        } else {
            match mouse_present_cache {
                Some((val, at)) if now.duration_since(at) < MOUSE_PRESENT_TTL => val,
                _ => {
                    let val = unsafe { GetSystemMetrics(SM_MOUSEPRESENT) } != 0;
                    mouse_present_cache = Some((val, now));
                    val
                }
            }
        };
        let decision = decide_host_cursor(
            ci.flags.0,
            ci.hCursor.0 as isize,
            mouse_present,
            ever_showed,
            on_display,
            clipped_on_display,
        );
        let resolved_cursor = match decision {
            CursorDecision::Handle(_) => Some(ci.hCursor),
            CursorDecision::FallbackArrow => arrow_cursor,
            CursorDecision::Hidden => None,
        };

        let wanted_relative = !sh.viewer_away.load(Ordering::Relaxed)
            && decision == CursorDecision::Hidden
            && clipped_on_display;
        if let Some(m) = relative_hint.as_mut().and_then(|h| h.observe(wanted_relative))
            && !send(m)
        {
            break;
        }

        let inside = showing && decision != CursorDecision::Hidden && !wanted_relative && on_display;
        let recently_injected = sh.ms_since_pointer_inject() < 150;
        let hidden_here = on_display && decision == CursorDecision::Hidden;
        if let Some(pos) = host_pointer.observe(inside, hidden_here, recently_injected, pt_changed, || {
            crate::inject::desktop_to_stream(&disp, pt_now.0, pt_now.1)
        }) && !send(pos) {
            break;
        }

        let mut dpi_changed = false;
        let mut dpi_refreshed = false;
        let (sys_metric, mon_metric) = match resolved_cursor {
            None => (0, 0),
            Some(_) => {
                let dpi_pt = cursor_dpi_point(ci.ptScreenPos, disp, has_disp, on_display);
                let dpi_pt_xy = (dpi_pt.x, dpi_pt.y);
                match dpi_cache {
                    Some((cached_has_disp, cached_disp, cached_pt, sm, mm, at))
                        if cached_has_disp == has_disp
                            && now.duration_since(at) < DPI_CACHE_TTL
                            && if has_disp { cached_disp == disp } else { cached_pt == dpi_pt_xy } =>
                    {
                        (sm, mm)
                    }
                    prev => {
                        let (sm, mm) = cursor_dpi_metrics(dpi_pt);
                        dpi_changed = prev.is_some_and(|(_, _, _, psm, pmm, _)| psm != sm || pmm != mm);
                        dpi_refreshed = true;
                        dpi_cache = Some((has_disp, disp, dpi_pt_xy, sm, mm, now));
                        (sm, mm)
                    }
                }
            }
        };
        if dpi_changed || now.duration_since(base_size_at) >= BASE_SIZE_TTL {
            base_size = read_console_cursor_base_size();
            base_size_at = now;
        }
        let (image, meta_kind) = match resolved_cursor {
            None if decision == CursorDecision::Hidden => {
                last_sample = None;
                (None, 0u8)
            }
            None => continue,
            Some(h) => {
                let key = (h, sys_metric, mon_metric, base_size);
                if let Some((prev, pending)) = last_sample && prev == key && !(pending && dpi_refreshed) {
                    continue;
                }
                let direct = read(h);
                last_sample = Some((key, direct.is_none()));
                let (cursor_h, mut img) = if let Some(img) = direct {
                    (h, img)
                } else {
                    let Some(a) = arrow_cursor.filter(|&a| a != h) else { continue };
                    let Some(img) = read(a) else { continue };
                    (a, img)
                };
                let is_ibeam = ibeam_cursor.is_some_and(|ib| ib == cursor_h)
                    || ibeam_img.as_ref().is_some_and(|ref_img| *ref_img == img);
                let is_interactive = interactive_cursors.iter().any(|&ic| ic == cursor_h);
                let is_arrow = arrow_cursor.is_some_and(|a| a == cursor_h);
                set_captured_display_size(&mut img, sys_metric, mon_metric, base_size);
                let meta_kind = if is_ibeam {
                    2u8
                } else if is_interactive {
                    1u8
                } else if is_arrow {
                    3u8
                } else {
                    0u8
                };
                (Some(img), meta_kind)
            }
        };
        let (wire_state, msg) = if let Some(image) = image {
            let mut hasher = DefaultHasher::new();
            image.hash(&mut hasher);
            let hash = hasher.finish();
            tick += 1;
            if let Some((id, last_tick)) = ids.get_mut(&hash) {
                *last_tick = tick;
                (Some(*id), Msg::CursorUse { id: *id })
            } else {
                if ids.len() >= HOST_CURSOR_CACHE
                    && let Some(evict) = ids.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| *k)
                {
                    ids.remove(&evict);
                }
                next_id = next_id.wrapping_add(1).max(1);
                let id = next_id;
                ids.insert(hash, (id, tick));
                (Some(id), Msg::CursorShape { id, image })
            }
        } else {
            (None, Msg::CursorHidden)
        };
        if last_sent != Some(wire_state) {
            last_sent = Some(wire_state);
            match &msg {
                Msg::CursorShape { .. } => shapes_sent += 1,
                Msg::CursorUse { .. } => repeats += 1,
                _ => {}
            }
            if !send(msg) { break; }
        }
        if last_meta != Some(meta_kind) {
            last_meta = Some(meta_kind);
            if !send(Msg::CursorMeta { kind: meta_kind }) { break; }
        }
    }
    log!("cursor watch stopped: {shapes_sent} shapes sent, {repeats} repeats sent as ids");
}

#[cfg(windows)]
fn cursor_dpi_point(pt: POINT, disp: windows::Win32::Foundation::RECT, has_disp: bool, on_display: bool) -> POINT {
    if !on_display && has_disp {
        POINT {
            x: disp.left + (disp.right - disp.left) / 2,
            y: disp.top + (disp.bottom - disp.top) / 2,
        }
    } else {
        pt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mono(w: u16, h: u16) -> CursorImage {
        let stride = CursorImage::stride(w);
        let mut mask = vec![0u8; stride * h as usize * 2];
        // AND: left column transparent; XOR: top row inverted.
        for y in 0..h as usize {
            mask[y * stride] |= 0x80;
        }
        for x in 0..w as usize {
            mask[h as usize * stride + x / 8] |= 0x80 >> (x % 8);
        }
        CursorImage { width: w, height: h, hot_x: 1, hot_y: 2, disp_w: w, disp_h: h, color: vec![], mask }
    }


    #[test]
    fn system_cursors_read_build_and_draw() {
        use windows::Win32::UI::WindowsAndMessaging::{DestroyCursor, IDC_ARROW, IDC_HAND, IDC_IBEAM, LoadCursorW};
        let dir = std::env::temp_dir().join(format!("rc-cursor-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, id) in [("arrow", IDC_ARROW), ("ibeam", IDC_IBEAM), ("hand", IDC_HAND)] {
            let h = unsafe { LoadCursorW(None, id) }.unwrap();
            let img = read(h).unwrap_or_else(|| panic!("{name}: not readable"));
            assert!(img.valid(), "{name}");
            let built = build(&img).unwrap();
            let path = dir.join(format!("{name}.png"));
            dump(built, &img, &path).unwrap();
            assert!(std::fs::metadata(&path).unwrap().len() > 0);
            unsafe { DestroyCursor(built) }.unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn captured_cursor_preserves_original_pixels_and_hotspot_at_high_dpi() {
        let original = mono(32, 32);
        let mut captured = original.clone();
        set_captured_display_size(&mut captured, 32, 48, 32);
        assert_eq!((captured.disp_w, captured.disp_h), (48, 48));
        let visible = scale_image(&captured, captured.disp_w, captured.disp_h);
        assert_eq!((visible.hot_x, visible.hot_y), (2, 3));
        // Everything except display metadata must match the handle we sampled.
        captured.disp_w = original.disp_w;
        captured.disp_h = original.disp_h;
        assert_eq!(captured, original);
    }

    #[test]
    fn strides_are_word_aligned() {
        assert_eq!(CursorImage::stride(1), 2);
        assert_eq!(CursorImage::stride(16), 2);
        assert_eq!(CursorImage::stride(17), 4);
        assert_eq!(CursorImage::stride(32), 4);
        assert!(mono(32, 32).valid());
        assert!(mono(17, 5).valid());
    }

    #[test]
    fn invalid_images_are_refused() {
        let mut m = mono(32, 32);
        m.mask.pop();
        assert!(!m.valid());
        let mut m = mono(32, 32);
        m.hot_x = 32;
        assert!(!m.valid());
        let mut m = mono(32, 32);
        m.color = vec![0; 10];
        assert!(!m.valid());
        let mut big = mono(MAX_SIDE, 1);
        big.width = MAX_SIDE + 1;
        assert!(!big.valid());
    }

    #[test]
    fn host_physical_cursor_size_accounts_for_base_size_and_dpi() {
        // The first two cases match what Windows draws, measured with DXGI Desktop
        // Duplication (GetFramePointerShape) on 2026-11-29: the arrow box is 48x48 on
        // the 96 DPI PC and 72x72 on PETERBOOK at 168 DPI, both with CursorBaseSize=48.
        // Local PC: 96 DPI (sys=32, mon=32), CursorBaseSize=48 -> 32 * 1.5 = 48
        assert_eq!(compute_host_physical_cursor_size(32, 32, 32, 32, 48), (48, 48));
        // PETERBOOK: 168 DPI 175% (sys=48, mon=48), CursorBaseSize=48 -> 48 * 1.5 = 72
        assert_eq!(compute_host_physical_cursor_size(48, 48, 48, 48, 48), (72, 72));
        // PETERBOOK default CursorBaseSize=32 -> 48
        assert_eq!(compute_host_physical_cursor_size(48, 48, 48, 48, 32), (48, 48));
        // Secondary 200% monitor (mon=64) when primary is 100% (sys=32), CursorBaseSize=32 -> 64
        assert_eq!(compute_host_physical_cursor_size(32, 32, 32, 64, 32), (64, 64));
        // Custom pre-scaled cursor (raw 64x64 != sys 32) keeps its literal pixels
        assert_eq!(compute_host_physical_cursor_size(64, 64, 32, 32, 48), (64, 64));
    }

    #[cfg(windows)]
    #[test]
    fn off_display_cursor_uses_streamed_display_dpi_point() {
        let disp = windows::Win32::Foundation::RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let other_pt = POINT { x: 2500, y: 300 };
        let inside_pt = POINT { x: 500, y: 400 };

        let off = cursor_dpi_point(other_pt, disp, true, false);
        assert_eq!((off.x, off.y), (960, 540));

        let on = cursor_dpi_point(inside_pt, disp, true, true);
        assert_eq!((on.x, on.y), (500, 400));

        let no_rect = cursor_dpi_point(other_pt, disp, false, false);
        assert_eq!((no_rect.x, no_rect.y), (2500, 300));
    }

    #[test]
    fn scale_image_preserves_validity_hotspot_and_alpha() {
        let mut color = vec![0u8; 32 * 32 * 4];
        for y in 0..32 {
            for x in 0..32 {
                let i = (y * 32 + x) * 4;
                if x < 16 && y < 16 {
                    color[i..i + 4].copy_from_slice(&[200, 150, 255, 255]);
                }
            }
        }
        let img = CursorImage {
            width: 32,
            height: 32,
            hot_x: 8,
            hot_y: 8,
            disp_w: 48,
            disp_h: 48,
            color,
            mask: vec![0; CursorImage::stride(32) * 32],
        };
        let scaled = scale_image(&img, 72, 72);
        assert!(scaled.valid());
        assert_eq!((scaled.width, scaled.height), (72, 72));
        assert_eq!((scaled.hot_x, scaled.hot_y), (18, 18));
        assert_eq!(scaled.color[3], 255);
        assert_eq!(scaled.color[(71 * 72 + 71) * 4 + 3], 0);

        let m = mono(32, 32);
        let sm = scale_image(&m, 48, 48);
        assert!(sm.valid());
        assert_eq!((sm.width, sm.height), (48, 48));
        assert_eq!((sm.hot_x, sm.hot_y), (2, 3));
    }

    #[test]
    fn game_mouse_host_pointer_restores_only_a_previously_shown_position() {
        let mut p = HostPointer::default();
        let pos = || (42, 81);
        let visible = |msg: Option<Msg>| matches!(msg, Some(Msg::CursorPos { visible: true, x: 42, y: 81 }));
        let hidden = |msg: Option<Msg>| matches!(msg, Some(Msg::CursorPos { visible: false, .. }));
        assert!(p.observe(true, false, false, false, pos).is_none()); // no host-side movement yet
        assert!(visible(p.observe(true, false, false, true, pos)));
        assert!(hidden(p.observe(false, true, false, false, pos)));
        assert!(p.observe(false, true, false, false, pos).is_none());
        assert!(visible(p.observe(true, false, false, false, pos))); // visible again without moving
        assert!(p.observe(true, false, false, false, pos).is_none());
        assert!(hidden(p.observe(false, true, false, false, pos)));
        assert!(p.observe(false, true, true, false, pos).is_none()); // remote moved during lock
        assert!(p.observe(true, false, false, false, pos).is_none()); // no duplicate pointer
    }

    #[test]
    fn host_cursor_decision_handles_headless_suppressed_and_app_hidden() {
        let showing = CURSOR_SHOWING.0;
        let suppressed = CURSOR_SUPPRESSED.0;
        // Normal visible cursor on host with mouse.
        assert_eq!(decide_host_cursor(showing, 0x10003, true, true, true, false), CursorDecision::Handle(0x10003));
        assert_eq!(decide_host_cursor(showing, 0x10003, true, true, true, true), CursorDecision::Handle(0x10003));
        // Headless mini PC without physical mouse (unclipped): never emit CursorHidden.
        assert_eq!(decide_host_cursor(0, 0, false, false, true, false), CursorDecision::FallbackArrow);
        assert_eq!(decide_host_cursor(0, 0x10003, false, false, true, false), CursorDecision::Handle(0x10003));
        assert_eq!(decide_host_cursor(0, 0, false, true, true, false), CursorDecision::FallbackArrow);
        // Touch/pen cursor suppression (CURSOR_SUPPRESSED, unclipped): never emit CursorHidden.
        assert_eq!(decide_host_cursor(suppressed, 0x10003, true, true, true, false), CursorDecision::Handle(0x10003));
        assert_eq!(decide_host_cursor(suppressed, 0, true, true, true, false), CursorDecision::FallbackArrow);
        // Host with phantom mouse driver whose pointer never showed yet (unclipped): stay visible on connect.
        assert_eq!(decide_host_cursor(0, 0, true, false, true, false), CursorDecision::FallbackArrow);
        assert_eq!(decide_host_cursor(0, 0x10003, true, false, true, false), CursorDecision::Handle(0x10003));
        // Active pointer lock / sub-screen clip overrides !ever_showed, CURSOR_SUPPRESSED, and !mouse_present.
        assert_eq!(decide_host_cursor(0, 0x10003, true, false, true, true), CursorDecision::Hidden);
        assert_eq!(decide_host_cursor(suppressed, 0x10003, true, true, true, true), CursorDecision::Hidden);
        assert_eq!(decide_host_cursor(0, 0x10003, false, false, true, true), CursorDecision::Hidden);
        assert_eq!(decide_host_cursor(showing, 0, false, false, true, true), CursorDecision::Hidden);
        // Normal host with physical mouse where an app explicitly hides cursor (ShowCursor(FALSE) or SetCursor(NULL)).
        assert_eq!(decide_host_cursor(0, 0x10003, true, true, true, false), CursorDecision::Hidden);
        assert_eq!(decide_host_cursor(0, 0, true, true, true, false), CursorDecision::Hidden);
        assert_eq!(decide_host_cursor(showing, 0, true, true, true, false), CursorDecision::Hidden);
        assert_eq!(decide_host_cursor(showing, 0, true, false, true, false), CursorDecision::Hidden);
        // ShowCursor(FALSE) and SetCursor(NULL) on another display must not hide our cursor.
        assert_eq!(decide_host_cursor(0, 0x10003, true, true, false, false), CursorDecision::FallbackArrow);
        assert_eq!(decide_host_cursor(showing, 0, true, true, false, false), CursorDecision::FallbackArrow);
    }

    #[test]
    fn relative_mouse_hint_skips_legacy_and_releases_on_unknown() {
        use crate::proto::{CAN_DETACHED_DISPLAY, CAN_HEVC, CAN_HEVC444, CAN_NO_WINDOWS, CAN_PRIVATE_POPOUT, CAN_RELATIVE_MOUSE};
        let legacy = CAN_HEVC | CAN_HEVC444 | CAN_NO_WINDOWS | CAN_DETACHED_DISPLAY;
        assert!(RelativeMouseHint::for_viewer(legacy).is_none());
        assert!(RelativeMouseHint::for_viewer(legacy | CAN_PRIVATE_POPOUT).is_none());
        assert!(RelativeMouseHint::for_viewer(CAN_HEVC | CAN_RELATIVE_MOUSE).is_some());
        let mut hint = RelativeMouseHint::for_viewer(legacy | CAN_PRIVATE_POPOUT | CAN_RELATIVE_MOUSE).unwrap();
        let updates: Vec<_> = [true, true, true, false, false].into_iter().filter_map(|sample| hint.observe(sample)).collect();
        assert_eq!(updates, [Msg::RelativeMouse { active: true }, Msg::RelativeMouse { active: false }]);
    }

    #[test]
    fn relative_mouse_clip_requires_shared_area_on_the_streamed_display() {
        let disp = RECT { left: 0, top: 0, right: 100, bottom: 100 };
        let clip = RECT { left: 10, top: 10, right: 40, bottom: 40 };
        let separate = RECT { left: 50, top: 10, right: 90, bottom: 40 };
        assert!(!is_clipped_on_display(disp, Some(clip), disp, Some(separate)));
        let touching = RECT { left: 40, ..separate };
        assert!(!is_clipped_on_display(disp, Some(clip), disp, Some(touching)));
        let overlapping = RECT { left: 39, ..separate };
        assert!(is_clipped_on_display(disp, Some(clip), disp, Some(overlapping)));
    }

    #[test]
    fn relative_mouse_clip_requires_a_foreground_window_on_the_streamed_display() {
        let disp = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let vs_single = disp;
        let vs_dual = RECT { left: 0, top: 0, right: 3840, bottom: 1080 };
        let fg_on_disp = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let clip_window = RECT { left: 100, top: 100, right: 1820, bottom: 980 };
        let clip_1x1 = RECT { left: 960, top: 540, right: 961, bottom: 541 };
        let other_mon = RECT { left: 1920, top: 0, right: 3840, bottom: 1080 };

        assert!(is_clipped_on_display(disp, Some(clip_window), vs_single, Some(fg_on_disp)));
        // Clip rect equals entire virtual screen (unclipped) => false
        assert!(!is_clipped_on_display(disp, Some(vs_single), vs_single, Some(fg_on_disp)));
        assert!(!is_clipped_on_display(disp, Some(vs_dual), vs_dual, Some(fg_on_disp)));
        // Clip rect or foreground window on a different monitor (no intersection with disp) => false
        assert!(!is_clipped_on_display(disp, Some(other_mon), vs_dual, Some(fg_on_disp)));
        assert!(!is_clipped_on_display(disp, Some(clip_window), vs_dual, Some(other_mon)));
        // 1x1 pointer-lock clip rect inside disp => true
        assert!(is_clipped_on_display(disp, Some(clip_1x1), vs_single, Some(fg_on_disp)));
        // Missing clip or foreground window => false
        assert!(!is_clipped_on_display(disp, None, vs_single, Some(fg_on_disp)));
        assert!(!is_clipped_on_display(disp, Some(clip_window), vs_single, None));
    }
}
