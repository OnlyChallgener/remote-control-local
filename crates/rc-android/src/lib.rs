//! JNI entrypoints for the Android controller app (`com.rc.android.nativebridge.RcNative`).

use std::{
    cell::RefCell,
    net::Ipv4Addr,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, RwLock, Weak, atomic::{AtomicU64, Ordering}},
};

use jni::{
    JNIEnv, JavaVM,
    objects::{GlobalRef, JClass, JMethodID, JObject, JString, JValue},
    signature::{Primitive, ReturnType},
    sys::{jboolean, jfloat, jint, jlong, jstring},
};

use rc_mobile::{
    doctor,
    engine::{self, Engine},
};
use rc_viewer::session::{Callback, KeyOutputReceipt};
use std::collections::VecDeque;

static NEXT_KEY_TICKET: AtomicU64 = AtomicU64::new(1);

// Global IDs never repeat across ViewModel replacement. Keep the bounded lookup on the
// exact Java binding, not the engine/session singleton: an old callback cannot consume
// an equal (epoch, frame) after reconnect or deliver a key to a replacement reader.
#[derive(Default)]
struct KeyTickets<T>(VecDeque<(u64, u64, T)>);

impl<T> KeyTickets<T> {
    fn issue(&mut self, token: u64, value: T) -> u64 {
        let id = NEXT_KEY_TICKET.fetch_add(1, Ordering::Relaxed);
        if self.0.len() == 16 { self.0.pop_front(); }
        self.0.push_back((id, token, value));
        id
    }
    fn take(&mut self, token: u64, id: u64) -> Option<T> {
        let i = self.0.iter().position(|&(k, t, _)| k == id && t == token)?;
        self.0.remove(i).map(|(_, _, v)| v)
    }
}

#[cfg(test)]
mod key_ticket_tests {
    use super::KeyTickets;

    #[test]
    fn tickets_are_binding_scoped_session_checked_bounded_and_consumed_once() {
        let mut first = KeyTickets::default();
        let mut next = KeyTickets::default();
        let old = first.issue(7, 101);
        let new = next.issue(7, 102);
        assert_eq!(next.take(7, old), None);
        assert_eq!(next.take(8, new), None);
        assert_eq!(next.take(7, new), Some(102));
        assert_eq!(next.take(7, new), None);
        for i in 0..17 { first.issue(7, i); }
        assert_eq!(first.0.len(), 16);
        assert_eq!(first.take(7, old), None);
    }
}

static ENGINE: OnceLock<Mutex<Option<Arc<Engine>>>> = OnceLock::new();

fn engine_slot() -> &'static Mutex<Option<Arc<Engine>>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

fn get_engine() -> Option<Arc<Engine>> {
    engine_slot().lock().unwrap().clone()
}

/// One for the process: a recreated ViewModel only swaps the object it calls.
static CALLBACK: OnceLock<Arc<JniCallback>> = OnceLock::new();

struct JniCallback {
    vm: JavaVM,
    generation: AtomicU64,
    binding: RwLock<Arc<Binding>>,
}

struct Binding {
    obj: GlobalRef,
    // IDs are valid while this class remains loaded, including across a concurrent rebind.
    _class: GlobalRef,
    video: JMethodID,
    key_video: Option<JMethodID>,
    tickets: Mutex<KeyTickets<KeyOutputReceipt>>,
    pcm: JMethodID,
    cursor: JMethodID,
    stats: JMethodID,
}

impl Binding {
    fn new(env: &mut JNIEnv<'_>, obj: JObject<'_>) -> jni::errors::Result<Self> {
        let class = env.get_object_class(&obj)?;
        // Preserve old Android callbacks. Only silence NoSuchMethodError for this
        // optional capability; other pending VM exceptions must still abort binding.
        let key_video = match env.get_method_id(&class, "onKeyVideoFrame", "(JIIIJLjava/nio/ByteBuffer;J)V") {
            Ok(method) => Some(method),
            Err(e) => {
                let exception = env.exception_occurred()?;
                if exception.is_null() { return Err(e); }
                env.exception_clear()?;
                if !env.is_instance_of(&exception, "java/lang/NoSuchMethodError")? {
                    env.throw(exception)?;
                    return Err(e);
                }
                None
            }
        };
        Ok(Self {
            key_video,
            tickets: Mutex::new(KeyTickets(VecDeque::new())),
            video: env.get_method_id(&class, "onVideoFrame", "(JIZIIJLjava/nio/ByteBuffer;)V")?,
            pcm: env.get_method_id(&class, "onAudioPcm", "(JIILjava/nio/ByteBuffer;)V")?,
            cursor: env.get_method_id(&class, "onCursorPos", "(JZII)V")?,
            stats: env.get_method_id(&class, "onStats", "(JIIILjava/lang/String;)V")?,
            _class: env.new_global_ref(class)?,
            obj: env.new_global_ref(obj)?,
        })
    }
}

thread_local! {
    static LOCAL_BINDING: RefCell<(u64, Weak<Binding>)> = const { RefCell::new((0, Weak::new())) };
}

impl JniCallback {
    fn file_event(&self, method: &str, json: &str) {
        self.with_env(|env, obj| {
            if let Ok(value) = env.new_string(json) {
                let _ = env.call_method(obj, method, "(Ljava/lang/String;)V", &[JValue::Object(&value)]);
            }
        });
    }

    fn with_env<F: FnOnce(&mut JNIEnv<'_>, &JObject<'_>)>(&self, f: F) {
        self.with_binding(|env, b| f(env, b.obj.as_obj()));
    }

