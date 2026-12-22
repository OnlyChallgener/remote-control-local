# Rust resolves the JNI entry points and callback names at runtime.
-keep class com.rc.android.nativebridge.RcNative { native <methods>; }
-keep interface com.rc.android.nativebridge.NativeCallback { <methods>; }
-keepclassmembers class * implements com.rc.android.nativebridge.NativeCallback {
    public void onDevicesUpdated(java.lang.String);
    public void onClipboard(long, int, byte[]);
    public void onFilePending(java.lang.String);
    public void onFileTransfersUpdated(java.lang.String);
    public void onSessionState(long, java.lang.String, java.lang.String);
    public void onStreamInfo(long, int, int, java.lang.String, int, int);
    public void onMonitors(long, java.lang.String, int);
    public void onWindows(long, java.lang.String);
    public void onAppIcon(long, java.lang.String, byte[]);
    public void onWindowThumb(long, long, byte[]);
    public void onStats(long, int, int, int, java.lang.String);
    public void onHint(long, int, java.lang.String);
    public void onNotice(long, java.lang.String);
    public void onCursorShape(long, int, int, int, int, int, int, int, byte[]);
    public void onCursorUse(long, int);
    public void onCursorHidden(long);
    public void onCursorMeta(long, int);
    public void onCursorPos(long, boolean, int, int);
    public void onImeTarget(long, long, long);
    public void onRelativeMouse(long, boolean);
    public void onTouchCapability(long, boolean);
    public void onHostMac(long, boolean);
    public void onVdriverStatus(long, int, java.lang.String);
    public void onVdisplayError(long, java.lang.String);
    public void onGamepadRumble(long, int, int, int);
    public void onGamepadDriverStatus(long, int, java.lang.String);
    public void onPrivacyScreenState(long, boolean, java.lang.String, boolean, boolean);
    public void onVdisplayPref(long, java.lang.String);
    public void onRouteChanged(long, boolean);
    public void onKeyVideoFrame(long, int, int, int, long, java.nio.ByteBuffer, long);
    public void onVideoFrame(long, int, boolean, int, int, long, java.nio.ByteBuffer);
    public void onAudioState(long, java.lang.String);
    public void onAudioPcm(long, int, int, java.nio.ByteBuffer);
}

-assumenosideeffects class android.util.Log {
    public static int v(java.lang.String, java.lang.String);
    public static int v(java.lang.String, java.lang.String, java.lang.Throwable);
    public static int d(java.lang.String, java.lang.String);
    public static int d(java.lang.String, java.lang.String, java.lang.Throwable);
}
