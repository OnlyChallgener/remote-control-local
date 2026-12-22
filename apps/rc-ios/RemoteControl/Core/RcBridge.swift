import Foundation
import RcCore
import UIKit

/// Thin Swift wrapper over the Rust engine's C API. Callbacks arrive on engine threads; video
/// frames go straight to the video pipeline, everything else hops to the main actor.
final class RcBridge {
    static let shared = RcBridge()

    let video = VideoPipeline()
    typealias AudioPCMHandler = (UInt64, UInt32, UInt8, UnsafeBufferPointer<Int16>) -> Void
    private let audioLock = NSLock()
    private var audioHandler: AudioPCMHandler?
    /// Set once by the app model; read from engine threads.
    weak var model: AppModel?

    private init() {
        video.requestKeyframe = { rc_request_keyframe() }
    }

    // MARK: - Calls into the engine

    /// Returns an error text, or nil on success.
    func start(filesDir: String, deviceName: String) -> String? {
        var cb = RcCallbacks()
        cb.ctx = Unmanaged.passUnretained(self).toOpaque()
        cb.on_devices_updated = { ctx, json in
            let s = RcBridge.str(json)
            RcBridge.main(ctx) { $0.onDevicesUpdated(s) }
        }
        cb.on_file_pending = { ctx, json in
            let value = RcBridge.str(json)
            RcBridge.main(ctx) { FileTransfers.shared.receiveOffer(value, model: $0) }
        }
        cb.on_file_transfers_updated = { ctx, json in
            let value = RcBridge.str(json)
            RcBridge.main(ctx) { FileTransfers.shared.update(value, model: $0) }
        }
        cb.on_session_state = { ctx, token, state, message in
            let s = RcBridge.str(state), m = RcBridge.str(message)
            RcBridge.sessionMain(ctx, token: token) { $0.onSessionState(s, m) }
        }
        cb.on_stream_info = { ctx, token, w, h, encoder, fps, maxKbps in
            let e = RcBridge.str(encoder)
            RcBridge.sessionMain(ctx, token: token) { $0.onStreamInfo(width: Int(w), height: Int(h), encoder: e, fps: Int(fps), maxKbps: Int(maxKbps)) }
        }
        cb.on_monitors = { ctx, token, json, current in
            let s = RcBridge.str(json)
            RcBridge.sessionMain(ctx, token: token) { $0.onMonitors(s, current: Int(current)) }
        }
        cb.on_windows = { ctx, token, json in
            let s = RcBridge.str(json)
            RcBridge.sessionMain(ctx, token: token) { $0.onWindows(s) }
        }
        cb.on_app_icon = { ctx, token, key, png, len in
            // Decode and normalize off the main queue; icons and thumbnails arrive in bursts.
            // UIImage(data:) only parses the header, so force the pixel decode here.
            guard let png, len > 0, let image = RcBridge.decodedImage(Data(bytes: png, count: len)) else { return }
            let dock = RcBridge.normalizedDockImage(from: image)
            let k = RcBridge.str(key)
            RcBridge.sessionMain(ctx, token: token) { $0.onAppIcon(k, image: image, dockImage: dock) }
        }
        cb.on_window_thumb = { ctx, token, hwnd, png, len in
            guard let png, len > 0, let image = RcBridge.decodedImage(Data(bytes: png, count: len)) else { return }
            RcBridge.sessionMain(ctx, token: token) { $0.onWindowThumb(hwnd, image: image) }
        }
        cb.on_stats = { ctx, token, fps, kbps, rtt, pathKind in
            let p = RcBridge.str(pathKind)
            RcBridge.sessionMain(ctx, token: token) { $0.onStats(fps: Int(fps), kbps: Int(kbps), rttMs: Int(rtt), pathKind: p) }
        }
        cb.on_hint = { ctx, token, code, message in
            let m = RcBridge.str(message)
            RcBridge.sessionMain(ctx, token: token) { $0.onHint(code: Int(code), message: m) }
        }
        cb.on_notice = { ctx, token, message in
            let m = RcBridge.str(message)
            if token == 0 {
                RcBridge.main(ctx) { $0.showToast(m) }
            } else {
                RcBridge.sessionMain(ctx, token: token) { $0.showToast(m) }
            }
        }
        cb.on_cursor_shape = { ctx, token, id, w, h, dw, dh, hx, hy, rgba, len in
            guard let glyph = CursorGlyph.make(
                width: Int(w),
                height: Int(h),
                displayWidth: Int(dw),
                displayHeight: Int(dh),
                hotX: Int(hx),
                hotY: Int(hy),
                rgba: rgba,
                len: len
            ) else { return }
            RcBridge.sessionMain(ctx, token: token) { $0.onCursorShape(id: Int(id), glyph: glyph) }
        }
        cb.on_cursor_use = { ctx, token, id in RcBridge.sessionMain(ctx, token: token) { $0.onCursorUse(Int(id)) } }
        cb.on_cursor_hidden = { ctx, token in RcBridge.sessionMain(ctx, token: token) { $0.onCursorHidden() } }
        // Unchanged values are not written: every @Published write redraws the session views.
        cb.on_cursor_meta = { ctx, token, kind in
            RcBridge.sessionMain(ctx, token: token) { m in if m.cursorMetaKind != Int(kind) { m.cursorMetaKind = Int(kind) } }
        }
        cb.on_cursor_pos = { ctx, token, visible, x, y in
            RcBridge.sessionMain(ctx, token: token) { $0.onCursorPos(visible: visible, x: Int(x), y: Int(y)) }
        }
        cb.on_vdriver_status = { ctx, token, status, error in
            let message = RcBridge.str(error)
            RcBridge.sessionMain(ctx, token: token) { $0.onVdriverStatus(Int(status), error: message) }
        }
        cb.on_vdisplay_error = { ctx, token, message in
            let s = RcBridge.str(message)
            RcBridge.sessionMain(ctx, token: token) { $0.onVdisplayError(s) }
        }
        cb.on_privacy_screen_state = { ctx, token, on, error, allowed, physical in
            let e = RcBridge.str(error)
            RcBridge.sessionMain(ctx, token: token) { $0.onPrivacyScreenState(on: on, error: e, allowed: allowed, physical: physical) }
        }
        cb.on_vdisplay_pref = { ctx, token, json in
            let s = RcBridge.str(json)
            RcBridge.sessionMain(ctx, token: token) { $0.onVdisplayPref(s) }
        }
        cb.on_audio_state = { ctx, token, json in
            let s = RcBridge.str(json)
            RcBridge.sessionMain(ctx, token: token) { $0.onAudioState(s) }
        }
        cb.on_route_changed = { ctx, token, relayOnly in RcBridge.sessionMain(ctx, token: token) { $0.onRouteChanged(relayOnly) } }
        cb.on_video_frame = { ctx, token, codec, key, w, h, _, data, len in
            guard let ctx, let data, len > 0 else { return }
            let bridge = Unmanaged<RcBridge>.fromOpaque(ctx).takeUnretainedValue()
            bridge.video.submit(
                hevc: codec == 1, key: key, width: Int(w), height: Int(h),
                data: Data(bytes: data, count: len), sessionToken: token
            )
        }
        cb.on_audio_pcm = { ctx, token, rate, channels, pcm, frames in
            guard let ctx, let pcm else { return }
            let bridge = Unmanaged<RcBridge>.fromOpaque(ctx).takeUnretainedValue()
            bridge.audioLock.lock()
            let handler = bridge.audioHandler
            bridge.audioLock.unlock()
            handler?(token, rate, channels, UnsafeBufferPointer(start: pcm, count: frames * Int(channels)))
        }
        cb.on_clipboard = { ctx, token, format, data, len in
            guard let data, len > 0 else { return }
            let payload = Data(bytes: data, count: len)
            RcBridge.sessionMain(ctx, token: token) { $0.onRemoteClipboard(format: format, data: payload) }
        }
        cb.on_host_mac = { ctx, token, mac in
            RcBridge.sessionMain(ctx, token: token) { $0.onHostMac(mac) }
        }
        let err = RcBridge.take(rc_init(filesDir, deviceName, cb))
        return err.isEmpty ? nil : err
    }