    fn with_binding<F: FnOnce(&mut JNIEnv<'_>, &Binding)>(&self, f: F) {
        // Stays attached until the thread exits: attaching and detaching on every
        // callback is a full ART thread registration, ~200 times a second while
        // video and audio play.
        let Ok(mut env) = self.vm.attach_current_thread_as_daemon() else {
            return;
        };
        let binding = LOCAL_BINDING.with(|cache| {
            let mut cache = cache.borrow_mut();
            if cache.0 == self.generation.load(Ordering::Acquire)
                && let Some(b) = cache.1.upgrade()
            {
                return b;
            }
            let b = self.binding.read().unwrap();
            *cache = (self.generation.load(Ordering::Relaxed), Arc::downgrade(&b));
            Arc::clone(&b)
        });
        // The thread never returns to Java, so the callback's local references
        // are freed with this frame instead.
        let _ = env.with_local_frame(16, |env| -> jni::errors::Result<()> {
            f(env, &binding);
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_describe();
                let _ = env.exception_clear();
            }
            Ok(())
        });
    }
}

impl Callback for JniCallback {
    fn on_file_pending(&self, json: &str) {
        self.file_event(rc_mobile::files::PENDING_CALLBACK, json);
    }

    fn on_file_transfers_updated(&self, json: &str) {
        self.file_event(rc_mobile::files::TRANSFERS_CALLBACK, json);
    }

    fn on_devices_updated(&self, devices_json: &str) {
        self.with_env(|env, obj| {
            if let Ok(js) = env.new_string(devices_json) {
                let _ = env.call_method(
                    obj,
                    "onDevicesUpdated",
                    "(Ljava/lang/String;)V",
                    &[JValue::Object(&js)],
                );
            }
        });
    }

    fn on_session_state(&self, token: u64, state: &str, message: &str) {
        self.with_env(|env, obj| {
            if let (Ok(s), Ok(m)) = (env.new_string(state), env.new_string(message)) {
                let _ = env.call_method(
                    obj,
                    "onSessionState",
                    "(JLjava/lang/String;Ljava/lang/String;)V",
                    &[JValue::Long(token as jlong), JValue::Object(&s), JValue::Object(&m)],
                );
            }
        });
    }

    fn on_stream_info(&self, token: u64, width: i32, height: i32, encoder: &str, fps: i32, max_kbps: i32) {
        self.with_env(|env, obj| {
            if let Ok(enc) = env.new_string(encoder) {
                let _ = env.call_method(
                    obj,
                    "onStreamInfo",
                    "(JIILjava/lang/String;II)V",
                    &[
                        JValue::Long(token as jlong),
                        JValue::Int(width),
                        JValue::Int(height),
                        JValue::Object(&enc),
                        JValue::Int(fps),
                        JValue::Int(max_kbps),
                    ],
                );
            }
        });
    }

    fn on_monitors(&self, token: u64, monitors_json: &str, current_index: i32) {
        self.with_env(|env, obj| {
            if let Ok(js) = env.new_string(monitors_json) {
                let _ = env.call_method(
                    obj,
                    "onMonitors",
                    "(JLjava/lang/String;I)V",
                    &[
                        JValue::Long(token as jlong),
                        JValue::Object(&js),
                        JValue::Int(current_index),
                    ],
                );
            }
        });
    }

    fn on_windows(&self, token: u64, windows_json: &str) {
        self.with_env(|env, obj| {
            if let Ok(js) = env.new_string(windows_json) {
                let _ = env.call_method(
                    obj,
                    "onWindows",
                    "(JLjava/lang/String;)V",
                    &[JValue::Long(token as jlong), JValue::Object(&js)],
                );
            }
        });
    }

    fn on_app_icon(&self, token: u64, app_key: &str, png: &[u8]) {
        self.with_env(|env, obj| {
            if let (Ok(k), Ok(arr)) = (env.new_string(app_key), env.byte_array_from_slice(png)) {
                let _ = env.call_method(
                    obj,
                    "onAppIcon",
                    "(JLjava/lang/String;[B)V",
                    &[JValue::Long(token as jlong), JValue::Object(&k), JValue::Object(&arr)],
                );
            }
        });
    }

    fn on_window_thumb(&self, token: u64, hwnd: u64, png: &[u8]) {
        self.with_env(|env, obj| {
            if let Ok(arr) = env.byte_array_from_slice(png) {
                let _ = env.call_method(
                    obj,
                    "onWindowThumb",
                    "(JJ[B)V",
                    &[
                        JValue::Long(token as jlong),
                        JValue::Long(hwnd as i64),
                        JValue::Object(&arr),
                    ],
                );
            }
        });
    }

    fn on_stats(&self, token: u64, fps: i32, kbps: i32, rtt_ms: i32, path_kind: &str) {
        self.with_binding(|env, b| {
            if let Ok(pk) = env.new_string(path_kind) {
                // SAFETY: Binding::new resolved this exact signature on b.obj's class.
                let _ = unsafe { env.call_method_unchecked(
                    b.obj.as_obj(), b.stats, ReturnType::Primitive(Primitive::Void),
                    &[
                        JValue::Long(token as jlong),
                        JValue::Int(fps),
                        JValue::Int(kbps),
                        JValue::Int(rtt_ms),
                        JValue::Object(&pk),
                    ].map(|v| v.as_jni()),
                ) };
            }
        });
    }

    fn on_hint(&self, token: u64, code: i32, message: &str) {
        self.with_env(|env, obj| {
            if let Ok(msg) = env.new_string(message) {
                let _ = env.call_method(
                    obj,
                    "onHint",
                    "(JILjava/lang/String;)V",
                    &[
                        JValue::Long(token as jlong),
                        JValue::Int(code),
                        JValue::Object(&msg),
                    ],
                );
            }
        });
    }

