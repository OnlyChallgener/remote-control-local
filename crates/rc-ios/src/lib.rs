//! C ABI for the iOS / iPadOS controller app (`apps/rc-ios`).
//!
//! It mirrors the JNI shim in `rc-android`: one engine per process, every call is a no-op until
//! [`rc_init`] succeeded, and callbacks arrive on engine threads (never the main thread).
//! The matching header is `apps/rc-ios/RcCore/include/rc_core.h`; keep the two in sync.
//!
//! Strings passed in are NUL-terminated UTF-8 and only borrowed for the call. Strings and byte
//! buffers passed to callbacks are only valid during the callback; copy what you keep.
//! Strings returned by this library must be freed with [`rc_string_free`].

use std::{
    ffi::{CStr, CString, c_char, c_void},
    net::Ipv4Addr,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, RwLock},
};

use rc_mobile::{
    doctor::{AndroidNetInfo, DoctorReport, Level},
    engine::{Engine, PasteResult},
};
use rc_viewer::session::Callback;

/// Callback table filled in by the app. `ctx` is handed back unchanged to every function.
/// All function pointers except the optional ones (`Option`: audio, clipboard, host Mac) must be non-null.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RcCallbacks {
    pub ctx: *mut c_void,
    pub on_devices_updated: extern "C" fn(ctx: *mut c_void, devices_json: *const c_char),
    pub on_session_state: extern "C" fn(ctx: *mut c_void, session_token: u64, state: *const c_char, message: *const c_char),
    pub on_stream_info: extern "C" fn(
        ctx: *mut c_void,
        session_token: u64,
        width: i32,
        height: i32,
        encoder: *const c_char,
        fps: i32,
        max_kbps: i32,
    ),
    pub on_monitors: extern "C" fn(ctx: *mut c_void, session_token: u64, monitors_json: *const c_char, current_index: i32),
    pub on_windows: extern "C" fn(ctx: *mut c_void, session_token: u64, windows_json: *const c_char),
    pub on_app_icon: extern "C" fn(ctx: *mut c_void, session_token: u64, app_key: *const c_char, png: *const u8, len: usize),
    pub on_window_thumb: extern "C" fn(ctx: *mut c_void, session_token: u64, hwnd: u64, png: *const u8, len: usize),
    pub on_stats: extern "C" fn(ctx: *mut c_void, session_token: u64, fps: i32, kbps: i32, rtt_ms: i32, path_kind: *const c_char),
    pub on_hint: extern "C" fn(ctx: *mut c_void, session_token: u64, code: i32, message: *const c_char),
    pub on_notice: extern "C" fn(ctx: *mut c_void, session_token: u64, message: *const c_char),
    /// `rgba` is premultiplied RGBA8888, `width * height * 4` bytes. `disp_w` x `disp_h` is the
    /// size the cursor is drawn at on the host (larger than the bitmap on high-DPI monitors);
    /// `hot_x`, `hot_y` are in bitmap pixels.
    pub on_cursor_shape: extern "C" fn(
        ctx: *mut c_void,
        session_token: u64,
        id: i32,
        width: i32,
        height: i32,
        disp_w: i32,
        disp_h: i32,
        hot_x: i32,
        hot_y: i32,
        rgba: *const u8,
        len: usize,
    ),
    pub on_cursor_use: extern "C" fn(ctx: *mut c_void, session_token: u64, id: i32),
    pub on_cursor_hidden: extern "C" fn(ctx: *mut c_void, session_token: u64),
    pub on_cursor_meta: extern "C" fn(ctx: *mut c_void, session_token: u64, kind: i32),
    pub on_cursor_pos: extern "C" fn(ctx: *mut c_void, session_token: u64, visible: bool, x: i32, y: i32),
    pub on_vdriver_status: extern "C" fn(ctx: *mut c_void, session_token: u64, status: i32, error: *const c_char),
    pub on_vdisplay_error: extern "C" fn(ctx: *mut c_void, session_token: u64, message: *const c_char),
    pub on_privacy_screen_state: extern "C" fn(ctx: *mut c_void, session_token: u64, on: bool, error: *const c_char, allowed: bool, physical: bool),
    pub on_vdisplay_pref: extern "C" fn(ctx: *mut c_void, session_token: u64, pref_json: *const c_char),
    pub on_audio_state: extern "C" fn(ctx: *mut c_void, session_token: u64, audio_json: *const c_char),
    pub on_route_changed: extern "C" fn(ctx: *mut c_void, session_token: u64, relay_only: bool),
    /// `codec`: 0 = H.264, 1 = HEVC. `data` is one Annex B access unit.
    pub on_video_frame: extern "C" fn(
        ctx: *mut c_void,
        session_token: u64,
        codec: i32,
        key: bool,
        width: i32,
        height: i32,
        host_us: i64,
        data: *const u8,
        len: usize,
    ),
    pub on_audio_pcm: Option<extern "C" fn(
        ctx: *mut c_void, session_token: u64, sample_rate: u32, channels: u8, pcm: *const i16, frames: usize,
    )>,
    /// Optional. Remote clipboard payload from host (`format`: 1 = UTF-8 text, 2 = PNG image).
    pub on_clipboard: Option<extern "C" fn(
        ctx: *mut c_void, session_token: u64, format: u8, data: *const u8, len: usize,
    )>,
    /// Optional. With every stream info: whether the host is a Mac (it maps PC Ctrl to ⌘,
    /// Win to ⌃, Alt to ⌥), so the app shows its Mac controls.
    pub on_host_mac: Option<extern "C" fn(ctx: *mut c_void, session_token: u64, mac: bool)>,
    pub on_file_pending: Option<extern "C" fn(ctx: *mut c_void, json: *const c_char)>,
    pub on_file_transfers_updated: Option<extern "C" fn(ctx: *mut c_void, json: *const c_char)>,
}

