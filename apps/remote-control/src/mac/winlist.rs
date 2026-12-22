//! macOS: the host's windows for the viewer's window list (phones show it as
//! a task switcher), from the window server (`CGWindowListCopyWindowInfo`).
//! A window's "hwnd" is its CoreGraphics window number. Titles need the
//! screen recording permission, which capturing needs anyway. Raising and
//! moving windows go through the Accessibility API.

#![allow(dead_code, non_upper_case_globals)]

use std::ffi::c_void;

use objc2::{AnyThread, rc::autoreleasepool};
use objc2_app_kit::{NSApplicationActivationOptions, NSBitmapImageFileType, NSBitmapImageRep, NSRunningApplication};
use objc2_foundation::NSDictionary;

use crate::{
    macmedia::{
        CFArrayGetCount, CFArrayGetValueAtIndex, CFDictionaryGetValue, CFDictionaryRef, CFNumberGetValue, CFRelease,
        CFStringRef, CFTypeRef, Cf, cf_str, kCFNumberFloat64Type, kCFNumberSInt64Type, string_of,
    },
    macsys::{self, CGPoint, CGRect, CGSize, Rect},
    proto::{MonitorDesc, WindowDesc},
};

const kCGWindowListOptionOnScreenOnly: u32 = 1 << 0;
const kCGWindowListExcludeDesktopElements: u32 = 1 << 4;
const kCGWindowListOptionIncludingWindow: u32 = 1 << 3;
const kCGNullWindowID: u32 = 0;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGWindowNumber: CFStringRef;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowOwnerName: CFStringRef;
    static kCGWindowName: CFStringRef;
    static kCGWindowLayer: CFStringRef;
    static kCGWindowBounds: CFStringRef;
    static kCGWindowAlpha: CFStringRef;
    static kCGWindowIsOnscreen: CFStringRef;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFTypeRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> bool;
}

type AXUIElementRef = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(e: AXUIElementRef, attr: CFStringRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(e: AXUIElementRef, attr: CFStringRef, value: CFTypeRef) -> i32;
    fn AXUIElementPerformAction(e: AXUIElementRef, action: CFStringRef) -> i32;
    fn AXValueCreate(ty: u32, value: *const c_void) -> CFTypeRef;
    fn AXValueGetValue(v: CFTypeRef, ty: u32, out: *mut c_void) -> bool;
    fn AXUIElementSetMessagingTimeout(e: AXUIElementRef, seconds: f32) -> i32;
}

/// How long an app may take to answer an Accessibility request: a hung app
/// must not stall the window list (the default is several seconds).
const AX_TIMEOUT_S: f32 = 0.3;

const kAXValueCGPointType: u32 = 1;
const kAXValueCGSizeType: u32 = 2;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    fn CFBooleanGetValue(b: CFTypeRef) -> bool;
}

/// A true/false attribute of an Accessibility element.
fn ax_bool(e: AXUIElementRef, attr: &str) -> Option<bool> {
    let attr = cf_str(attr);
    let mut v: CFTypeRef = std::ptr::null();
    unsafe {
        if AXUIElementCopyAttributeValue(e, attr.ptr(), &mut v) != 0 || v.is_null() {
            return None;
        }
        let on = CFBooleanGetValue(v);
        CFRelease(v);
        Some(on)
    }
}

fn ax_set_bool(e: AXUIElementRef, attr: &str, on: bool) -> bool {
    let attr = cf_str(attr);
    unsafe { AXUIElementSetAttributeValue(e, attr.ptr(), if on { kCFBooleanTrue } else { kCFBooleanFalse }) == 0 }
}

fn ax_set_point(e: AXUIElementRef, p: CGPoint) -> bool {
    unsafe {
        let v = AXValueCreate(kAXValueCGPointType, &p as *const CGPoint as *const c_void);
        if v.is_null() {
            return false;
        }
        let v = Cf(v);
        let attr = cf_str("AXPosition");
        AXUIElementSetAttributeValue(e, attr.ptr(), v.ptr()) == 0
    }
}