    func setLanTargets(_ csv: String) { rc_set_broadcasts(csv) }
    func setLocalSubnets(_ csv: String) { rc_set_local_subnets(csv) }
    func setDeviceName(_ name: String) { rc_set_device_name(name) }
    func setLanguage(_ lang: String) { rc_set_language(lang) }
    func acceptFiles(_ json: String) -> Bool { rc_accept_files(json) }
    func declineFiles(_ json: String) -> Bool { rc_decline_files(json) }
    func sendFiles(_ json: String) -> Bool { rc_send_files(json) }
    func sendText(_ json: String) -> Bool { rc_engine_send_text(json) }
    func pullFiles(_ json: String) -> Bool { rc_pull_files(json) }
    func setSelfForm(_ form: Int) { rc_set_self_form(Int32(clamping: form)) }
    func renameDevice(id: String, alias: String) { rc_rename_device(id, alias) }
    func triggerScan() { rc_trigger_scan() }
    func setPrimaryRelay(_ url: String) { rc_set_primary_relay(url) }
    func removeOwnRelay(_ url: String) { rc_remove_own_relay(url) }
    func networkChanged() { rc_network_changed() }
    func onForeground() { rc_on_foreground() }
    func onBackground() { rc_on_background() }

    /// Blocks a few seconds; call it off the main queue and off the input queue.
    func diagnoseNetwork(netInfoJson: String, platform: String) -> String {
        RcBridge.take(rc_diagnose_network(netInfoJson, platform))
    }