const _: () = assert!(size_of::<RcCallbacks>() == 28 * size_of::<usize>());

// SAFETY: the app promises `ctx` may be used from any thread and stays valid for callbacks
// already in flight even when the table is replaced.
unsafe impl Send for RcCallbacks {}
unsafe impl Sync for RcCallbacks {}

struct CCallback(RwLock<RcCallbacks>);

impl CCallback {
    fn current(&self) -> RcCallbacks {
        *self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    fn replace(&self, callbacks: RcCallbacks) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = callbacks;
    }
}

/// A C string for a callback argument; interior NULs (never expected) become an empty string.
fn cs(s: &str) -> CString {
    CString::new(s).unwrap_or_default()
}

impl Callback for CCallback {
    fn on_file_pending(&self, json: &str) {
        let cb = self.current();
        if let Some(emit) = cb.on_file_pending {
            emit(cb.ctx, cs(json).as_ptr());
        }
    }

    fn on_file_transfers_updated(&self, json: &str) {
        let cb = self.current();
        if let Some(emit) = cb.on_file_transfers_updated {
            emit(cb.ctx, cs(json).as_ptr());
        }
    }

    fn on_devices_updated(&self, devices_json: &str) {
        let cb = self.current();
        let j = cs(devices_json);
        (cb.on_devices_updated)(cb.ctx, j.as_ptr());
    }

    fn on_session_state(&self, session_token: u64, state: &str, message: &str) {
        let cb = self.current();
        let (s, m) = (cs(state), cs(message));
        (cb.on_session_state)(cb.ctx, session_token, s.as_ptr(), m.as_ptr());
    }

    fn on_stream_info(&self, session_token: u64, width: i32, height: i32, encoder: &str, fps: i32, max_kbps: i32) {
        let cb = self.current();
        let e = cs(encoder);
        (cb.on_stream_info)(cb.ctx, session_token, width, height, e.as_ptr(), fps, max_kbps);
    }

    fn on_monitors(&self, session_token: u64, monitors_json: &str, current_index: i32) {
        let cb = self.current();
        let j = cs(monitors_json);
        (cb.on_monitors)(cb.ctx, session_token, j.as_ptr(), current_index);
    }

    fn on_windows(&self, session_token: u64, windows_json: &str) {
        let cb = self.current();
        let j = cs(windows_json);
        (cb.on_windows)(cb.ctx, session_token, j.as_ptr());
    }

    fn on_app_icon(&self, session_token: u64, app_key: &str, png: &[u8]) {
        let cb = self.current();
        let k = cs(app_key);
        (cb.on_app_icon)(cb.ctx, session_token, k.as_ptr(), png.as_ptr(), png.len());
    }

    fn on_window_thumb(&self, session_token: u64, hwnd: u64, png: &[u8]) {
        let cb = self.current();
        (cb.on_window_thumb)(cb.ctx, session_token, hwnd, png.as_ptr(), png.len());
    }

    fn on_stats(&self, session_token: u64, fps: i32, kbps: i32, rtt_ms: i32, path_kind: &str) {
        let cb = self.current();
        let p = cs(path_kind);
        (cb.on_stats)(cb.ctx, session_token, fps, kbps, rtt_ms, p.as_ptr());
    }

    fn on_hint(&self, session_token: u64, code: i32, message: &str) {
        let cb = self.current();
        let m = cs(message);
        (cb.on_hint)(cb.ctx, session_token, code, m.as_ptr());
    }

    fn on_notice(&self, session_token: u64, message: &str) {
        let cb = self.current();
        let m = cs(message);
        (cb.on_notice)(cb.ctx, session_token, m.as_ptr());
    }

    fn on_cursor_shape(
        &self,
        session_token: u64,
        id: i32,
        width: i32,
        height: i32,
        disp_w: i32,
        disp_h: i32,
        hot_x: i32,
        hot_y: i32,
        rgba: &[u8],
    ) {
        let cb = self.current();
        (cb.on_cursor_shape)(
            cb.ctx,
            session_token,
            id,
            width,
            height,
            disp_w,
            disp_h,
            hot_x,
            hot_y,
            rgba.as_ptr(),
            rgba.len(),
        );
    }

    fn on_cursor_use(&self, session_token: u64, id: i32) {
        let cb = self.current();
        (cb.on_cursor_use)(cb.ctx, session_token, id);
    }

    fn on_cursor_hidden(&self, session_token: u64) {
        let cb = self.current();
        (cb.on_cursor_hidden)(cb.ctx, session_token);
    }

    fn on_cursor_meta(&self, session_token: u64, kind: i32) {
        let cb = self.current();
        (cb.on_cursor_meta)(cb.ctx, session_token, kind);
    }