fn ax_set_size(e: AXUIElementRef, s: CGSize) -> bool {
    unsafe {
        let v = AXValueCreate(kAXValueCGSizeType, &s as *const CGSize as *const c_void);
        if v.is_null() {
            return false;
        }
        let v = Cf(v);
        let attr = cf_str("AXSize");
        AXUIElementSetAttributeValue(e, attr.ptr(), v.ptr()) == 0
    }
}

struct Info {
    id: u32,
    pid: i32,
    owner: String,
    title: String,
    layer: i64,
    alpha: f64,
    frame: CGRect,
    onscreen: bool,
}

fn number(d: CFDictionaryRef, key: CFStringRef) -> Option<i64> {
    let v = unsafe { CFDictionaryGetValue(d, key) };
    if v.is_null() {
        return None;
    }
    let mut n = 0i64;
    unsafe { CFNumberGetValue(v, kCFNumberSInt64Type, &mut n as *mut i64 as *mut c_void) }.then_some(n)
}

fn float(d: CFDictionaryRef, key: CFStringRef) -> Option<f64> {
    let v = unsafe { CFDictionaryGetValue(d, key) };
    if v.is_null() {
        return None;
    }
    let mut n = 0f64;
    unsafe { CFNumberGetValue(v, kCFNumberFloat64Type, &mut n as *mut f64 as *mut c_void) }.then_some(n)
}

/// On-screen windows, front to back.
fn windows(only: Option<u32>) -> Vec<Info> {
    window_list(match only {
        Some(id) => (kCGWindowListOptionIncludingWindow, id),
        None => (kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID),
    })
}

/// Every window the window server knows, on screen or not (minimized, other Spaces).
fn all_windows() -> Vec<Info> {
    window_list((kCGWindowListExcludeDesktopElements, kCGNullWindowID))
}

fn window_list((option, relative_to): (u32, u32)) -> Vec<Info> {
    let mut out = Vec::new();
    unsafe {
        let arr = CGWindowListCopyWindowInfo(option, relative_to);
        if arr.is_null() {
            return out;
        }
        for i in 0..CFArrayGetCount(arr) {
            let d = CFArrayGetValueAtIndex(arr, i);
            let mut frame = CGRect::default();
            let b = CFDictionaryGetValue(d, kCGWindowBounds);
            if b.is_null() || !CGRectMakeWithDictionaryRepresentation(b, &mut frame) {
                continue;
            }
            out.push(Info {
                id: number(d, kCGWindowNumber).unwrap_or(0) as u32,
                pid: number(d, kCGWindowOwnerPID).unwrap_or(0) as i32,
                owner: string_of(CFDictionaryGetValue(d, kCGWindowOwnerName)).unwrap_or_default(),
                title: string_of(CFDictionaryGetValue(d, kCGWindowName)).unwrap_or_default(),
                layer: number(d, kCGWindowLayer).unwrap_or(0),
                alpha: float(d, kCGWindowAlpha).unwrap_or(1.0),
                frame,
                onscreen: CFDictionaryGetValue(d, kCGWindowIsOnscreen) == kCFBooleanTrue,
            });
        }
        CFRelease(arr);
    }
    out
}

/// Ordinary app windows: layer 0, visible, not tiny, not ours.
fn is_app_window(w: &Info) -> bool {
    w.layer == 0
        && w.alpha > 0.01
        && w.frame.size.width >= 64.0
        && w.frame.size.height >= 48.0
        && w.pid as u32 != std::process::id()
        && !matches!(w.owner.as_str(), "Window Server" | "Dock" | "Control Center" | "Notification Center")
}

fn bundle_id(pid: i32) -> Option<String> {
    autoreleasepool(|_| {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        app.bundleIdentifier().map(|s| s.to_string())
    })
}

