// C interface of the Rust controller engine (crates/rc-ios). Keep in sync with crates/rc-ios/src/lib.rs.
//
// Strings passed in are NUL-terminated UTF-8, borrowed for the call only.
// Strings and buffers handed to callbacks are valid only during the callback.
// Strings returned by rc_* functions must be released with rc_string_free.
// Callbacks generally run on engine threads, except initial notices and initial device
// snapshots emitted after rc_init publishes the engine (safe for reentrant rc_trigger_scan
// and control calls, not recursive rc_init).

#ifndef RC_CORE_H
#define RC_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct RcCallbacks {
    void *ctx;
    void (*on_devices_updated)(void *ctx, const char *devices_json);
    void (*on_session_state)(void *ctx, uint64_t session_token, const char *state, const char *message);
    void (*on_stream_info)(void *ctx, uint64_t session_token, int32_t width, int32_t height, const char *encoder, int32_t fps, int32_t max_kbps);
    void (*on_monitors)(void *ctx, uint64_t session_token, const char *monitors_json, int32_t current_index);
    void (*on_windows)(void *ctx, uint64_t session_token, const char *windows_json);
    void (*on_app_icon)(void *ctx, uint64_t session_token, const char *app_key, const uint8_t *png, size_t len);
    void (*on_window_thumb)(void *ctx, uint64_t session_token, uint64_t hwnd, const uint8_t *png, size_t len);
    void (*on_stats)(void *ctx, uint64_t session_token, int32_t fps, int32_t kbps, int32_t rtt_ms, const char *path_kind);
    void (*on_hint)(void *ctx, uint64_t session_token, int32_t code, const char *message);
    void (*on_notice)(void *ctx, uint64_t session_token, const char *message);
    /// Premultiplied RGBA8888, width * height * 4 bytes. disp_w x disp_h is the size the host draws the
    /// cursor at (larger than the bitmap on high-DPI monitors); hot_x, hot_y are in bitmap pixels.
    void (*on_cursor_shape)(void *ctx, uint64_t session_token, int32_t id, int32_t width, int32_t height, int32_t disp_w, int32_t disp_h,
                            int32_t hot_x, int32_t hot_y, const uint8_t *rgba, size_t len);
    void (*on_cursor_use)(void *ctx, uint64_t session_token, int32_t id);
    void (*on_cursor_hidden)(void *ctx, uint64_t session_token);
    void (*on_cursor_meta)(void *ctx, uint64_t session_token, int32_t kind);
    /// Cursor coordinates are normalized to 0..65535 across the streamed monitor.
    void (*on_cursor_pos)(void *ctx, uint64_t session_token, bool visible, int32_t x, int32_t y);
    void (*on_vdriver_status)(void *ctx, uint64_t session_token, int32_t status, const char *error);
    void (*on_vdisplay_error)(void *ctx, uint64_t session_token, const char *message);
    void (*on_privacy_screen_state)(void *ctx, uint64_t session_token, bool on, const char *error, bool allowed, bool physical);
    void (*on_vdisplay_pref)(void *ctx, uint64_t session_token, const char *pref_json);
    void (*on_audio_state)(void *ctx, uint64_t session_token, const char *audio_json);
    void (*on_route_changed)(void *ctx, uint64_t session_token, bool relay_only);
    /// codec: 0 = H.264, 1 = HEVC. data is one Annex B access unit.
    void (*on_video_frame)(void *ctx, uint64_t session_token, int32_t codec, bool key, int32_t width, int32_t height, int64_t host_us,
                           const uint8_t *data, size_t len);
    /// Optional. Interleaved signed PCM16, frames * channels samples, borrowed for the call.
    void (*on_audio_pcm)(void *ctx, uint64_t session_token, uint32_t sample_rate, uint8_t channels, const int16_t *pcm, size_t frames);
    /// Optional. Remote clipboard payload from host (format: 1 = UTF-8 text, 2 = PNG image), borrowed for the call.
    void (*on_clipboard)(void *ctx, uint64_t session_token, uint8_t format, const uint8_t *data, size_t len);
    /// Optional. With every stream info: whether the host is a Mac (it maps PC Ctrl to Command,
    /// Win to Control, Alt to Option), so the app shows its Mac controls.
    void (*on_host_mac)(void *ctx, uint64_t session_token, bool mac);
    void (*on_file_pending)(void *ctx, const char *json);
    void (*on_file_transfers_updated)(void *ctx, const char *json);
} RcCallbacks;

#ifdef __cplusplus
static_assert(sizeof(RcCallbacks) == 28 * sizeof(void *), "Unexpected RcCallbacks layout");
#else
_Static_assert(sizeof(RcCallbacks) == 28 * sizeof(void *), "Unexpected RcCallbacks layout");
#endif

void rc_string_free(char *s);