    fn on_cursor_pos(&self, session_token: u64, visible: bool, x: i32, y: i32) {
        let cb = self.current();
        (cb.on_cursor_pos)(cb.ctx, session_token, visible, x, y);
    }

    fn on_vdriver_status(&self, session_token: u64, status: i32, error: &str) {
        let cb = self.current();
        let e = cs(error);
        (cb.on_vdriver_status)(cb.ctx, session_token, status, e.as_ptr());
    }

    fn on_vdisplay_error(&self, session_token: u64, message: &str) {
        let cb = self.current();
        let m = cs(message);
        (cb.on_vdisplay_error)(cb.ctx, session_token, m.as_ptr());
    }

    fn on_privacy_screen_state(&self, session_token: u64, on: bool, error: &str, allowed: bool, physical: bool) {
        let cb = self.current();
        let e = cs(error);
        (cb.on_privacy_screen_state)(cb.ctx, session_token, on, e.as_ptr(), allowed, physical);
    }

    fn on_vdisplay_pref(&self, session_token: u64, pref_json: &str) {
        let cb = self.current();
        let j = cs(pref_json);
        (cb.on_vdisplay_pref)(cb.ctx, session_token, j.as_ptr());
    }

    fn on_audio_state(&self, session_token: u64, audio_json: &str) {
        let cb = self.current();
        let j = cs(audio_json);
        (cb.on_audio_state)(cb.ctx, session_token, j.as_ptr());
    }

    fn on_route_changed(&self, session_token: u64, relay_only: bool) {
        let cb = self.current();
        (cb.on_route_changed)(cb.ctx, session_token, relay_only);
    }

    fn on_video_frame(&self, session_token: u64, codec: i32, key: bool, width: i32, height: i32, host_us: i64, data: &[u8]) {
        let cb = self.current();
        (cb.on_video_frame)(cb.ctx, session_token, codec, key, width, height, host_us, data.as_ptr(), data.len());
    }

    fn on_audio_pcm(&self, session_token: u64, sample_rate: i32, channels: i32, pcm16: &[u8]) {
        let cb = self.current();
        let Some(callback) = cb.on_audio_pcm else { return };
        let channels = match channels {
            1 | 2 => channels as u8,
            _ => return,
        };
        let Ok(sample_rate) = u32::try_from(sample_rate) else { return };
        let bytes_per_frame = 2 * usize::from(channels);
        if sample_rate == 0 || pcm16.is_empty() || !pcm16.len().is_multiple_of(bytes_per_frame) {
            return;
        }
        // The engine supplies little-endian bytes; Swift borrows aligned native i16 samples.
        let pcm: Vec<i16> = pcm16
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        callback(cb.ctx, session_token, sample_rate, channels, pcm.as_ptr(), pcm16.len() / bytes_per_frame);
    }

    fn on_clipboard(&self, session_token: u64, format: u8, data: &[u8]) {
        let cb = self.current();
        let Some(callback) = cb.on_clipboard else { return };
        if data.is_empty() {
            return;
        }
        callback(cb.ctx, session_token, format, data.as_ptr(), data.len());
    }

    fn on_host_mac(&self, session_token: u64, mac: bool) {
        let cb = self.current();
        let Some(callback) = cb.on_host_mac else { return };
        callback(cb.ctx, session_token, mac);
    }
}

type EngineState = (Arc<Engine>, Arc<CCallback>);
static ENGINE: OnceLock<Mutex<Option<EngineState>>> = OnceLock::new();
static INIT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn engine_slot() -> &'static Mutex<Option<EngineState>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

fn init_lock() -> &'static Mutex<()> {
    INIT_LOCK.get_or_init(|| Mutex::new(()))
}

fn get_engine() -> Option<Arc<Engine>> {
    engine_slot().lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(engine, _)| engine.clone())
}

/// Run the whole exported call inside the unwind boundary, including argument conversion.
#[track_caller]
fn ffi<T>(fallback: impl FnOnce() -> T, call: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)) {
        Ok(value) => value,
        Err(_) => {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "rc-ios: panic at FFI entry {}", std::panic::Location::caller());
            fallback()
        }
    }
}

/// Borrowed C string to an owned Rust string; null becomes empty.
///
/// # Safety
/// `p` must be null or a valid NUL-terminated string.
unsafe fn rstr(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// Owned string for the caller; free with [`rc_string_free`].
fn out(s: &str) -> *mut c_char {
    cs(s).into_raw()
}

fn u16c(v: i32) -> u16 {
    v.clamp(0, u16::MAX as i32) as u16
}

fn i16c(v: i32) -> i16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// Frees a string returned by this library. Null is fine.
///
/// # Safety
/// `s` must be null or a pointer returned by this library that was not freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_string_free(s: *mut c_char) {
    ffi(|| (), || {
        if !s.is_null() {
            drop(unsafe { CString::from_raw(s) });
        }
    })
}