/// The display (index in `monitors`) a window's centre is on.
fn monitor_of(frame: &CGRect, monitors: &[MonitorDesc]) -> (u8, Rect) {
    let (cx, cy) = (frame.origin.x + frame.size.width / 2.0, frame.origin.y + frame.size.height / 2.0);
    let rects: Vec<Rect> = monitors
        .iter()
        .map(|m| m.name.parse::<u32>().map(macsys::display_bounds).unwrap_or_default())
        .collect();
    let idx = rects
        .iter()
        .position(|r| cx >= r.left as f64 && cx < r.right as f64 && cy >= r.top as f64 && cy < r.bottom as f64)
        .unwrap_or(0);
    (idx as u8, rects.get(idx).copied().unwrap_or_default())
}

fn norm(v: f64, origin: i32, len: i32) -> u16 {
    if len <= 0 {
        return 0;
    }
    (((v - origin as f64) / len as f64) * 65535.0).round().clamp(0.0, 65535.0) as u16
}

/// The app windows on screen, front to back, then the minimized ones.
pub fn enumerate(monitors: &[MonitorDesc]) -> Vec<WindowDesc> {
    let shown: Vec<Info> = windows(None).into_iter().filter(is_app_window).collect();
    let minimized = minimized_windows(&shown);
    let desc = |w: &Info, minimized: bool| {
        let (monitor, r) = monitor_of(&w.frame, monitors);
        let f = &w.frame;
        WindowDesc {
            hwnd: w.id as u64,
            app_key: bundle_id(w.pid).unwrap_or_else(|| w.owner.clone()),
            app_name: w.owner.clone(),
            title: if w.title.is_empty() { w.owner.clone() } else { w.title.clone() },
            monitor,
            minimized,
            rx: norm(f.origin.x, r.left, r.width()),
            ry: norm(f.origin.y, r.top, r.height()),
            rw: ((f.size.width / r.width().max(1) as f64) * 65535.0).round().clamp(0.0, 65535.0) as u16,
            rh: ((f.size.height / r.height().max(1) as f64) * 65535.0).round().clamp(0.0, 65535.0) as u16,
        }
    };
    shown.iter().map(|w| desc(w, false)).chain(minimized.iter().map(|w| desc(w, true))).collect()
}

/// Minimized app windows. The window server lists them as off screen, like
/// windows on other Spaces; the Accessibility API tells them apart. Only apps
/// with such windows are asked, each briefly (`AX_TIMEOUT_S`).
fn minimized_windows(shown: &[Info]) -> Vec<Info> {
    let candidates: Vec<Info> = all_windows()
        .into_iter()
        .filter(|w| is_app_window(w) && !w.title.is_empty() && !shown.iter().any(|s| s.id == w.id))
        .collect();
    let mut per_app: std::collections::HashMap<i32, Vec<(String, CGSize)>> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for w in candidates {
        let minimized = per_app.entry(w.pid).or_insert_with(|| ax_minimized(w.pid));
        let same = |(t, s): &(String, CGSize)| {
            *t == w.title && (s.width - w.frame.size.width).abs() < 2.0 && (s.height - w.frame.size.height).abs() < 2.0
        };
        if let Some(i) = minimized.iter().position(same) {
            minimized.swap_remove(i);
            out.push(w);
        }
    }
    out
}