/// Returns "" on success, otherwise the error text.
char *rc_init(const char *files_dir, const char *device_name, RcCallbacks callbacks);
void rc_set_broadcasts(const char *csv);
/// Current LAN interface IPv4 addresses and prefix lengths, comma-separated (e.g. 192.168.1.10/24).
void rc_set_local_subnets(const char *csv);
void rc_set_device_name(const char *name);
void rc_set_language(const char *lang);
bool rc_accept_files(const char *json);
bool rc_decline_files(const char *json);
bool rc_send_files(const char *json);
bool rc_engine_send_text(const char *json);
bool rc_pull_files(const char *json);
/// Sets this device's hardware form factor (3 = phone, 4 = tablet).
void rc_set_self_form(int32_t form);
/// Sets or clears a local display alias for peer id_hex.
void rc_rename_device(const char *id_hex, const char *alias);
void rc_trigger_scan(void);
/// Sets the primary self-hosted relay by one of its URLs; "" clears it (best relay per connection).
void rc_set_primary_relay(const char *url);
/// Removes a self-hosted relay by one of its URLs (from `own_relays[].url`).
void rc_remove_own_relay(const char *url);
/// The default network changed; call debounced.
void rc_network_changed(void);
/// The app came to the foreground: redial now, resume the picture with a key frame.
void rc_on_foreground(void);
/// The app went to the background: the host pauses the picture; the session ends after 3 minutes.
void rc_on_background(void);
/// Read-only network check; blocks a few seconds, never call it on the main thread.
/// net_info_json: {transport, has_vpn, has_internet, local_v4[], local_v6[], device_model,
/// android_version (the OS version), app_version}. platform: "iOS" or "iPadOS".
/// Returns JSON {ok, level, summary, elapsed_ms, checks:[{id, level, title, value, detail}], plain_text}.
char *rc_diagnose_network(const char *net_info_json, const char *platform);
/// Returns JSON {"ok":bool,"kind":str,"message":str,"device_id":str|null}.
char *rc_paste_code(const char *text);
/// Returns "" on success, otherwise the error text.
/// screen_w/screen_h are physical pixels; screen_hz is the screen's refresh-rate limit.
/// watch_windows: 0 off, 1 list and icons, 2 list, icons and thumbnails.
/// display_override: NULL for the saved preference, or a nonempty ID with a nonzero session token.
char *rc_connect(const char *id_hex, int32_t fit_w, int32_t fit_h, int32_t fps, bool relay_only,
                 int32_t screen_w, int32_t screen_h, int32_t screen_hz, uint8_t watch_windows,
                 uint64_t session_token, const char *display_override);
/// Confirms a presented picture from the requested initial display and releases the input gate.
bool rc_confirm_initial_display(uint64_t session_token);
void rc_set_relay_only(bool relay_only);
void rc_disconnect(void);
void rc_select_monitor(int32_t index);
/// Window updates: 0 off, 1 list and icons, 2 list, icons and thumbnails (default).
void rc_set_watch_windows(uint8_t mode);
/// App-wide opt-in gate for receiving audio (default false); does not overwrite per-host preferences.
void rc_set_audio_enabled(bool enabled);
void rc_set_audio_device_rate(int32_t rate_hz);
void rc_toggle_audio_enabled(void);
void rc_set_audio_volume(int32_t volume, bool commit);
void rc_set_host_audio_volume(int32_t volume, bool commit);
void rc_toggle_host_audio_mute(void);
void rc_set_audio_options(bool lossless, int32_t channels);
/// hwnd 0 returns to the entire desktop.
void rc_focus_window(uint64_t hwnd);
/// One-shot raise on the matching session; its monitor reports do not update the saved display.
void rc_focus_window_for_preview(uint64_t session_token, uint64_t hwnd);
/// Resume normal preference tracking after a same-capture raise has been confirmed.
void rc_finish_live_preview_focus(uint64_t session_token);
void rc_create_virtual_display(const char *id_hex, bool follow_controller, int32_t width, int32_t height,
                               int32_t hz, bool mark_has_auto, bool is_auto_kind);
void rc_close_virtual_display(const char *id);
void rc_install_virtual_display_driver(void);
void rc_set_privacy_screen(bool on);
void rc_set_auto_privacy(const char *id_hex, bool on);
void rc_set_privacy_overlay(const char *id_hex, bool overlay);
void rc_request_keyframe(void);
void rc_set_quality(int32_t fit_w, int32_t fit_h, int32_t short_side, int32_t fps, int32_t kbps, bool yuv444,
                    bool auto_fps);

/// x, y: 0..65535 across the streamed monitor.
void rc_send_mouse_move(int32_t x, int32_t y);
void rc_send_mouse_delta(int32_t dx, int32_t dy);
/// button: 0 left, 1 right, 2 middle, 3/4 side.
void rc_send_mouse_button(int32_t button, bool down);
void rc_send_pen(int32_t phase, int32_t x, int32_t y, int32_t pressure, int32_t tilt_x, int32_t tilt_y, int32_t flags);
/// delta: 120 per notch, positive = up (or right when horizontal).
void rc_send_wheel(int32_t delta, bool horizontal);
/// scan: PC set 1 scan code, 0xE0xx for extended keys.
void rc_send_key(int32_t scan, bool down);
void rc_send_text(const char *text);
void rc_release_all(void);
/// Sends local clipboard data to the host (format: 1 = UTF-8 text, 2 = PNG image).
void rc_send_clipboard(uint8_t format, const uint8_t *data, size_t len);

void rc_remember_device(const char *id_hex);
void rc_forget_device(const char *id_hex);
void rc_agree_remember(const char *id_hex);
void rc_refuse_remember(const char *id_hex);
void rc_cancel_remember(const char *id_hex);
void rc_retry_device(const char *id_hex);

#ifdef __cplusplus
}
#endif

#endif