/// Starts the engine (or swaps the callbacks of the running one). Returns an empty string on
/// success, otherwise the error text. `files_dir` holds the identity key and saved computers.
///
/// # Safety
/// String arguments must be valid NUL-terminated strings; see [`RcCallbacks`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_init(
    files_dir: *const c_char,
    device_name: *const c_char,
    callbacks: RcCallbacks,
) -> *mut c_char {
    ffi(|| out("Engine initialization panicked"), || {
        let dir = PathBuf::from(unsafe { rstr(files_dir) });
        let name = unsafe { rstr(device_name) };
        let _init_guard = init_lock().lock().unwrap_or_else(|e| e.into_inner());
        let existing = engine_slot().lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((eng, cb)) = existing {
            drop(_init_guard);
            cb.replace(callbacks);
            eng.refresh_devices();
            return out("");
        }
        let cb = Arc::new(CCallback(RwLock::new(callbacks)));
        match Engine::start_deferred(dir, name, cb.clone(), false) {
            Ok((eng, notices)) => {
                let eng = Arc::new(eng);
                *engine_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some((eng.clone(), cb));
                drop(_init_guard);
                for msg in notices {
                    eng.emit_notice(&msg);
                }
                eng.refresh_devices();
                out("")
            }
            Err(e) => out(&format!("{e:#}")),
        }
    })
}

/// Extra LAN discovery targets, comma or space separated IPv4 addresses. Without the iOS
/// multicast entitlement broadcasts are dropped, so the app passes the subnet's unicast hosts.
///
/// # Safety
/// `csv` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_set_broadcasts(csv: *const c_char) {
    ffi(|| (), || {
        let raw = unsafe { rstr(csv) };
        let addrs: Vec<Ipv4Addr> = raw
            .split([',', ' '])
            .map(str::trim)
            .filter_map(|s| s.parse::<Ipv4Addr>().ok())
            .collect();
        if let Some(eng) = get_engine() {
            eng.set_broadcast_addrs(addrs);
        }
    })
}

/// # Safety
/// `name` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_set_device_name(name: *const c_char) {
    ffi(|| (), || {
        let name = unsafe { rstr(name) };
        if let Some(eng) = get_engine() {
            eng.set_device_name(&name);
        }
    })
}

/// # Safety
/// `lang` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_set_language(lang: *const c_char) {
    ffi(|| (), || {
        let lang = unsafe { rstr(lang) };
        rc_mobile::i18n::set_lang(&lang);
        if let Some(eng) = get_engine() {
            eng.set_language(&lang);
        }
    })
}

unsafe fn file_operation(json: *const c_char, op: rc_mobile::files::Operation) -> bool {
    ffi(|| false, || {
        let json = unsafe { rstr(json) };
        get_engine().is_some_and(|eng| eng.file_operation(op, &json).is_ok())
    })
}

/// # Safety
/// `json` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_accept_files(json: *const c_char) -> bool {
    unsafe { file_operation(json, rc_mobile::files::Operation::AcceptFiles) }
}

/// # Safety
/// `json` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_decline_files(json: *const c_char) -> bool {
    unsafe { file_operation(json, rc_mobile::files::Operation::DeclineFiles) }
}

/// # Safety
/// `json` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_send_files(json: *const c_char) -> bool {
    unsafe { file_operation(json, rc_mobile::files::Operation::SendFiles) }
}

/// # Safety
/// `json` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_engine_send_text(json: *const c_char) -> bool {
    unsafe { file_operation(json, rc_mobile::files::Operation::SendText) }
}

/// # Safety
/// `json` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_pull_files(json: *const c_char) -> bool {
    unsafe { file_operation(json, rc_mobile::files::Operation::PullFiles) }
}

/// Sets this iOS/iPadOS device's hardware form factor (`3` = phone, `4` = tablet)
/// so peers show the right icon. Redials live meet connections if it changed.
#[unsafe(no_mangle)]
pub extern "C" fn rc_set_self_form(form: i32) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.set_self_form(form.clamp(0, u8::MAX as i32) as u8);
        }
    })
}

/// Sets or clears a local display alias for peer `id_hex`.
///
/// # Safety
/// `id_hex` and `alias` must be valid NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_rename_device(id_hex: *const c_char, alias: *const c_char) {
    ffi(|| (), || {
        let id = unsafe { rstr(id_hex) };
        let alias = unsafe { rstr(alias) };
        if let Some(eng) = get_engine() {
            eng.rename_device(&id, &alias);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_trigger_scan() {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.trigger_scan();
        }
    })
}

/// Sets the primary self-hosted relay by one of its URLs (from `own_relays[].url` in the devices
/// JSON); an empty string clears it, then every connection takes the best relay.
///
/// # Safety
/// `url` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_set_primary_relay(url: *const c_char) {
    ffi(|| (), || {
        let url = unsafe { rstr(url) };
        if let Some(eng) = get_engine() {
            eng.set_primary_relay(url.trim());
        }
    })
}

/// Removes a self-hosted relay by one of its URLs (from `own_relays[].url` in the devices JSON).
///
/// # Safety
/// `url` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_remove_own_relay(url: *const c_char) {
    ffi(|| (), || {
        let url = unsafe { rstr(url) };
        if let Some(eng) = get_engine() {
            eng.remove_own_relay(url.trim());
        }
    })
}

/// The default network changed (Wi-Fi / cellular / VPN / new addresses). Call it debounced from
/// an `NWPathMonitor` update.
#[unsafe(no_mangle)]
pub extern "C" fn rc_network_changed() {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.network_changed();
        }
    })
}