/// Title and size of each minimized window of app `pid`.
fn ax_minimized(pid: i32) -> Vec<(String, CGSize)> {
    let mut out = Vec::new();
    unsafe {
        let app = Cf(AXUIElementCreateApplication(pid));
        if app.is_null() {
            return out;
        }
        AXUIElementSetMessagingTimeout(app.ptr(), AX_TIMEOUT_S);
        let mut list: CFTypeRef = std::ptr::null();
        let attr = cf_str("AXWindows");
        if AXUIElementCopyAttributeValue(app.ptr(), attr.ptr(), &mut list) != 0 || list.is_null() {
            return out;
        }
        let list = Cf(list);
        let (size_attr, title_attr) = (cf_str("AXSize"), cf_str("AXTitle"));
        for i in 0..CFArrayGetCount(list.ptr()) {
            let w = CFArrayGetValueAtIndex(list.ptr(), i);
            if ax_bool(w, "AXMinimized") != Some(true) {
                continue;
            }
            let mut s = CGSize::default();
            let mut v: CFTypeRef = std::ptr::null();
            if AXUIElementCopyAttributeValue(w, size_attr.ptr(), &mut v) == 0 && !v.is_null() {
                AXValueGetValue(v, kAXValueCGSizeType, &mut s as *mut CGSize as *mut c_void);
                CFRelease(v);
            }
            let mut t: CFTypeRef = std::ptr::null();
            let mut title = String::new();
            if AXUIElementCopyAttributeValue(w, title_attr.ptr(), &mut t) == 0 && !t.is_null() {
                title = string_of(t).unwrap_or_default();
                CFRelease(t);
            }
            out.push((title, s));
        }
    }
    out
}

/// A window's frame on the desktop, in points: (x, y, width, height).
pub fn window_frame(hwnd: u64) -> Option<(i32, i32, i32, i32)> {
    let w = windows(Some(hwnd as u32)).into_iter().find(|w| w.id as u64 == hwnd)?;
    let f = w.frame;
    Some((f.origin.x.round() as i32, f.origin.y.round() as i32, f.size.width.round() as i32, f.size.height.round() as i32))
}

pub fn is_window_capturable(hwnd: u64) -> bool {
    windows(None).iter().any(|w| w.id as u64 == hwnd && is_app_window(w))
}

/// The window's place on the desktop (for input), if it is still there.
pub fn window_rect_matching_size(hwnd: u64, _cap_w: u32, _cap_h: u32) -> Option<Rect> {
    let info = windows(Some(u32::try_from(hwnd).ok()?)).into_iter()
        .find(|w| u64::from(w.id) == hwnd && w.onscreen && is_app_window(w))?;
    let f = info.frame;
    let (x, y) = (f.origin.x.round() as i32, f.origin.y.round() as i32);
    let (w, h) = (f.size.width.round() as i32, f.size.height.round() as i32);
    Some(Rect { left: x, top: y, right: x + w, bottom: y + h })
}

/// The Accessibility element of the window with this frame, of app `pid`.
fn ax_window(pid: i32, frame: &CGRect, title: &str) -> Option<Cf> {
    unsafe {
        let app = Cf(AXUIElementCreateApplication(pid));
        if app.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(app.ptr(), AX_TIMEOUT_S);
        let mut list: CFTypeRef = std::ptr::null();
        let attr = cf_str("AXWindows");
        if AXUIElementCopyAttributeValue(app.ptr(), attr.ptr(), &mut list) != 0 || list.is_null() {
            return None;
        }
        let list = Cf(list);
        let pos_attr = cf_str("AXPosition");
        let size_attr = cf_str("AXSize");
        let title_attr = cf_str("AXTitle");
        let mut best = None;
        for i in 0..CFArrayGetCount(list.ptr()) {
            let w = CFArrayGetValueAtIndex(list.ptr(), i);
            let mut p = CGPoint::default();
            let mut s = CGSize::default();
            let mut v: CFTypeRef = std::ptr::null();
            if AXUIElementCopyAttributeValue(w, pos_attr.ptr(), &mut v) == 0 && !v.is_null() {
                AXValueGetValue(v, kAXValueCGPointType, &mut p as *mut CGPoint as *mut c_void);
                CFRelease(v);
            }
            let mut v: CFTypeRef = std::ptr::null();
            if AXUIElementCopyAttributeValue(w, size_attr.ptr(), &mut v) == 0 && !v.is_null() {
                AXValueGetValue(v, kAXValueCGSizeType, &mut s as *mut CGSize as *mut c_void);
                CFRelease(v);
            }
            let same = (p.x - frame.origin.x).abs() < 2.0
                && (p.y - frame.origin.y).abs() < 2.0
                && (s.width - frame.size.width).abs() < 2.0
                && (s.height - frame.size.height).abs() < 2.0;
            if same {
                return Some(Cf::retain(w));
            }
            let mut t: CFTypeRef = std::ptr::null();
            if best.is_none() && AXUIElementCopyAttributeValue(w, title_attr.ptr(), &mut t) == 0 && !t.is_null() {
                if string_of(t).is_some_and(|s| !s.is_empty() && s == title) {
                    best = Some(Cf::retain(w));
                }
                CFRelease(t);
            }
        }
        best
    }
}

