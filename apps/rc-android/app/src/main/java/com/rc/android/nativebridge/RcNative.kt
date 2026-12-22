package com.rc.android.nativebridge

interface NativeCallback {
    fun onDevicesUpdated(devicesJson: String)
    fun onClipboard(sessionToken: Long, format: Int, data: ByteArray) {}
    fun onFilePending(json: String) {}
    fun onFileTransfersUpdated(json: String) {}
    fun onSessionState(sessionToken: Long, state: String, message: String)
    fun onStreamInfo(sessionToken: Long, width: Int, height: Int, encoder: String, fps: Int, maxKbps: Int)
    fun onMonitors(sessionToken: Long, monitorsJson: String, currentIndex: Int)
    fun onWindows(sessionToken: Long, windowsJson: String)
    fun onAppIcon(sessionToken: Long, appKey: String, pngBytes: ByteArray)
    fun onWindowThumb(sessionToken: Long, hwnd: Long, pngBytes: ByteArray)
    fun onStats(sessionToken: Long, fps: Int, kbps: Int, rttMs: Int, pathKind: String)
    fun onHint(sessionToken: Long, code: Int, message: String)
    fun onNotice(sessionToken: Long, message: String)
    fun onCursorShape(
        sessionToken: Long,
        id: Int,
        width: Int,
        height: Int,
        dispWidth: Int,
        dispHeight: Int,
        hotX: Int,
        hotY: Int,
        rgba: ByteArray,
    )
    fun onCursorUse(sessionToken: Long, id: Int)
    fun onCursorHidden(sessionToken: Long)
    fun onCursorMeta(sessionToken: Long, kind: Int)
    fun onCursorPos(sessionToken: Long, visible: Boolean, x: Int, y: Int)
    fun onImeTarget(sessionToken: Long, seq: Long, field: Long)
    fun onRelativeMouse(sessionToken: Long, active: Boolean)
    fun onTouchCapability(sessionToken: Long, supported: Boolean)
    /** The host is a Mac: the session shows the Mac keyboard, shortcuts and controls. */
    fun onHostMac(sessionToken: Long, mac: Boolean)
    fun onVdriverStatus(sessionToken: Long, status: Int, error: String)
    fun onVdisplayError(sessionToken: Long, message: String)
    fun onGamepadRumble(sessionToken: Long, slot: Int, largeMotor: Int, smallMotor: Int)
    fun onGamepadDriverStatus(sessionToken: Long, status: Int, error: String)
    fun onPrivacyScreenState(sessionToken: Long, on: Boolean, error: String, allowed: Boolean, physical: Boolean)
    fun onLockState(sessionToken: Long, locked: Boolean, canUnlock: Boolean) {}
    fun onUnlockResult(sessionToken: Long, ok: Boolean, reason: Int) {}
    fun onVdisplayPref(sessionToken: Long, prefJson: String)
    fun onRouteChanged(sessionToken: Long, relayOnly: Boolean)
    /** Borrowed native memory: read only, never retain after returning. */
    fun onVideoFrame(sessionToken: Long, codec: Int, key: Boolean, width: Int, height: Int, hostUs: Long, data: java.nio.ByteBuffer)
    fun onAudioState(sessionToken: Long, audioJson: String)
    /** Borrowed native memory: read only, never retain after returning. */
    fun onAudioPcm(sessionToken: Long, sampleRate: Int, channels: Int, pcm16: java.nio.ByteBuffer)
}

object RcNative {
    init {
        System.loadLibrary("rc_android")
    }