    fn on_notice(&self, token: u64, message: &str) {
        self.with_env(|env, obj| {
            if let Ok(msg) = env.new_string(message) {
                let _ = env.call_method(
                    obj,
                    "onNotice",
                    "(JLjava/lang/String;)V",
                    &[JValue::Long(token as jlong), JValue::Object(&msg)],
                );
            }
        });
    }

    fn on_cursor_shape(
        &self,
        token: u64,
        id: i32,
        width: i32,
        height: i32,
        disp_w: i32,
        disp_h: i32,
        hot_x: i32,
        hot_y: i32,
        rgba: &[u8],
    ) {
        self.with_env(|env, obj| {
            if let Ok(arr) = env.byte_array_from_slice(rgba) {
                let _ = env.call_method(
                    obj,
                    "onCursorShape",
                    "(JIIIIIII[B)V",
                    &[
                        JValue::Long(token as jlong),
                        JValue::Int(id),
                        JValue::Int(width),
                        JValue::Int(height),
                        JValue::Int(disp_w),
                        JValue::Int(disp_h),
                        JValue::Int(hot_x),
                        JValue::Int(hot_y),
                        JValue::Object(&arr),
                    ],
                );
            }
        });
    }

    fn on_cursor_use(&self, token: u64, id: i32) {
        self.with_env(|env, obj| {
            let _ = env.call_method(
                obj,
                "onCursorUse",
                "(JI)V",
                &[JValue::Long(token as jlong), JValue::Int(id)],
            );
        });
    }

    fn on_cursor_hidden(&self, token: u64) {
        self.with_env(|env, obj| {
            let _ = env.call_method(
                obj,
                "onCursorHidden",
                "(J)V",
                &[JValue::Long(token as jlong)],
            );
        });
    }

    fn on_cursor_meta(&self, token: u64, kind: i32) {
        self.with_env(|env, obj| {
            let _ = env.call_method(
                obj,
                "onCursorMeta",
                "(JI)V",
                &[JValue::Long(token as jlong), JValue::Int(kind)],
            );
        });
    }

    fn on_cursor_pos(&self, token: u64, visible: bool, x: i32, y: i32) {
        self.with_binding(|env, b| {
            // SAFETY: Binding::new resolved this exact signature on b.obj's class.
            let _ = unsafe { env.call_method_unchecked(
                b.obj.as_obj(), b.cursor, ReturnType::Primitive(Primitive::Void),
                &[
                    JValue::Long(token as jlong),
                    JValue::Bool(if visible { 1 } else { 0 }),
                    JValue::Int(x),
                    JValue::Int(y),
                ].map(|v| v.as_jni()),
            ) };
        });
    }

    fn on_ime_target(&self, token: u64, seq: u32, field: u32) {
        self.with_env(|env, obj| {
            if let Err(err) = env.call_method(obj, "onImeTarget", "(JJJ)V", &[
                JValue::Long(token as jlong), JValue::Long(seq.into()), JValue::Long(field.into()),
            ]) {
                eprintln!("onImeTarget callback failed: {err}");
            }
        });
    }

    fn on_touch_capability(&self, token: u64, supported: bool) {
        self.with_env(|env, obj| {
            let _ = env.call_method(obj, "onTouchCapability", "(JZ)V",
                &[JValue::Long(token as jlong), JValue::Bool(supported.into())]);
        });
    }

    fn on_host_mac(&self, token: u64, mac: bool) {
        self.with_env(|env, obj| {
            let _ = env.call_method(obj, "onHostMac", "(JZ)V",
                &[JValue::Long(token as jlong), JValue::Bool(mac.into())]);
        });
    }

    fn on_relative_mouse(&self, token: u64, active: bool) {
        self.with_env(|env, obj| {
            let _ = env.call_method(
                obj,
                "onRelativeMouse",
                "(JZ)V",
                &[JValue::Long(token as jlong), JValue::Bool(if active { 1 } else { 0 })],
            );
        });
    }

    fn on_vdriver_status(&self, token: u64, status: i32, error: &str) {
        self.with_env(|env, obj| {
            if let Ok(err) = env.new_string(error) {
                let _ = env.call_method(
                    obj,
                    "onVdriverStatus",
                    "(JILjava/lang/String;)V",
                    &[
                        JValue::Long(token as jlong),
                        JValue::Int(status),
                        JValue::Object(&err),
                    ],
                );
            }
        });
    }

    fn on_gamepad_rumble(&self, token: u64, slot: i32, large_motor: i32, small_motor: i32) {
        self.with_env(|env, obj| {
            let _ = env.call_method(
                obj,
                "onGamepadRumble",
                "(JIII)V",
                &[
                    JValue::Long(token as jlong),
                    JValue::Int(slot),
                    JValue::Int(large_motor),
                    JValue::Int(small_motor),
                ],
            );
        });
    }

    fn on_gamepad_driver_status(&self, token: u64, status: i32, error: &str) {
        self.with_env(|env, obj| {
            if let Ok(err) = env.new_string(error) {
                let _ = env.call_method(
                    obj,
                    "onGamepadDriverStatus",
                    "(JILjava/lang/String;)V",
                    &[
                        JValue::Long(token as jlong),
                        JValue::Int(status),
                        JValue::Object(&err),
                    ],
                );
            }
        });
    }

    fn on_vdisplay_error(&self, token: u64, message: &str) {
        self.with_env(|env, obj| {
            if let Ok(msg) = env.new_string(message) {
                let _ = env.call_method(
                    obj,
                    "onVdisplayError",
                    "(JLjava/lang/String;)V",
                    &[JValue::Long(token as jlong), JValue::Object(&msg)],
                );
            }
        });
    }

