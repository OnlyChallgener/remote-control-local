# Android Controller Guide

<p><a href="android.md">简体中文</a> · <strong>English</strong></p>

Control a Windows, macOS, or Linux computer from an Android phone or tablet (automatically switches to Mac keymaps and shortcuts when connected to a Mac). The phone is controller-only and cannot be controlled.

- Install: download the latest `remote-control.apk` (~7.4 MB) from [GitHub Releases](https://github.com/Peteroooooooo/remote-control/releases/latest) or [CNB](https://cnb.cool/peteroooooooo/remote-control/-/releases). Requires Android 10+ on 64-bit ARM (arm64).
- Update: gear icon (top right) → **Check for Updates**. The app only checks when you tap it and never shows prompts on its own. Some systems (e.g. ColorOS) show risk warnings and ask for the lock-screen password during install; that is system behavior.
- Appearance & Language: gear icon → **Appearance & Language** supports **System / Light / Dark** themes and **System / 中文 / English** UI.

> [!IMPORTANT]
> **Version Compatibility**: Major releases are **not guaranteed to stay compatible with older versions**. When updating across major versions, please **update all Windows / macOS / Linux desktops, Android / iOS devices, and self-hosted `rc-relay` servers together** to avoid connection failures or mid-session disconnects.

---

## 1. Connecting

- **Same LAN**: PCs appear under **Available PCs** automatically. Tap one to connect; the PC asks for permission.
- **Across networks (paste or QR scan)**: on the PC, click **Copy Connection Code** or the split QR button to display a QR code / copy a share image. On the phone tap **+** to paste an `rc1…` code, or **scan the QR code offline (`zxing-cpp`, no Google Play Services required) / pick a QR image from your gallery** (long-press **+** to open the scanner directly).
- **Self-hosted relay**: tap **+** and paste or scan an `rcr1…` relay code to join the relay group; connecting to a new PC still requires a connection code or LAN discovery plus approval. With multiple relays configured, the app automatically picks the best one by RTT and loss; you can also choose an optional **Primary Relay** in Settings (automatically fails over if the primary degrades and switches back after 30 s stable; combining a primary relay with **Relay only** pins traffic to that relay for testing).
- **Cancel while waiting**: pressing Back once while waiting for approval on the PC cancels immediately and dismisses the prompt on the PC.
- **Remember**: tap **Remember** on a device card; once the PC agrees, both sides keep each other. From then on, tap to connect whenever the PC is online (also with the lobby window closed, if the background service is installed). The `···` button on a card re-checks the connection or forgets the device.
- **Device name**: gear → **Device Name**. This is the name the PC shows for this phone; leave it empty to use the phone model.

## 2. After connecting

You land on the PC's home page (**Liquid Glass PC Hub**): the top bar shows the PC name, connection route & latency (`Direct / Relay · ms`), and a multi-display switcher (with a `+` button to add a virtual display), with a live desktop preview, running window cards, and a macOS-style app Dock below.

- Tap the desktop preview to control the whole desktop full screen.
- Tap a window card or Dock app icon once to bring it to the front in the preview; tap it again (or double-tap) to open it full screen.
- The system back gesture returns from full screen to the home page. On the home page, back once more shows a hint; swipe again to disconnect and return to the PC list.
- **Background keep-alive**: while connected, a foreground notification (with a **Disconnect** action when expanded) keeps the session alive when you switch to another app while the PC pauses video. Returning within 3 minutes resumes immediately without reconnecting; staying away for more than 3 minutes disconnects cleanly. On the device list there is no notification and no background redialing.

<p align="center">
  <img src="../images/android-hub-en.png" width="760" alt="Android PC Hub" />
</p>

## 3. Floating full-screen capsule

Long-press and drag the capsule to dock it along screen edges; tap to expand quick controls:

| Button | Action |
|---|---|
| ← | Back to the PC Hub |
| Trackpad / Touch | Switch between Trackpad mode and Direct-touch mode (below) |
| `1.0×` | Current zoom; appears when zoomed, tap to reset |
| ⌨ | Toggle the floating keyboard & shortcut bar without forcing the phone IME open (draft input / `Aa` direct typing / full PC keyboard) |
| ⟳ | Rotate between landscape and portrait |
| 🎮 | Toggle the on-screen virtual gamepad (layout & haptics configurable in Control Center) |
| `…` | Control Center: connection stats, quality, Displays & **Privacy Screen** (**My Devices** only, with auto-enable on connect), audio, keyboard customizer, gamepad settings, and **User Guide** |

## 4. Trackpad mode

The phone screen works like a laptop trackpad and moves a mouse cursor. Best for precise clicks and dragging windows.

| Gesture | Result |
|---|---|
| One-finger slide | Move the cursor (stops immediately on lift, no inertial glide) |
| One-finger tap | Left click |
| Double-tap and lift (two quick taps) | Left double-click (e.g. maximize a title bar, open a file) |
| Tap, then immediately press and drag | Left-button drag (move windows, drag files, select regions — without triggering a double-click) |
| One-finger hold then lift | Right click (dedicated to right-click, never drags) |
| Two-finger tap | Right click |
| Two-finger parallel slide (vertical / horizontal, even when zoomed) | Scroll the PC page (with smooth inertial fling) |
| Two-finger spread / pinch | Zoom the local canvas (with subtle viewport framing while zooming) |
| Three-finger tap | Show / hide the floating keyboard bar |

- **Bottom-right scroll wheel**: a hollow click-wheel ring handles one-handed vertical and horizontal scrolling—tap for one notch, hold for continuous scroll—without conflicting with two-finger zoom.
- **Bottom-left pan wheel (when zoomed in)**: pushing it pans the zoomed viewport while the cursor stays anchored on screen, making small buttons easy to hit.

## 5. Direct-touch mode

Your finger lands exactly where it touches on the PC screen, with **one consistent rule at every zoom level**: **tap to click, swipe to pan the canvas, hold until it buzzes — lift to right-click, or drag away to select/drag.**

| Gesture | Result |
|---|---|
| One-finger tap | Immediate left click at finger position (0 ms delay; rapid taps = native double-click) |
| One-finger direct swipe | Pan the zoomed canvas (at 1.0× zoom it sends no mouse events so it never accidentally drags desktop items) |
| One-finger hold until buzz → lift in place | Right click (includes a lift deadzone to prevent accidental drags) |
| One-finger hold until buzz → drag away | Left-button drag / text selection (anchored at the initial touch point; auto-pans near screen edges; releases on lift) |
| Two-finger tap | Right click at the midpoint of both fingers |
| Two-finger parallel slide (vertical / horizontal, even when zoomed) | Scroll the PC page (aligned to the window at the two-finger midpoint, with smooth inertial fling) |
| Two-finger spread / pinch | Zoom the local canvas |
| Three-finger tap | Show / hide the floating keyboard bar |

When zoomed in, the **bottom-left pan wheel** also appears (pans the viewport only, without moving the PC mouse); the **bottom-right scroll wheel** handles one-handed scrolling (aligned to your last tap region). Styluses work, including the eraser end.

## 6. What the circles mean

Visual rings under your finger show what the PC received:

| Indicator | Meaning |
|---|---|
| White ripple | Left click |
| Yellow progress ring / hollow ring | Long-press armed (in Direct mode: lift for right-click, drag away for left-drag) |
| Yellow ripple | Right click |
| Blue ring (with reticle above) | Direct-mode left-button drag / text selection active |

## 7. Floating keyboard and shortcuts

Tap ⌨ on the capsule or tap with three fingers to open the draggable floating keyboard & shortcut bar (remembers separate portrait/landscape positions without forcing the system IME open):

- **Three input modes**: **Draft box** (compose Chinese/voice text with your phone IME and send, or tap `↵` for Enter), **`Aa` direct input** (pass keystrokes straight to the PC), and **full PC keyboard** (`Esc`, `Tab`, F1–F12, arrows, `Home` / `End` / `Del`, etc.).
- **Customizable shortcuts & width**: in Control Center → **Customize Keyboard Shortcuts**, long-press to reorder keys and adjust landscape bar width.
- **`Ctrl` / `Alt` / `Shift` / `Win`**: tap once (light blue) to apply to the next key only, e.g. `Ctrl` then `C`. Double-tap (solid blue) to keep it held; tap again to release.

## 8. External keyboard, mouse, and Xbox gamepad

- **Bluetooth / USB keyboard & game mouse**: plug in or pair to control the remote PC directly with the native desktop cursor. 3D camera capture and in-game menus **switch automatically** by default (native pointer capture may vary on some OEM ROMs):
  - **If the camera won't turn**: toggle **Game Mouse** in Control Center or press `Ctrl+Alt+Shift+G` to lock the pointer manually.
  - **Hardware `Esc` key**: tap to send `Esc` to the remote PC (open menus / cancel); **hold for 1 second** to force-release the pointer.
- **Bluetooth / wired & virtual gamepad**: supports up to 4 Xbox 360 gamepad slots with rumble feedback (installs ViGEmBus on the Windows host on demand). Without a physical controller, tap the gamepad button on the capsule to toggle the customizable on-screen virtual gamepad, with layout/size/haptics controls and local try-out mode in Control Center.