/// The app came back to the foreground: redial now and resume the picture with a key frame.
#[unsafe(no_mangle)]
pub extern "C" fn rc_on_foreground() {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.on_foreground();
        }
    })
}

/// The app went to the background: the host pauses the picture; after 3 minutes the engine
/// ends the session.
#[unsafe(no_mangle)]
pub extern "C" fn rc_on_background() {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.on_background();
        }
    })
}

/// The shared report is written for Android; name the platform the app really runs on.
/// `platform` is "iOS" or "iPadOS".
fn retitle_report(mut report: DoctorReport, platform: &str) -> DoctorReport {
    let mut text = String::with_capacity(report.plain_text.len());
    for (index, line) in report.plain_text.split_inclusive('\n').enumerate() {
        if index == 0 {
            if let Some(title) = line.strip_prefix("Remote Control Android ") {
                text.push_str(&format!("Remote Control {platform} {title}"));
                continue;
            }
        }
        if index == 1 && (line.starts_with("设备: ") || line.starts_with("Device: ")) {
            if let Some((device, version)) = line.rsplit_once(" · Android ") {
                text.push_str(&format!("{device} · {platform} {version}"));
                continue;
            }
        }
        if let Some(rest) = line.strip_prefix("app=Remote Control Android ") {
            text.push_str(&format!("app=Remote Control {platform} {rest}"));
            continue;
        }
        text.push_str(line);
    }
    report.plain_text = text;
    report
}

/// Read-only network check. Blocks for a few seconds: never call it on the main thread or on a
/// queue that carries input. `net_info_json` uses the fields of `rc_mobile::doctor::AndroidNetInfo`
/// (`android_version` carries the iOS version); `platform` is "iOS" or "iPadOS". Returns the
/// report as JSON `{ok, level, summary, elapsed_ms, checks: [{id, level, title, value, detail}],
/// plain_text}`; free it with [`rc_string_free`].
///
/// # Safety
/// Both arguments must be valid NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_diagnose_network(net_info_json: *const c_char, platform: *const c_char) -> *mut c_char {
    ffi(|| out(r#"{"ok":false,"level":"error","summary":"Engine panicked","elapsed_ms":0,"checks":[],"plain_text":""}"#), || {
        let raw = unsafe { rstr(net_info_json) };
        let mut platform = unsafe { rstr(platform) };
        if platform.is_empty() {
            platform = "iOS".into();
        }
        let mut info: AndroidNetInfo = serde_json::from_str(&raw).unwrap_or_default();
        if info.platform.is_empty() {
            info.platform = platform.clone();
        }
        let report = match get_engine() {
            Some(eng) => retitle_report(eng.diagnose_network(info), &platform),
            None => DoctorReport {
                ok: false,
                level: Level::Error,
                summary: rc_mobile::i18n::tr("引擎尚未初始化", "Engine not initialized").into(),
                elapsed_ms: 0,
                checks: Vec::new(),
                plain_text: if rc_mobile::i18n::is_english() {
                    format!("Remote Control {platform} network check failed: engine not initialized\n")
                } else {
                    format!("Remote Control {platform} 网络检测失败：引擎尚未初始化\n")
                },
            },
        };
        out(&serde_json::to_string(&report).unwrap_or_else(|_| {
            format!(
                r#"{{"ok":false,"level":"error","summary":"{}","elapsed_ms":0,"checks":[],"plain_text":""}}"#,
                rc_mobile::i18n::tr("序列化失败", "Serialization failed")
            )
        }))
    })
}