    /** [appContext]: the application context; iroh reads the system DNS servers through it. */
    external fun nativeInit(appContext: android.content.Context, filesDir: String, deviceName: String, callback: NativeCallback): String
    external fun nativeSetBroadcasts(csv: String)
    /** [csv]: the current network's IPv4 addresses as "a.b.c.d/prefix" (which LAN addresses are reachable). */
    external fun nativeSetLocalSubnets(csv: String)
    external fun nativeSetDeviceName(name: String)
    external fun nativeSetLanguage(lang: String)
    external fun nativeSendFiles(json: String): Boolean
    external fun nativeSendFileText(json: String): Boolean
    external fun nativePullFiles(json: String): Boolean
    external fun nativeAcceptFiles(json: String): Boolean
    external fun nativeDeclineFiles(json: String): Boolean
    /** Hardware form factor: 3 = phone, 4 = tablet. */
    external fun nativeSetSelfForm(form: Int)
    /** Sets or clears a local display alias for peer [idHex]. Blank restores the peer's own name. */
    external fun nativeRenameDevice(idHex: String, alias: String)
    external fun nativeTriggerScan()
    external fun nativeNetworkChanged()
    /** Sets the primary relay by URL; "" clears it (each connection picks the best relay). */
    external fun nativeDecodeRoom(code: String): String
    external fun nativeSetEasyTier(code: String): Boolean
    external fun nativeSetPrimaryRelay(url: String)
    external fun nativeOnForeground()
    external fun nativeOnBackground()
    external fun nativePasteCode(text: String): String
    // Optional output-aware callbacks are detected on the actual VM object, not required
    // on legacy NativeCallback implementations. This method is never used with zero tickets.
    external fun nativeKeyOutput(sessionToken: Long, ticket: Long)
    external fun nativeSetHevcSupported(supported: Boolean)
    external fun nativeFallbackToH264(sessionToken: Long): Boolean
    external fun nativeConnect(
        idHex: String,
        fitW: Int,
        fitH: Int,
        fps: Int,
        relayOnly: Boolean,
        screenW: Int,
        screenH: Int,
        screenHz: Int,
        sessionToken: Long,
    ): String
    external fun nativeSetRelayOnly(relayOnly: Boolean)
    external fun nativeDisconnect()
    external fun nativeSelectMonitor(index: Int)
    external fun nativeSetMonitorDpi(monitorId: String, dpiPercent: Int)
    external fun nativeSetRememberMonitorDpi(idHex: String, sessionToken: Long, enabled: Boolean)
    external fun nativeFocusWindow(hwnd: Long)
    external fun nativeMoveWindowToMonitor(hwnd: Long, monitor: Int)
    external fun nativeCreateVirtualDisplay(
        idHex: String,
        followController: Boolean,
        width: Int,
        height: Int,
        hz: Int,
        markHasAuto: Boolean,
        isAutoKind: Boolean,
    )
    external fun nativeCloseVirtualDisplay(id: String)
    external fun nativeInstallVirtualDisplayDriver()
    external fun nativeInstallGamepadDriver()
    external fun nativeSetPrivacyScreen(on: Boolean)
    external fun nativeSetAutoPrivacy(idHex: String, sessionToken: Long, on: Boolean)
    external fun nativeSetPrivacyOverlay(idHex: String, sessionToken: Long, overlay: Boolean)
    external fun nativeSetLockOnDisconnect(idHex: String, sessionToken: Long, on: Boolean)
    external fun nativeSendLockOnDisconnect(idHex: String, sessionToken: Long, on: Boolean)
    const val WIN_WATCH_OFF = 0
    const val WIN_WATCH_LIST = 1
    const val WIN_WATCH_FULL = 2

    external fun nativeRequestKeyframe()
    external fun nativeSetWatchWindows(mode: Int)
    external fun nativeSetQuality(
        fitW: Int,
        fitH: Int,
        shortSide: Int,
        fps: Int,
        kbps: Int,
        yuv444: Boolean,
        autoFps: Boolean,
    )
    external fun nativeSendMouseMove(x: Int, y: Int)
    external fun nativeSendMouseDelta(dx: Int, dy: Int)
    external fun nativeImeTapUp(token: Long, seq: Long)
    external fun nativeImeProbe(sessionId: Long, seq: Int, x: Float, y: Float)
    external fun nativeSendMouseButton(button: Int, down: Boolean)
    external fun nativeSendTouchFrame(words: IntArray)
    external fun nativeSendPen(
        phase: Int,
        x: Int,
        y: Int,
        pressure: Int,
        tiltX: Int,
        tiltY: Int,
        flags: Int,
    )
    external fun nativeSendGamepadState(
        slot: Int,
        activeMask: Int,
        buttons: Int,
        lt: Int,
        rt: Int,
        lx: Int,
        ly: Int,
        rx: Int,
        ry: Int,
    )
    external fun nativeSendWheel(delta: Int, horizontal: Boolean)
    external fun nativeSendKey(scan: Int, down: Boolean)
    external fun nativeSendUnlock(secret: String, isPin: Boolean, auto: Boolean)
    external fun nativeSendClipboard(format: Int, data: ByteArray)
    external fun nativeSendText(text: String)
    external fun nativeReleaseAll()
    external fun nativeRememberDevice(idHex: String)
    external fun nativeForgetDevice(idHex: String)
    external fun nativeAgreeRemember(idHex: String)
    external fun nativeRefuseRemember(idHex: String)
    external fun nativeCancelRemember(idHex: String)
    external fun nativeRetryDevice(idHex: String)
    external fun nativeDiagnoseNetwork(netInfoJson: String): String
    external fun nativeSetAudioDeviceRate(rateHz: Int)
    external fun nativeToggleAudioEnabled()
    external fun nativeSetAudioVolume(volume: Int, commit: Boolean)
    external fun nativeSetAudioOptions(lossless: Boolean, channels: Int)
    external fun nativeSetHostAudioVolume(volume: Int, commit: Boolean)
    external fun nativeToggleHostAudioMute()
}