    fn on_privacy_screen_state(&self, token: u64, on: bool, error: &str, allowed: bool, physical: bool) {
        self.with_env(|env, obj| {
            if let Ok(err) = env.new_string(error) {
                let _ = env.call_method(
                    obj,
                    "onPrivacyScreenState",
                    "(JZLjava/lang/String;ZZ)V",
                    &[
                        JValue::Long(token as jlong),
                        JValue::Bool(if on { 1 } else { 0 }),
                        JValue::Object(&err),
                        JValue::Bool(if allowed { 1 } else { 0 }),
                        JValue::Bool(if physical { 1 } else { 0 }),
                    ],
                );
            }
        });
    }

    fn on_lock_state(&self, token: u64, locked: bool, can_unlock: bool) {
        self.with_env(|env, obj| {
            let _ = env.call_method(
                obj,
                "onLockState",
                "(JZZ)V",
                &[
                    JValue::Long(token as jlong),
                    JValue::Bool(if locked { 1 } else { 0 }),
                    JValue::Bool(if can_unlock { 1 } else { 0 }),
                ],
            );
        });
    }

    fn on_unlock_result(&self, token: u64, ok: bool, reason: u8) {
        self.with_env(|env, obj| {
            let _ = env.call_method(
                obj,
                "onUnlockResult",
                "(JZI)V",
                &[
                    JValue::Long(token as jlong),
                    JValue::Bool(if ok { 1 } else { 0 }),
                    JValue::Int(reason as jint),
                ],
            );
        });
    }

    fn on_vdisplay_pref(&self, token: u64, pref_json: &str) {
        self.with_env(|env, obj| {
            if let Ok(js) = env.new_string(pref_json) {
                let _ = env.call_method(
                    obj,
                    "onVdisplayPref",
                    "(JLjava/lang/String;)V",
                    &[JValue::Long(token as jlong), JValue::Object(&js)],
                );
            }
        });
    }

    fn on_audio_state(&self, token: u64, audio_json: &str) {
        self.with_env(|env, obj| {
            if let Ok(js) = env.new_string(audio_json) {
                let _ = env.call_method(
                    obj,
                    "onAudioState",
                    "(JLjava/lang/String;)V",
                    &[JValue::Long(token as jlong), JValue::Object(&js)],
                );
            }
        });
    }

    fn on_clipboard(&self, token: u64, format: u8, data: &[u8]) {
        if !android_clipboard_size(format, data.len()) { return; }
        self.with_env(|env, obj| {
            if let Ok(bytes) = env.byte_array_from_slice(data) {
                let _ = env.call_method(obj, "onClipboard", "(JI[B)V", &[
                    JValue::Long(token as jlong), JValue::Int(i32::from(format)), JValue::Object(&bytes),
                ]);
            }
        });
    }

    fn on_audio_pcm(&self, token: u64, sample_rate: i32, channels: i32, pcm16: &[u8]) {
        self.with_binding(|env, b| {
            // SAFETY: Kotlin only reads this slice, synchronously, before the callback returns.
            if let Ok(arr) = unsafe { env.new_direct_byte_buffer(pcm16.as_ptr() as *mut u8, pcm16.len()) } {
                // SAFETY: Binding::new resolved this exact signature on b.obj's class.
                let _ = unsafe { env.call_method_unchecked(
                    b.obj.as_obj(), b.pcm, ReturnType::Primitive(Primitive::Void),
                    &[
                        JValue::Long(token as jlong),
                        JValue::Int(sample_rate),
                        JValue::Int(channels),
                        JValue::Object(&arr),
                    ].map(|v| v.as_jni()),
                ) };
            }
        });
    }

    fn on_route_changed(&self, token: u64, relay_only: bool) {
        self.with_env(|env, obj| {
            let _ = env.call_method(
                obj,
                "onRouteChanged",
                "(JZ)V",
                &[
                    JValue::Long(token as jlong),
                    JValue::Bool(if relay_only { 1 } else { 0 }),
                ],
            );
        });
    }

    fn on_key_video_frame(&self, token: u64, codec: i32, w: i32, h: i32, host_us: i64, data: &[u8], receipt: KeyOutputReceipt) {
        // Covers failure to reach JNI, input saturation, decoder flush or no output.
        // A real success cancels the reader's deadline; the deadline itself never ACKs.
        receipt.watch_output();
        self.with_binding(|env, b| {
            // SAFETY: Kotlin synchronously copies the bytes before enqueuing decode.
            let Ok(arr) = (unsafe { env.new_direct_byte_buffer(data.as_ptr() as *mut u8, data.len()) }) else { return };
            if let Some(method) = b.key_video {
                let ticket = b.tickets.lock().unwrap().issue(token, receipt);
                // SAFETY: exact optional signature cached by Binding::new.
                let _ = unsafe { env.call_method_unchecked(b.obj.as_obj(), method, ReturnType::Primitive(Primitive::Void), &[
                    JValue::Long(token as jlong), JValue::Int(codec), JValue::Int(w), JValue::Int(h),
                    JValue::Long(host_us), JValue::Object(&arr), JValue::Long(ticket as jlong),
                ].map(|v| v.as_jni())) };
            } else {
                // Legacy Android ABI only: retain its historical synchronous contract.
                let sent = unsafe { env.call_method_unchecked(b.obj.as_obj(), b.video, ReturnType::Primitive(Primitive::Void), &[
                    JValue::Long(token as jlong), JValue::Int(codec), JValue::Bool(1), JValue::Int(w), JValue::Int(h),
                    JValue::Long(host_us), JValue::Object(&arr),
                ].map(|v| v.as_jni())) }.is_ok();
                if sent { receipt.decoded(); }
            }
        });
    }