/// Adds a computer (`rc1…`) or a self-hosted relay (`rcr1…`). Returns JSON
/// `{"ok":bool,"kind":str,"message":str,"device_id":str|null}`.
///
/// # Safety
/// `text` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_paste_code(text: *const c_char) -> *mut c_char {
    ffi(|| out(r#"{"ok":false,"kind":"none","message":"Engine panicked","device_id":null}"#), || {
        let code = unsafe { rstr(text) };
        let res = match get_engine() {
            Some(eng) => eng.paste_code(&code),
            None => PasteResult {
                ok: false,
                kind: "none".into(),
                message: rc_mobile::i18n::tr("引擎尚未初始化", "Engine not initialized").into(),
                device_id: None,
            },
        };
        out(&serde_json::to_string(&res).unwrap_or_else(|_| r#"{"ok":false}"#.into()))
    })
}

/// Returns an empty string on success, otherwise the error text.
///
/// # Safety
/// `id_hex` must be a valid NUL-terminated string. `display_override` may be null
/// (use the saved display) or a valid NUL-terminated display ID for this connection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_connect(
    id_hex: *const c_char,
    fit_w: i32,
    fit_h: i32,
    fps: i32,
    relay_only: bool,
    screen_w: i32,
    screen_h: i32,
    screen_hz: i32,
    watch_windows: u8,
    session_token: u64,
    display_override: *const c_char,
) -> *mut c_char {
    ffi(|| out("Engine connection panicked"), || {
        let id = unsafe { rstr(id_hex) };
        let display = (!display_override.is_null()).then(|| unsafe { rstr(display_override) });
        let res = match get_engine() {
            Some(eng) => eng.connect_with_initial_display(
                &id, u16c(fit_w), u16c(fit_h), fps.clamp(0, 120) as u8, relay_only,
                u16c(screen_w), u16c(screen_h), u16c(screen_hz), watch_windows, session_token, display,
            ),
            None => Err(anyhow::anyhow!("{}", rc_mobile::i18n::tr("引擎尚未初始化", "Engine not initialized"))),
        };
        match res {
            Ok(()) => out(""),
            Err(e) => out(&format!("{e:#}")),
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_confirm_initial_display(session_token: u64) -> bool {
    ffi(|| false, || get_engine().is_some_and(|eng| eng.confirm_initial_display(session_token)))
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_set_relay_only(relay_only: bool) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.set_relay_only(relay_only);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_disconnect() {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.disconnect();
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_select_monitor(index: i32) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.select_monitor(index.clamp(0, 255) as u8);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_set_audio_enabled(enabled: bool) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.set_audio_allowed(enabled);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_set_watch_windows(mode: u8) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.set_watch_windows(mode.min(2));
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_focus_window_for_preview(session_token: u64, hwnd: u64) {
    ffi(|| (), || {
        if hwnd != 0 && let Some(eng) = get_engine() {
            eng.focus_window_for_preview(session_token, hwnd);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_finish_live_preview_focus(session_token: u64) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.finish_live_preview_focus(session_token);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_focus_window(hwnd: u64) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.focus_window(hwnd);
        }
    })
}

/// # Safety
/// `id_hex` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_create_virtual_display(
    id_hex: *const c_char,
    follow_controller: bool,
    width: i32,
    height: i32,
    hz: i32,
    mark_has_auto: bool,
    is_auto_kind: bool,
) {
    ffi(|| (), || {
        let id = unsafe { rstr(id_hex) };
        if let Some(eng) = get_engine() {
            eng.create_virtual_display(&id, follow_controller, u16c(width), u16c(height), u16c(hz), mark_has_auto, is_auto_kind);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_request_keyframe() {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.request_keyframe();
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_set_quality(
    fit_w: i32,
    fit_h: i32,
    short_side: i32,
    fps: i32,
    kbps: i32,
    yuv444: bool,
    auto_fps: bool,
) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.set_quality(
                u16c(fit_w),
                u16c(fit_h),
                u16c(short_side),
                fps.clamp(0, u8::MAX as i32) as u8,
                kbps.max(0) as u32,
                yuv444,
                auto_fps,
            );
        }
    })
}

/// `x`, `y`: 0..=65535 across the streamed monitor.
#[unsafe(no_mangle)]
pub extern "C" fn rc_send_mouse_move(x: i32, y: i32) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.send_mouse_move(u16c(x), u16c(y));
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_send_mouse_delta(dx: i32, dy: i32) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.send_mouse_delta(i16c(dx), i16c(dy));
        }
    })
}

/// `button`: 0 left, 1 right (0..=4 accepted, as on Android).
#[unsafe(no_mangle)]
pub extern "C" fn rc_send_mouse_button(button: i32, down: bool) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.send_mouse_button(button.clamp(0, 4) as u8, down);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_send_pen(phase: i32, x: i32, y: i32, pressure: i32, tilt_x: i32, tilt_y: i32, flags: i32) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.send_pen(
                phase.clamp(0, 4) as u8,
                u16c(x),
                u16c(y),
                pressure.clamp(0, 1024) as u16,
                tilt_x.clamp(-90, 90) as i8,
                tilt_y.clamp(-90, 90) as i8,
                flags.clamp(0, 255) as u8,
            );
        }
    })
}

/// `delta`: 120 per notch; positive scrolls up (or right when `horizontal`).
#[unsafe(no_mangle)]
pub extern "C" fn rc_send_wheel(delta: i32, horizontal: bool) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.send_wheel(i16c(delta), horizontal);
        }
    })
}

/// `scan`: PC set 1 scan code, `0xE0xx` for extended keys.
#[unsafe(no_mangle)]
pub extern "C" fn rc_send_key(scan: i32, down: bool) {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.send_key(scan.clamp(0, 0xFFFF) as u16, down);
        }
    })
}

/// # Safety
/// `text` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_send_text(text: *const c_char) {
    ffi(|| (), || {
        let s = unsafe { rstr(text) };
        if !s.is_empty()
            && let Some(eng) = get_engine()
        {
            eng.send_text(&s);
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rc_release_all() {
    ffi(|| (), || {
        if let Some(eng) = get_engine() {
            eng.send_release_all();
        }
    })
}

/// Sends a local clipboard payload to the connected host (`format`: 1 = UTF-8 text, 2 = PNG).
///
/// # Safety
/// `data` must point to at least `len` readable bytes when `len > 0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_send_clipboard(format: u8, data: *const u8, len: usize) {
    ffi(|| (), || {
        if data.is_null() || !rc_viewer::clipboard::validate_payload(format, len) {
            return;
        }
        let payload = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
        if let Some(eng) = get_engine() {
            eng.send_clipboard(format, payload);
        }
    })
}

macro_rules! string_call {
    ($name:ident => $method:ident) => {
        /// # Safety
        /// `value` must be a valid NUL-terminated string.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(value: *const c_char) {
            ffi(|| (), || {
                let value = unsafe { rstr(value) };
                if let Some(eng) = get_engine() {
                    eng.$method(&value);
                }
            })
        }
    };
}

string_call!(rc_close_virtual_display => close_virtual_display);
string_call!(rc_set_local_subnets => set_local_subnets);

macro_rules! engine_call {
    ($name:ident($($arg:ident: $ty:ty),*) => $method:ident) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn $name($($arg: $ty),*) {
            ffi(|| (), || {
                if let Some(eng) = get_engine() {
                    eng.$method($($arg),*);
                }
            })
        }
    };
}