    func pasteCode(_ text: String) -> PasteResponse? {
        let json = RcBridge.take(rc_paste_code(text))
        return try? JSONDecoder().decode(PasteResponse.self, from: Data(json.utf8))
    }

    /// Returns an error text, or nil on success.
    func connect(id: String, fitW: Int, fitH: Int, fps: Int, relayOnly: Bool,
                 screenW: Int = 1920, screenH: Int = 1080, screenHz: Int = 60,
                 watchWindows: Int = 2, sessionToken: UInt64 = 0, displayOverride: String? = nil) -> String? {
        func open(_ display: UnsafePointer<CChar>?) -> String? {
            let err = RcBridge.take(rc_connect(
                id, Int32(clamping: fitW), Int32(clamping: fitH), Int32(clamping: fps), relayOnly,
                Int32(clamping: screenW), Int32(clamping: screenH), Int32(clamping: screenHz),
                UInt8(min(max(watchWindows, 0), 2)), sessionToken, display
            ))
            return err.isEmpty ? nil : err
        }
        if let displayOverride { return displayOverride.withCString { open($0) } }
        return open(nil)
    }

    func confirmInitialDisplay(sessionToken: UInt64) -> Bool {
        rc_confirm_initial_display(sessionToken)
    }

    func setRelayOnly(_ on: Bool) { rc_set_relay_only(on) }
    func disconnect() { rc_disconnect() }
    func selectMonitor(_ index: Int) { rc_select_monitor(Int32(clamping: index)) }
    func setWatchWindows(_ mode: Int) { rc_set_watch_windows(UInt8(min(max(mode, 0), 2))) }
    func requestKeyframe() { rc_request_keyframe() }
    func setAudioEnabled(_ enabled: Bool) { rc_set_audio_enabled(enabled) }
    func setAudioDeviceRate(_ rateHz: Int) { rc_set_audio_device_rate(Int32(clamping: rateHz)) }
    func toggleAudioEnabled() { rc_toggle_audio_enabled() }
    func setAudioVolume(_ volume: Int, commit: Bool) { rc_set_audio_volume(Int32(clamping: volume), commit) }
    func setHostAudioVolume(_ volume: Int, commit: Bool) { rc_set_host_audio_volume(Int32(clamping: volume), commit) }
    func toggleHostAudioMute() { rc_toggle_host_audio_mute() }
    func setAudioOptions(lossless: Bool, channels: Int) { rc_set_audio_options(lossless, Int32(clamping: channels)) }

    /// Runs on the audio thread. Copy samples before returning if playback is asynchronous.
    func setAudioPCMHandler(_ handler: AudioPCMHandler?) {
        audioLock.lock()
        audioHandler = handler
        audioLock.unlock()
    }

    /// `hwnd` 0 goes back to the whole desktop.
    func focusWindow(_ hwnd: UInt64) { rc_focus_window(hwnd) }

    func focusWindowForPreview(_ hwnd: UInt64, sessionToken: UInt64) {
        rc_focus_window_for_preview(sessionToken, hwnd)
    }

    func finishLivePreviewFocus(sessionToken: UInt64) {
        rc_finish_live_preview_focus(sessionToken)
    }

    func createVirtualDisplay(id: String, followController: Bool, width: Int, height: Int,
                              hz: Int, markHasAuto: Bool, isAutoKind: Bool) {
        rc_create_virtual_display(id, followController, Int32(clamping: width), Int32(clamping: height),
                                  Int32(clamping: hz), markHasAuto, isAutoKind)
    }

    func closeVirtualDisplay(_ id: String) { rc_close_virtual_display(id) }
    func installVirtualDisplayDriver() { rc_install_virtual_display_driver() }
    func setPrivacyScreen(_ on: Bool) { rc_set_privacy_screen(on) }
    func setAutoPrivacy(id: String, on: Bool) { rc_set_auto_privacy(id, on) }
    func setPrivacyOverlay(id: String, overlay: Bool) { rc_set_privacy_overlay(id, overlay) }

    func setQuality(fitW: Int, fitH: Int, shortSide: Int, fps: Int, kbps: Int, autoFps: Bool) {
        rc_set_quality(Int32(fitW), Int32(fitH), Int32(shortSide), Int32(fps), Int32(kbps), false, autoFps)
    }