/// Makes app `pid` the active app, with its front window only:
/// `SetFrontProcessWithOptions`, looked up at run time (deprecated, but unlike
/// `NSRunningApplication::activate` it works from an app in the background).
fn set_front_process(pid: i32) -> bool {
    #[repr(C)]
    struct Psn {
        high: u32,
        low: u32,
    }
    const FRONT_WINDOW_ONLY: u32 = 1;
    unsafe {
        let get = libc::dlsym(libc::RTLD_DEFAULT, c"GetProcessForPID".as_ptr());
        let set = libc::dlsym(libc::RTLD_DEFAULT, c"SetFrontProcessWithOptions".as_ptr());
        if get.is_null() || set.is_null() {
            return false;
        }
        let get: extern "C" fn(i32, *mut Psn) -> i32 = std::mem::transmute(get);
        let set: extern "C" fn(*const Psn, u32) -> i32 = std::mem::transmute(set);
        let mut psn = Psn { high: 0, low: 0 };
        get(pid, &mut psn) == 0 && set(&psn, FRONT_WINDOW_ONLY) == 0
    }
}

/// Brings the window and its app to the front. Since macOS 14 only the active
/// app may activate another (`activate` from the background is ignored), and
/// the host is in the background unless its consent dialog was just clicked,
/// so the window is raised first, then its app made frontmost by the process
/// manager or, failing that, through the Accessibility API.
pub fn bring_to_front(hwnd: u64) -> bool {
    let Some(w) = windows(Some(hwnd as u32)).into_iter().find(|w| w.id as u64 == hwnd) else {
        return false;
    };
    let ax = ax_window(w.pid, &w.frame, &w.title);
    let raise = cf_str("AXRaise");
    if let Some(ax) = &ax {
        if ax_bool(ax.ptr(), "AXMinimized") == Some(true) {
            ax_set_bool(ax.ptr(), "AXMinimized", false);
        }
        ax_set_bool(ax.ptr(), "AXMain", true);
        unsafe { AXUIElementPerformAction(ax.ptr(), raise.ptr()) };
    }
    let front = set_front_process(w.pid) || {
        let app = Cf(unsafe { AXUIElementCreateApplication(w.pid) });
        !app.is_null() && {
            unsafe { AXUIElementSetMessagingTimeout(app.ptr(), AX_TIMEOUT_S) };
            ax_set_bool(app.ptr(), "AXFrontmost", true)
        }
    };
    let front = front
        || autoreleasepool(|_| {
            NSRunningApplication::runningApplicationWithProcessIdentifier(w.pid)
                .is_some_and(|app| app.activateWithOptions(NSApplicationActivationOptions::empty()))
        });
    // Activation may bring another of the app's windows along; this one goes on top.
    if let Some(ax) = &ax {
        unsafe { AXUIElementPerformAction(ax.ptr(), raise.ptr()) };
    }
    front
}