/// # Safety
/// `id_hex` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_set_auto_privacy(id_hex: *const c_char, on: bool) {
    ffi(|| (), || {
        let id = unsafe { rstr(id_hex) };
        if let Some(eng) = get_engine() {
            eng.set_auto_privacy(&id, on);
        }
    })
}

/// # Safety
/// `id_hex` must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rc_set_privacy_overlay(id_hex: *const c_char, overlay: bool) {
    ffi(|| (), || {
        let id = unsafe { rstr(id_hex) };
        if let Some(eng) = get_engine() {
            eng.set_privacy_overlay(&id, overlay);
        }
    })
}

engine_call!(rc_install_virtual_display_driver() => install_virtual_display_driver);
engine_call!(rc_set_privacy_screen(on: bool) => set_privacy_screen);
engine_call!(rc_set_audio_device_rate(rate_hz: i32) => set_audio_device_rate);
engine_call!(rc_toggle_audio_enabled() => toggle_audio_enabled);
engine_call!(rc_set_audio_volume(volume: i32, commit: bool) => set_audio_volume);
engine_call!(rc_set_host_audio_volume(volume: i32, commit: bool) => set_host_audio_volume);
engine_call!(rc_toggle_host_audio_mute() => toggle_host_audio_mute);
engine_call!(rc_set_audio_options(lossless: bool, channels: i32) => set_audio_options);

