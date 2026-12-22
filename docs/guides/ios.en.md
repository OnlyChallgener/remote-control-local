# iOS / iPadOS Controller Guide (Beta)

<p><a href="ios.md">简体中文</a> · <strong>English</strong></p>

Control a Windows, macOS, or Linux computer from an iPhone or iPad (automatically switches to Mac keymaps and shortcuts when connected to a Mac). iOS / iPadOS is controller-only and cannot be controlled.

- **Requirements**: iOS / iPadOS 16.0+ (arm64).
- **Installation (Sideloading)**: Not on the App Store yet. Download the unsigned IPA (`remote-control-ios-unsigned`) from GitHub Actions (`ios.yml`) and sideload with Sideloadly or AltStore using your Apple ID. Enable **Developer Mode** under **Settings → Privacy & Security** and trust your developer certificate. Free Apple IDs require re-signing every 7 days.
- **Updates**: In-app self-update is not allowed on iOS. **Check for Updates** queries `ios-v*` GitHub Releases, though `ios.yml` currently only uploads the unsigned IPA as a GitHub Actions artifact (`remote-control-ios-unsigned`) without creating a Release—download the latest IPA from GitHub Actions and re-sideload manually.

> [!IMPORTANT]
> **Version Compatibility**: Major releases are **not guaranteed to stay compatible with older versions**. When updating across major versions, please **update all Windows / macOS / Linux desktops, Android / iOS devices, and self-hosted `rc-relay` servers together** to avoid connection failures or mid-session disconnects.

---

## 1. Connecting

- **Same LAN**: Grant **Local Network** permission on first launch. Without the Apple multicast entitlement, LAN discovery scans the subnet via unicast (up to `/23`) and lists reachable computers automatically.
- **Across networks (paste or QR)**: Tap **+** to paste an `rc1…` code, scan a QR code with the camera, or pick a QR image from Photos.
- **Self-hosted relay**: Paste or scan an `rcr1…` relay code. Supports multiple relays with automatic best-route selection or an optional primary relay, plus built-in Network Diagnostics.

## 2. Three-Layer UI & Picture-in-Picture

Connecting lands on the **PC Hub** (Devices → Hub → Full Screen) with live desktop preview, multi-display switcher, running window cards, and bottom app Dock:

- Tap the preview to enter full screen; tap a window card or Dock icon to focus or open full screen.
- Supports **VideoToolbox hardware decoding**, **live Picture-in-Picture (PiP)**, and background audio playback.
- **Background behavior**: iOS has no persistent foreground service and suspends apps after ~30 seconds in the background; without active PiP, sessions disconnect cleanly after 3 minutes (180 s) away.

## 3. Input & Peripherals

- **Trackpad & Direct-Touch modes**: Pointer movement, taps, two-finger right-click and scroll, pinch zoom, scroll/pan wheels, floating PC keyboard, shortcut bar, and sticky modifiers.
- **Apple Pencil**: Pressure, tilt, hover preview, and double-tap eraser toggle.
- **iPad external keyboard & mouse**: Full hardware keyboard and mouse support, including relative mouse lock.
- **Two-way clipboard**: Syncs text and images in both directions.

## 4. Not Yet Supported

- Hosting / being controlled by other devices.
- Physical or on-screen gamepads.
- In-app self-updates.