    /// Normalized 0…1 position on the streamed monitor.
    func mouseMove(_ nx: CGFloat, _ ny: CGFloat) {
        rc_send_mouse_move(RcBridge.u16(nx), RcBridge.u16(ny))
    }

    func mouseDelta(_ dx: Int, _ dy: Int) { rc_send_mouse_delta(Int32(clamping: dx), Int32(clamping: dy)) }

    func mouseButton(_ button: Int, down: Bool) { rc_send_mouse_button(Int32(clamping: button), down) }

    /// phase：0 悬停、1 落笔、2 移动、3 抬笔、4 取消；悬停压力始终为零。
    func pen(phase: Int, _ nx: CGFloat, _ ny: CGFloat, pressure: CGFloat,
             tiltX: Int = 0, tiltY: Int = 0, flags: Int = 0) {
        let normalizedPressure = pressure.isFinite ? min(max(pressure, 0), 1) : 0
        let p = Int32((normalizedPressure * 1024).rounded())
        rc_send_pen(Int32(phase), RcBridge.u16(nx), RcBridge.u16(ny), p,
                    Int32(min(max(tiltX, -90), 90)), Int32(min(max(tiltY, -90), 90)), Int32(flags))
    }

    func wheel(_ delta: Int, horizontal: Bool) { rc_send_wheel(Int32(delta), horizontal) }
    func key(_ scan: Int, down: Bool) { rc_send_key(Int32(scan), down) }
    func text(_ s: String) { if !s.isEmpty { rc_send_text(s) } }
    func releaseAll() { rc_release_all() }

    /// Sends a local clipboard payload (`format`: 1 = UTF-8 text, 2 = PNG image).
    func sendClipboard(format: UInt8, data: Data) {
        guard !data.isEmpty else { return }
        data.withUnsafeBytes { raw in
            guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return }
            rc_send_clipboard(format, base, raw.count)
        }
    }

    func remember(_ id: String) { rc_remember_device(id) }
    func forget(_ id: String) { rc_forget_device(id) }
    func agreeRemember(_ id: String) { rc_agree_remember(id) }
    func refuseRemember(_ id: String) { rc_refuse_remember(id) }
    func cancelRemember(_ id: String) { rc_cancel_remember(id) }
    func retry(_ id: String) { rc_retry_device(id) }

    // MARK: - Helpers

    private static func u16(_ v: CGFloat) -> Int32 {
        guard v.isFinite else { return 0 }
        return Int32((min(max(v, 0), 1) * 65535).rounded())
    }

    fileprivate static func str(_ p: UnsafePointer<CChar>?) -> String {
        guard let p else { return "" }
        return String(cString: p)
    }

    /// Copies and frees a string returned by the engine.
    private static func take(_ p: UnsafeMutablePointer<CChar>?) -> String {
        guard let p else { return "" }
        defer { rc_string_free(p) }
        return String(cString: p)
    }

    /// Runs `body` on the main queue, where the app model lives.
    fileprivate static func main(_ ctx: UnsafeMutableRawPointer?, _ body: @escaping (AppModel) -> Void) {
        guard let ctx else { return }
        let bridge = Unmanaged<RcBridge>.fromOpaque(ctx).takeUnretainedValue()
        DispatchQueue.main.async {
            if let m = bridge.model { body(m) }
        }
    }

    /// Runs `body` on the main queue only while `token` is still the current active session.
    fileprivate static func sessionMain(_ ctx: UnsafeMutableRawPointer?, token: UInt64, _ body: @escaping (AppModel) -> Void) {
        guard let ctx, token != 0 else { return }
        let bridge = Unmanaged<RcBridge>.fromOpaque(ctx).takeUnretainedValue()
        DispatchQueue.main.async {
            guard let m = bridge.model, m.matchesSessionToken(token) else { return }
            body(m)
        }
    }

    /// A PNG decoded to pixels now, on the calling thread (falls back to the lazy image).
    static func decodedImage(_ data: Data) -> UIImage? {
        guard let image = UIImage(data: data) else { return nil }
        return image.preparingForDisplay() ?? image
    }

    /// Normalizes a decoded Windows app icon into a 128×128 macOS-style dock tile on the calling thread.
    static func normalizedDockImage(from image: UIImage) -> UIImage {
        guard let cg = image.cgImage,
              let normCG = DockIconNormalizer.normalize(cg) else {
            return image
        }
        let wrapped = UIImage(cgImage: normCG, scale: 2.0, orientation: .up)
        return wrapped.preparingForDisplay() ?? wrapped
    }
}