string_call!(rc_remember_device => remember_device);
string_call!(rc_forget_device => forget_device);
string_call!(rc_agree_remember => agree_remember);
string_call!(rc_refuse_remember => refuse_remember);
string_call!(rc_cancel_remember => cancel_remember);
string_call!(rc_retry_device => retry_device);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callbacks_follow_c_header_order() {
        use std::mem::offset_of;
        let offsets = [
            offset_of!(RcCallbacks, ctx),
            offset_of!(RcCallbacks, on_devices_updated),
            offset_of!(RcCallbacks, on_session_state),
            offset_of!(RcCallbacks, on_stream_info),
            offset_of!(RcCallbacks, on_monitors),
            offset_of!(RcCallbacks, on_windows),
            offset_of!(RcCallbacks, on_app_icon),
            offset_of!(RcCallbacks, on_window_thumb),
            offset_of!(RcCallbacks, on_stats),
            offset_of!(RcCallbacks, on_hint),
            offset_of!(RcCallbacks, on_notice),
            offset_of!(RcCallbacks, on_cursor_shape),
            offset_of!(RcCallbacks, on_cursor_use),
            offset_of!(RcCallbacks, on_cursor_hidden),
            offset_of!(RcCallbacks, on_cursor_meta),
            offset_of!(RcCallbacks, on_cursor_pos),
            offset_of!(RcCallbacks, on_vdriver_status),
            offset_of!(RcCallbacks, on_vdisplay_error),
            offset_of!(RcCallbacks, on_privacy_screen_state),
            offset_of!(RcCallbacks, on_vdisplay_pref),
            offset_of!(RcCallbacks, on_audio_state),
            offset_of!(RcCallbacks, on_route_changed),
            offset_of!(RcCallbacks, on_video_frame),
            offset_of!(RcCallbacks, on_audio_pcm),
            offset_of!(RcCallbacks, on_clipboard),
            offset_of!(RcCallbacks, on_host_mac),
            offset_of!(RcCallbacks, on_file_pending),
            offset_of!(RcCallbacks, on_file_transfers_updated),
        ];
        for (index, offset) in offsets.into_iter().enumerate() {
            assert_eq!(offset, index * size_of::<usize>());
        }
    }

    #[test]
    fn ffi_returns_the_callers_fallback_after_a_panic() {
        assert_eq!(ffi(|| "error", || panic!("test unwind")), "error");
    }

    #[test]
    fn report_names_the_real_platform() {
        let report = DoctorReport {
            ok: true,
            level: Level::Ok,
            summary: String::new(),
            elapsed_ms: 1,
            checks: Vec::new(),
            plain_text: "Remote Control Android 网络检测报告 (v0.3.0)\n设备: iPad13,4 · Android 26.1\n正文提到 Android 不改\n".into(),
        };
        let text = retitle_report(report, "iPadOS").plain_text;
        assert_eq!(
            text,
            "Remote Control iPadOS 网络检测报告 (v0.3.0)\n设备: iPad13,4 · iPadOS 26.1\n正文提到 Android 不改\n"
        );
    }

    #[test]
    fn retitle_mid_switch_report_without_device_line_preserves_diagnostics() {
        let report = DoctorReport {
            ok: false,
            level: Level::Warn,
            summary: "网络正在切换".into(),
            elapsed_ms: 0,
            checks: Vec::new(),
            plain_text: "Remote Control Android 网络检测报告 (v0.4.0)\n结论: 网络正在切换\n详情: Wi-Fi · Android 中继".into(),
        };
        let updated = retitle_report(report, "iOS");
        assert_eq!(
            updated.plain_text,
            "Remote Control iOS 网络检测报告 (v0.4.0)\n结论: 网络正在切换\n详情: Wi-Fi · Android 中继"
        );
        assert_eq!(updated.summary, "网络正在切换");
    }

    #[test]
    fn rc_init_allows_reentrant_scan_in_initial_devices_callback() {
        use std::sync::atomic::{AtomicBool, Ordering};

        static CALLBACK_RAN: AtomicBool = AtomicBool::new(false);

        extern "C" fn on_devices_updated(_ctx: *mut c_void, _json: *const c_char) {
            CALLBACK_RAN.store(true, Ordering::SeqCst);
            rc_trigger_scan();
        }
        extern "C" fn on_session_state(_ctx: *mut c_void, _token: u64, _s: *const c_char, _m: *const c_char) {}
        extern "C" fn on_stream_info(_ctx: *mut c_void, _token: u64, _w: i32, _h: i32, _e: *const c_char, _fps: i32, _k: i32) {}
        extern "C" fn on_monitors(_ctx: *mut c_void, _token: u64, _j: *const c_char, _c: i32) {}
        extern "C" fn on_windows(_ctx: *mut c_void, _token: u64, _j: *const c_char) {}
        extern "C" fn on_app_icon(_ctx: *mut c_void, _token: u64, _k: *const c_char, _p: *const u8, _l: usize) {}
        extern "C" fn on_window_thumb(_ctx: *mut c_void, _token: u64, _h: u64, _p: *const u8, _l: usize) {}
        extern "C" fn on_stats(_ctx: *mut c_void, _token: u64, _f: i32, _k: i32, _r: i32, _p: *const c_char) {}
        extern "C" fn on_hint(_ctx: *mut c_void, _token: u64, _c: i32, _m: *const c_char) {}
        extern "C" fn on_notice(_ctx: *mut c_void, _token: u64, _m: *const c_char) {}
        extern "C" fn on_cursor_shape(_ctx: *mut c_void, _token: u64, _i: i32, _w: i32, _h: i32, _dw: i32, _dh: i32, _hx: i32, _hy: i32, _r: *const u8, _l: usize) {}
        extern "C" fn on_cursor_use(_ctx: *mut c_void, _token: u64, _i: i32) {}
        extern "C" fn on_cursor_hidden(_ctx: *mut c_void, _token: u64) {}
        extern "C" fn on_cursor_meta(_ctx: *mut c_void, _token: u64, _k: i32) {}
        extern "C" fn on_cursor_pos(_ctx: *mut c_void, _token: u64, _v: bool, _x: i32, _y: i32) {}
        extern "C" fn on_vdriver_status(_ctx: *mut c_void, _token: u64, _s: i32, _e: *const c_char) {}
        extern "C" fn on_vdisplay_error(_ctx: *mut c_void, _token: u64, _m: *const c_char) {}
        extern "C" fn on_privacy_screen_state(_ctx: *mut c_void, _token: u64, _on: bool, _e: *const c_char, _a: bool, _p: bool) {}
        extern "C" fn on_vdisplay_pref(_ctx: *mut c_void, _token: u64, _p: *const c_char) {}
        extern "C" fn on_audio_state(_ctx: *mut c_void, _token: u64, _a: *const c_char) {}
        extern "C" fn on_route_changed(_ctx: *mut c_void, _token: u64, _r: bool) {}
        extern "C" fn on_video_frame(_ctx: *mut c_void, _token: u64, _c: i32, _k: bool, _w: i32, _h: i32, _u: i64, _d: *const u8, _l: usize) {}

        let dir = std::env::temp_dir().join(format!("rc-ios-init-reentrant-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_c = CString::new(dir.to_string_lossy().as_ref()).unwrap();
        let name_c = CString::new("TestiPad").unwrap();
        let cbs = RcCallbacks {
            ctx: std::ptr::null_mut(),
            on_devices_updated,
            on_session_state,
            on_stream_info,
            on_monitors,
            on_windows,
            on_app_icon,
            on_window_thumb,
            on_stats,
            on_hint,
            on_notice,
            on_cursor_shape,
            on_cursor_use,
            on_cursor_hidden,
            on_cursor_meta,
            on_cursor_pos,
            on_vdriver_status,
            on_vdisplay_error,
            on_privacy_screen_state,
            on_vdisplay_pref,
            on_audio_state,
            on_route_changed,
            on_video_frame,
            on_audio_pcm: None,
            on_clipboard: None,
            on_host_mac: None,
            on_file_pending: None,
            on_file_transfers_updated: None,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let err_ptr = unsafe { rc_init(dir_c.as_ptr(), name_c.as_ptr(), cbs) };
            let err = unsafe { CStr::from_ptr(err_ptr) }.to_string_lossy().into_owned();
            unsafe { rc_string_free(err_ptr) };
            let _ = tx.send(err);
        });
        let err = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("rc_init timed out on reentrant scan");
        assert!(err.is_empty(), "unexpected init error: {err}");
        assert!(CALLBACK_RAN.load(Ordering::SeqCst));
        assert!(get_engine().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