    fn on_video_frame(
        &self,
        token: u64,
        codec: i32,
        key: bool,
        width: i32,
        height: i32,
        host_us: i64,
        data: &[u8],
    ) {
        self.with_binding(|env, b| {
            // SAFETY: Kotlin only reads this slice, synchronously, before the callback returns.
            if let Ok(arr) = unsafe { env.new_direct_byte_buffer(data.as_ptr() as *mut u8, data.len()) } {
                // SAFETY: Binding::new resolved this exact signature on b.obj's class.
                let _ = unsafe { env.call_method_unchecked(
                    b.obj.as_obj(), b.video, ReturnType::Primitive(Primitive::Void),
                    &[
                        JValue::Long(token as jlong),
                        JValue::Int(codec),
                        JValue::Bool(if key { 1 } else { 0 }),
                        JValue::Int(width),
                        JValue::Int(height),
                        JValue::Long(host_us),
                        JValue::Object(&arr),
                    ].map(|v| v.as_jni()),
                ) };
            }
        });
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeKeyOutput(
    _env: JNIEnv<'_>, _class: JClass<'_>, token: jlong, ticket: jlong,
) {
    let Some(cb) = CALLBACK.get() else { return };
    let b = cb.binding.read().unwrap();
    let receipt = b.tickets.lock().unwrap().take(token as u64, ticket as u64);
    if let Some(receipt) = receipt { receipt.decoded(); }
}

fn jstr(env: &mut JNIEnv<'_>, s: JString<'_>) -> String {
    env.get_string(&s)
        .map(|g| g.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn to_jstring(env: &mut JNIEnv<'_>, s: &str) -> jstring {
    env.new_string(s)
        .map(|js| js.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// Lets iroh read the system DNS servers (`LinkProperties.getDnsServers()`)
/// through the application context. Without it iroh has only its fallback
/// public resolvers, which some networks block or intercept: then no relay
/// host name resolves and the phone is on no relay at all. Once per process;
/// the context stays valid until the process exits (a leaked global ref).
fn install_dns_context(env: &mut JNIEnv<'_>, vm: &JavaVM, app_context: &JObject<'_>) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    #[cfg(target_os = "android")]
    ONCE.call_once(|| {
        let Ok(ctx) = env.new_global_ref(app_context) else {
            log::warn!("no global ref for the application context: system DNS unavailable");
            return;
        };
        let raw_ctx = ctx.as_obj().as_raw().cast::<std::ffi::c_void>();
        std::mem::forget(ctx);
        // SAFETY: the VM lives as long as the process, and the context is a
        // global ref that is never deleted.
        unsafe { iroh::dns::install_android_jni_context(vm.get_java_vm_pointer().cast(), raw_ctx) };
    });
    #[cfg(not(target_os = "android"))]
    let _ = (&ONCE, env, vm, app_context);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeInit(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    app_context: JObject<'_>,
    files_dir: JString<'_>,
    device_name: JString<'_>,
    callback: JObject<'_>,
) -> jstring {
    #[cfg(target_os = "android")]
    {
        // iroh's per-packet spans (poll_send, handle_message, tx) come
        // through at info and flood logcat: iroh keeps warnings only. The
        // app's own info lines (dials, refusals, closes) are rare.
        let (level, filter) = if cfg!(debug_assertions) {
            (log::LevelFilter::Info, "info,iroh=warn,iroh_relay=warn,noq_proto=warn,noq=warn")
        } else {
            (log::LevelFilter::Info, "warn,rc_android=info,rc_mobile=info,rc_viewer=info")
        };
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(level)
                .with_filter(android_logger::FilterBuilder::new().parse(filter).build())
                .with_tag("rc-android"),
        );
    }

    let dir = PathBuf::from(jstr(&mut env, files_dir));
    let name = jstr(&mut env, device_name);
    let Ok(vm) = env.get_java_vm() else {
        return to_jstring(&mut env, "failed to acquire JavaVM");
    };
    install_dns_context(&mut env, &vm, &app_context);
    let binding = match Binding::new(&mut env, callback) {
        Ok(b) => Arc::new(b),
        Err(_) if env.exception_check().unwrap_or(true) => return std::ptr::null_mut(),
        Err(e) => return to_jstring(&mut env, &format!("failed to bind callback: {e}")),
    };
    let cb = CALLBACK.get_or_init(|| Arc::new(JniCallback {
        vm, binding: RwLock::new(binding.clone()), generation: AtomicU64::new(0),
    }));
    {
        let mut slot = cb.binding.write().unwrap();
        *slot = binding;
        cb.generation.fetch_add(1, Ordering::Release);
    }

    let mut slot = engine_slot().lock().unwrap();
    if let Some(eng) = slot.clone() {
        drop(slot);
        eng.callback_replaced();
        return to_jstring(&mut env, "");
    }
    match Engine::start(dir, name, cb.clone()) {
        Ok(eng) => {
            *slot = Some(Arc::new(eng));
            to_jstring(&mut env, "")
        }
        Err(e) => to_jstring(&mut env, &format!("{e:#}")),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetBroadcasts(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    csv: JString<'_>,
) {
    let raw = jstr(&mut env, csv);
    let addrs: Vec<Ipv4Addr> = raw
        .split([',', ' '])
        .map(str::trim)
        .filter_map(|s| s.parse::<Ipv4Addr>().ok())
        .collect();
    if let Some(eng) = get_engine() {
        eng.set_broadcast_addrs(addrs);
    }
}

/// `csv`: the current network's IPv4 addresses as `a.b.c.d/prefix`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetLocalSubnets(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    csv: JString<'_>,
) {
    let raw = jstr(&mut env, csv);
    if let Some(eng) = get_engine() {
        eng.set_local_subnets(&raw);
    }
}

fn file_operation(env: &mut JNIEnv<'_>, json: JString<'_>, op: rc_mobile::files::Operation) -> jboolean {
    let json = jstr(env, json);
    let Some(eng) = get_engine() else { return 0 };
    if let Err(_err) = eng.file_operation(op, &json) {
        #[cfg(target_os = "android")]
        log::warn!("file_operation {op:?} rejected: {_err}");
        return 0;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeAcceptFiles(
    mut env: JNIEnv<'_>, _cls: JClass<'_>, json: JString<'_>,
) -> jboolean {
    file_operation(&mut env, json, rc_mobile::files::Operation::AcceptFiles)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeDeclineFiles(
    mut env: JNIEnv<'_>, _cls: JClass<'_>, json: JString<'_>,
) -> jboolean {
    file_operation(&mut env, json, rc_mobile::files::Operation::DeclineFiles)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendFiles(
    mut env: JNIEnv<'_>, _cls: JClass<'_>, json: JString<'_>,
) -> jboolean {
    file_operation(&mut env, json, rc_mobile::files::Operation::SendFiles)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendFileText(
    mut env: JNIEnv<'_>, _cls: JClass<'_>, json: JString<'_>,
) -> jboolean {
    file_operation(&mut env, json, rc_mobile::files::Operation::SendText)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativePullFiles(
    mut env: JNIEnv<'_>, _cls: JClass<'_>, json: JString<'_>,
) -> jboolean {
    file_operation(&mut env, json, rc_mobile::files::Operation::PullFiles)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetDeviceName(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    name: JString<'_>,
) {
    let name = jstr(&mut env, name);
    if let Some(eng) = get_engine() {
        eng.set_device_name(&name);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetLanguage(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    lang: JString<'_>,
) {
    let lang = jstr(&mut env, lang);
    rc_proto::i18n::set_lang(&lang);
    if let Some(eng) = get_engine() {
        eng.set_language(&lang);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetSelfForm(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    form: jint,
) {
    if let Some(eng) = get_engine() {
        eng.set_self_form(form.clamp(0, u8::MAX as i32) as u8);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeRenameDevice(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
    alias: JString<'_>,
) {
    let id = jstr(&mut env, id_hex);
    let alias = jstr(&mut env, alias);
    if let Some(eng) = get_engine() {
        eng.rename_device(&id, &alias);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeTriggerScan(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.trigger_scan();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeDecodeRoom(
    mut env: JNIEnv<'_>, _cls: JClass<'_>, value: JString<'_>,
) -> jstring {
    let code = jstr(&mut env, value);
    let json = rc_mobile::easytier_plugin::decode_room(&code).ok()
        .and_then(|r| serde_json::to_string(&r).ok()).unwrap_or_default();
    to_jstring(&mut env, &json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetEasyTier(
    mut env: JNIEnv<'_>, _cls: JClass<'_>, value: JString<'_>,
) -> jboolean {
    let code = jstr(&mut env, value);
    get_engine().is_some_and(|e| e.set_easytier(&code).is_ok()) as jboolean
}

/// Sets the primary relay by one of its URLs; an empty string clears it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetPrimaryRelay(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    url: JString<'_>,
) {
    let url = jstr(&mut env, url);
    if let Some(eng) = get_engine() {
        eng.set_primary_relay(url.trim());
    }
}

/// The default network changed (from a debounced `ConnectivityManager` callback).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeNetworkChanged(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.network_changed();
    }
}

/// The app came to the foreground: redial now, skipping any backoff.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeOnForeground(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.on_foreground();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeOnBackground(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.on_background();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativePasteCode(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    text: JString<'_>,
) -> jstring {
    let code = jstr(&mut env, text);
    let res = match get_engine() {
        Some(eng) => eng.paste_code(&code),
        None => engine::PasteResult {
            ok: false,
            kind: "none".into(),
            message: rc_proto::i18n::tr("引擎尚未初始化", "Engine not initialized").into(),
            device_id: None,
        },
    };
    let json = serde_json::to_string(&res).unwrap_or_else(|_| r#"{"ok":false}"#.into());
    to_jstring(&mut env, &json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeConnect(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
    fit_w: jint,
    fit_h: jint,
    fps: jint,
    relay_only: jboolean,
    screen_w: jint,
    screen_h: jint,
    screen_hz: jint,
    session_token: jlong,
) -> jstring {
    let id = jstr(&mut env, id_hex);
    let res = match get_engine() {
        Some(eng) => eng.connect_with_watch_windows_token(
            &id,
            fit_w.clamp(0, u16::MAX as i32) as u16,
            fit_h.clamp(0, u16::MAX as i32) as u16,
            fps.clamp(0, 120) as u8,
            relay_only != 0,
            screen_w.clamp(0, u16::MAX as i32) as u16,
            screen_h.clamp(0, u16::MAX as i32) as u16,
            screen_hz.clamp(0, u16::MAX as i32) as u16,
            rc_proto::proto::WIN_WATCH_FULL,
            session_token as u64,
        ),
        None => Err(anyhow::anyhow!("{}", rc_proto::i18n::tr("引擎尚未初始化", "Engine not initialized"))),
    };
    match res {
        Ok(()) => to_jstring(&mut env, ""),
        Err(e) => to_jstring(&mut env, &format!("{e:#}")),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetHevcSupported(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    supported: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.set_hevc_supported(supported != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeFallbackToH264(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    session_token: jlong,
) -> jboolean {
    get_engine().is_some_and(|eng| eng.fallback_to_h264(session_token as u64)) as jboolean
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetRelayOnly(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    relay_only: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.set_relay_only(relay_only != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeDisconnect(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.disconnect();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetAudioDeviceRate(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    rate_hz: jint,
) {
    if let Some(eng) = get_engine() {
        eng.set_audio_device_rate(rate_hz);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeToggleAudioEnabled(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.toggle_audio_enabled();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetAudioVolume(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    volume: jint,
    commit: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.set_audio_volume(volume, commit != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetAudioOptions(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    lossless: jboolean,
    channels: jint,
) {
    if let Some(eng) = get_engine() {
        eng.set_audio_options(lossless != 0, channels);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetHostAudioVolume(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    volume: jint,
    commit: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.set_host_audio_volume(volume, commit != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeToggleHostAudioMute(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.toggle_host_audio_mute();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetMonitorDpi(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id: JString<'_>,
    dpi: jint,
) {
    if let (Some(eng), Ok(dpi)) = (get_engine(), u16::try_from(dpi)) {
        eng.set_monitor_dpi(jstr(&mut env, id), dpi);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetRememberMonitorDpi(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
    session_token: jlong,
    enabled: jboolean,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.set_remember_monitor_dpi(&id, session_token as u64, enabled != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSelectMonitor(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    index: jint,
) {
    if let Some(eng) = get_engine() {
        eng.select_monitor(index.clamp(0, 255) as u8);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeFocusWindow(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    hwnd: jlong,
) {
    if let Some(eng) = get_engine() {
        eng.focus_window(hwnd as u64);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeMoveWindowToMonitor(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    hwnd: jlong,
    monitor: jint,
) {
    if let Some(eng) = get_engine() {
        eng.move_window_to_monitor(hwnd as u64, monitor.clamp(0, 255) as u8);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendText(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    text: JString<'_>,
) {
    let s = jstr(&mut env, text);
    if !s.is_empty()
        && let Some(eng) = get_engine()
    {
        eng.send_text(&s);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendUnlock(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    secret: JString<'_>,
    is_pin: jboolean,
    auto: jboolean,
) {
    let s = jstr(&mut env, secret);
    if !s.is_empty()
        && let Some(eng) = get_engine()
    {
        eng.send_unlock(s, is_pin != 0, auto != 0);
    }
}

// Match ClipboardPayload's tighter Android Binder/bitmap budget before allocating JNI arrays.
fn android_clipboard_size(format: u8, len: usize) -> bool {
    match format {
        rc_mobile::clipboard::FORMAT_TEXT => (1..=256 << 10).contains(&len),
        rc_mobile::clipboard::FORMAT_PNG => (1..=16 << 20).contains(&len),
        _ => false,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendClipboard(
    env: JNIEnv<'_>, _cls: JClass<'_>, format: jint, data: jni::objects::JByteArray<'_>,
) {
    let (Ok(format), Ok(len)) = (u8::try_from(format), env.get_array_length(&data)) else { return };
    if !android_clipboard_size(format, len as usize) { return; }
    if let (Some(eng), Ok(bytes)) = (get_engine(), env.convert_byte_array(data)) {
        eng.send_clipboard(format, bytes);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeRequestKeyframe(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.request_keyframe();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetWatchWindows(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    mode: jint,
) {
    if let Some(eng) = get_engine() {
        eng.set_watch_windows(mode.clamp(0, 2) as u8);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetQuality(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    fit_w: jint,
    fit_h: jint,
    short_side: jint,
    fps: jint,
    kbps: jint,
    yuv444: jboolean,
    auto_fps: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.set_quality(
            fit_w.clamp(0, u16::MAX as i32) as u16,
            fit_h.clamp(0, u16::MAX as i32) as u16,
            short_side.clamp(0, u16::MAX as i32) as u16,
            fps.clamp(0, u8::MAX as i32) as u8,
            kbps.max(0) as u32,
            yuv444 != 0,
            auto_fps != 0,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendMouseMove(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    x: jint,
    y: jint,
) {
    if let Some(eng) = get_engine() {
        eng.send_mouse_move(x.clamp(0, 65535) as u16, y.clamp(0, 65535) as u16);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendMouseButton(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    button: jint,
    down: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.send_mouse_button(button.clamp(0, 4) as u8, down != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeImeTapUp(
    _env: JNIEnv<'_>, _cls: JClass<'_>, token: jlong, seq: jlong,
) {
    if let (Some(eng), Ok(seq)) = (get_engine(), u32::try_from(seq)) {
        eng.ime_tap_up(token as u64, seq);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeImeProbe(
    _env: JNIEnv<'_>, _cls: JClass<'_>, session_id: jlong, seq: jint, x: jfloat, y: jfloat,
) {
    if let (Some(eng), Ok(seq)) = (get_engine(), u32::try_from(seq)) {
        eng.ime_probe(session_id as u64, seq, x, y);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendTouchFrame(
    env: JNIEnv<'_>, _cls: JClass<'_>, words: jni::objects::JIntArray<'_>,
) {
    use rc_proto::proto::{MAX_TOUCH_CONTACTS, TouchContact, TouchFrame};
    let Ok(len) = env.get_array_length(&words) else { return };
    let mut buf = [0i32; MAX_TOUCH_CONTACTS * 4];
    let Some(words_buf) = buf.get_mut(..len as usize) else { return };
    if words_buf.len() % 4 != 0 || env.get_int_array_region(&words, 0, words_buf).is_err() { return; }
    let mut contacts = Vec::with_capacity(words_buf.len() / 4);
    for v in words_buf.chunks_exact(4) {
        let (Ok(id), Ok(raw_phase), Ok(x), Ok(y)) =
            (u8::try_from(v[0]), u8::try_from(v[1]), u16::try_from(v[2]), u16::try_from(v[3])) else { return };
        let Ok(phase) = raw_phase.try_into() else { return };
        contacts.push(TouchContact { id, phase, x, y });
    }
    if let (Ok(frame), Some(eng)) = (TouchFrame::new(contacts), get_engine()) {
        eng.send_touch_frame(frame);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendPen(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    phase: jint,
    x: jint,
    y: jint,
    pressure: jint,
    tilt_x: jint,
    tilt_y: jint,
    flags: jint,
) {
    if let Some(eng) = get_engine() {
        eng.send_pen(
            phase.clamp(0, 4) as u8,
            x.clamp(0, 65535) as u16,
            y.clamp(0, 65535) as u16,
            pressure.clamp(0, 1024) as u16,
            tilt_x.clamp(-90, 90) as i8,
            tilt_y.clamp(-90, 90) as i8,
            flags.clamp(0, 255) as u8,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendMouseDelta(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    dx: jint,
    dy: jint,
) {
    if let Some(eng) = get_engine() {
        eng.send_mouse_delta(
            dx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            dy.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeCreateVirtualDisplay(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
    follow_controller: jboolean,
    width: jint,
    height: jint,
    hz: jint,
    mark_has_auto: jboolean,
    is_auto_kind: jboolean,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.create_virtual_display(
            &id,
            follow_controller != 0,
            width.clamp(0, u16::MAX as i32) as u16,
            height.clamp(0, u16::MAX as i32) as u16,
            hz.clamp(0, u16::MAX as i32) as u16,
            mark_has_auto != 0,
            is_auto_kind != 0,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeCloseVirtualDisplay(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id: JString<'_>,
) {
    let id = jstr(&mut env, id);
    if let Some(eng) = get_engine() {
        eng.close_virtual_display(&id);
    }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendGamepadState(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    slot: jint,
    active_mask: jint,
    buttons: jint,
    lt: jint,
    rt: jint,
    lx: jint,
    ly: jint,
    rx: jint,
    ry: jint,
) {
    if let Some(eng) = get_engine() {
        eng.send_gamepad_state(rc_proto::proto::GamepadState {
            slot: slot.clamp(0, 3) as u8,
            active_mask: active_mask.clamp(0, 0x0F) as u8,
            buttons: buttons.clamp(0, u16::MAX as i32) as u16,
            lt: lt.clamp(0, u8::MAX as i32) as u8,
            rt: rt.clamp(0, u8::MAX as i32) as u8,
            lx: lx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            ly: ly.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            rx: rx.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            ry: ry.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
        });
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeInstallVirtualDisplayDriver(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.install_virtual_display_driver();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeInstallGamepadDriver(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.install_gamepad_driver();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetPrivacyScreen(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    on: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.set_privacy_screen(on != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetAutoPrivacy(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
    session_token: jlong,
    on: jboolean,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.set_session_auto_privacy(&id, session_token as u64, on != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetPrivacyOverlay(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
    session_token: jlong,
    overlay: jboolean,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.set_session_privacy_overlay(&id, session_token as u64, overlay != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSetLockOnDisconnect(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
    session_token: jlong,
    on: jboolean,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.set_lock_on_disconnect(&id, session_token as u64, on != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendLockOnDisconnect(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
    session_token: jlong,
    on: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.send_lock_on_disconnect(&jstr(&mut env, id_hex), session_token as u64, on != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendWheel(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    delta: jint,
    horizontal: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.send_wheel(
            delta.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            horizontal != 0,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeSendKey(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
    scan: jint,
    down: jboolean,
) {
    if let Some(eng) = get_engine() {
        eng.send_key(scan.clamp(0, 0xFFFF) as u16, down != 0);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeReleaseAll(
    _env: JNIEnv<'_>,
    _cls: JClass<'_>,
) {
    if let Some(eng) = get_engine() {
        eng.send_release_all();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeRememberDevice(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.remember_device(&id);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeForgetDevice(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.forget_device(&id);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeAgreeRemember(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.agree_remember(&id);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeRefuseRemember(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.refuse_remember(&id);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeCancelRemember(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.cancel_remember(&id);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeRetryDevice(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    id_hex: JString<'_>,
) {
    let id = jstr(&mut env, id_hex);
    if let Some(eng) = get_engine() {
        eng.retry_device(&id);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rc_android_nativebridge_RcNative_nativeDiagnoseNetwork(
    mut env: JNIEnv<'_>,
    _cls: JClass<'_>,
    net_info_json: JString<'_>,
) -> jstring {
    let raw = jstr(&mut env, net_info_json);
    let info: doctor::AndroidNetInfo = serde_json::from_str(&raw).unwrap_or_default();
    let report = match get_engine() {
        Some(eng) => eng.diagnose_network(info),
        None => doctor::DoctorReport {
            ok: false,
            level: doctor::Level::Error,
            summary: rc_proto::i18n::tr("引擎尚未初始化", "Engine not initialized").into(),
            elapsed_ms: 0,
            checks: Vec::new(),
            plain_text: rc_proto::i18n::tr(
                "Remote Control Android 网络检测失败：引擎尚未初始化\n",
                "Remote Control Android network check failed: engine not initialized\n",
            ).into(),
        },
    };
    let json = serde_json::to_string(&report).unwrap_or_else(|_| {
        format!(
            r#"{{"ok":false,"level":"error","summary":"{}","elapsed_ms":0,"checks":[],"plain_text":""}}"#,
            rc_proto::i18n::tr("序列化失败", "Serialization failed")
        )
    });
    to_jstring(&mut env, &json)
}

// Packaging-time marker; exporting the symbol keeps its data alive through release LTO/strip.
#[cfg(rc_local_build)]
#[unsafe(no_mangle)]
pub extern "C" fn rc_local_jni_build_marker() -> *const u8 {
    concat!("rc-local-jni:", env!("RC_APP_VERSION"), ":", env!("RC_LOCAL_BUILD_SERIAL"), "\0").as_ptr()
}