/// Brings the window forward; the display it is on. Unlike Windows, the
/// display is still given when its app would not come to the front: the window
/// itself has been raised, and the viewer should show the display it is on.
pub fn focus_window_only(hwnd: u64, monitors: &[MonitorDesc]) -> Option<u8> {
    let w = windows(Some(hwnd as u32)).into_iter().find(|w| w.id as u64 == hwnd)?;
    if !bring_to_front(hwnd) {
        crate::log!("focus window {hwnd:#x}: {} (pid {}) did not come to the front", w.owner, w.pid);
    }
    Some(monitor_of(&w.frame, monitors).0)
}

/// The part of display `d` windows go in: below its menu bar (up to 38
/// points with a camera notch).
fn work_area(d: u32) -> Rect {
    let r = macsys::display_bounds(d);
    Rect { top: r.top + 38.min(r.height() / 4), ..r }
}

/// Where a `w` × `h` window goes on `work`: centred, shrunk to leave a 20
/// point margin when it is bigger (what the Windows host does).
fn fit_on(w: f64, h: f64, work: Rect) -> CGRect {
    let (ww, wh) = (work.width().max(320) as f64, work.height().max(240) as f64);
    let w = w.max(240.0).min((ww - 40.0).max(240.0).min(ww));
    let h = h.max(180.0).min((wh - 40.0).max(180.0).min(wh));
    CGRect {
        origin: CGPoint { x: (work.left as f64 + (ww - w) / 2.0).round(), y: (work.top as f64 + (wh - h) / 2.0).round() },
        size: CGSize { width: w.round(), height: h.round() },
    }
}

/// Moves the window onto another display (un-minimized, centred, shrunk to
/// fit) and brings it to the front. A full-screen window has a Space of its
/// own and is only brought forward.
pub fn move_window_to_monitor(hwnd: u64, monitor_idx: u8, monitors: &[MonitorDesc]) -> bool {
    let Some(w) = windows(Some(hwnd as u32)).into_iter().find(|w| w.id as u64 == hwnd) else {
        return false;
    };
    let Some(dest) = monitors.get(monitor_idx as usize).and_then(|m| m.name.parse::<u32>().ok()) else {
        return false;
    };
    let Some(ax) = ax_window(w.pid, &w.frame, &w.title) else { return false };
    if ax_bool(ax.ptr(), "AXMinimized") == Some(true) {
        ax_set_bool(ax.ptr(), "AXMinimized", false);
    }
    if ax_bool(ax.ptr(), "AXFullScreen") != Some(true) {
        let to = fit_on(w.frame.size.width, w.frame.size.height, work_area(dest));
        // Size first (a big window may not fit the other display), then the
        // place, then the size again (some apps limit it to their display).
        ax_set_size(ax.ptr(), to.size);
        if !ax_set_point(ax.ptr(), to.origin) {
            return false;
        }
        ax_set_size(ax.ptr(), to.size);
    }
    bring_to_front(hwnd);
    true
}

/// The app's icon as a 64x64 PNG.
pub fn extract_app_icon_png(hwnd: u64) -> Option<Vec<u8>> {
    let w = windows(Some(hwnd as u32)).into_iter().find(|w| w.id as u64 == hwnd)?;
    autoreleasepool(|_| unsafe {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(w.pid)?;
        let icon = app.icon()?;
        let mut rect = objc2_foundation::NSRect::new(objc2_foundation::NSPoint::new(0.0, 0.0), objc2_foundation::NSSize::new(64.0, 64.0));
        let cg = icon.CGImageForProposedRect_context_hints(&mut rect, None, None)?;
        let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &cg);
        let props = NSDictionary::new();
        let png = rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props)?;
        Some(png.to_vec())
    })
}

/// A live thumbnail of the window (the hub's window cards), the same size as
/// the Windows host sends; none before macOS 14.
pub fn capture_window_thumb_png(hwnd: u64) -> Option<Vec<u8>> {
    crate::macsck::window_png(hwnd as u32, 360, 225)
}
