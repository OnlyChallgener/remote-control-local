# Remote Control for iOS / iPadOS

A controller app for iPhone and iPad, ported from the Android app (`apps/rc-android`). It
controls a Windows PC running `remote-control.exe`; the phone or tablet is only the controller.

The network engine is the same Rust code as on Android: `crates/rc-ios` puts a C ABI over the
engine in `crates/rc-android` (LAN discovery, `rc/meet/1` handshake, QUIC session, input). The UI
is SwiftUI + UIKit, video is decoded by VideoToolbox through `AVSampleBufferDisplayLayer`.
Use the **v1.0.4+ (or v0.5.7+) Windows host** with iOS 0.5.6. Upstream removed legacy message layouts and
native touch injection in this protocol revision. Compatibility with v0.5.6 or older hosts
is not guaranteed; upgrading the iOS app does not upgrade the PC.

## Cumulative iOS version history

This section records the intermediate generations included in the cumulative iOS update, including
versions that were not published as separate upstream releases.

- **0.5.2** — Added camera scanning for computer pairing codes and relay codes as an alternative to paste.
- **0.5.3** — Improved the camera scanner with a framing guide, continuous focus/exposure, torch,
  interruption recovery, duplicate-scan gating, and rotation-aware capture. This is the upstream
  iOS baseline for the cumulative update.
- **0.5.4** — Added session and display-switch reliability: display-identity validation, fresh-frame
  gating before input, safer window-focus handoff, reconnect and background recovery, explicit virtual
  display targeting, and regression checklists for consent, cancellation, and vanished displays.
- **0.5.5** — Added direct-touch optimizations and Android parity: accurate tap-to-drag anchoring,
  drag-slop tuning, inertial two-finger scrolling, throttled pointer updates, cursor feedback, privacy
  screen controls, device rename and icon improvements, photo-library QR scanning, and language preference.
- **0.5.6** — Keeps same-display app/window switching on the existing live session instead of showing
  a reconnect transition. Cross-display switching still verifies the target display. The zoom reset
  control now keeps a stable toolbar slot while the multiplier changes during pinch zoom.

## What works (iOS 0.5.6, host v1.0.4+)

- Computer list: LAN computers show up by themselves (with a Local Network permission check
  and Settings shortcut if access was denied); `rc1…` connection codes and `rcr1…` relay codes
  can be scanned with the camera or pasted, then confirmed with Add. The scanner has a
  framing guide and a torch control on supported devices. Device actions include remember,
  agree, refuse, forget, and retry (including `unreachable` and live direct-upgrade status).
- Hub after connecting: live desktop preview, stable-order cards for the PC's running windows
  with thumbnails and app icons, a dock that floats one app's windows to the top, monitor
  switch, floating remember-request banner, and double-tap back guard while live. Tap a card to
  bring the window to the front, tap it again to enter fullscreen zoomed to that window.
- Fullscreen desktop with H.264 / HEVC hardware decode, auto-dimming toolbar with zoom scale
  badge (`2.0×`), live connection readout, picture presets (resolution / frame rate / bitrate
  cap), relay-only switch, fps / latency badge, and rotation lock.
- Monitor management: switch physical monitors, create a controller-sized or custom virtual
  monitor, and close virtual monitors after confirming the selected display. A host with no connected display can report the
  problem and offer driver installation or display creation before the first video frame.
- Sound is opt-in. Set this device’s playback volume independently of the Windows speaker volume;
  choose Opus or lossless PCM and mono or stereo. Audio output uses `AVAudioEngine`.
- Touch input with the Android gesture state machines (`Logic/TouchGestureLogic.swift`):
  laptop-style trackpad (double click, tap-and-drag, long press = right click, two-finger
  scroll) and direct touch (tap, immediate drag, two-finger scroll). Both physical and virtual
  monitors use mouse-based finger gestures; Apple Pencil is a separate pen input. Pinch to zoom
  locally, pan the zoomed desktop with the bottom-left wheel, or scroll with the bottom-right wheel.
- Key bar with UIKit draft box (works with Chinese input methods, forwards Backspace / Esc /
  Tab / forward-Delete and modifier chords), shortcut keys, the full PC keyboard, sticky Ctrl /
  Alt / Shift / Win (double tap or VoiceOver action locks), and automatic viewport lift to keep
  the typing focus above the soft keyboard. The system keyboard only comes up on request.
- Settings: device name, persistent system / light / dark appearance, primary self-hosted
  relay, collapsible read-only network check with a copyable report, and manual check for newer
  `ios-v*` releases on GitHub.
- In the background the host pauses the picture. iOS gives an app about 30 s before it is
  suspended; coming back within 3 minutes resumes the session, after that it ends.
- iPad extras: hardware keyboard keys repeat while held and defer Cmd→Win to avoid system
  shortcut leaks, the Magic Keyboard trackpad or a mouse drives the PC pointer (primary /
  secondary / middle / side buttons, edge auto-pan when zoomed, two-finger scroll at cursor),
  Apple Pencil owns the gesture while touching with coalesced 240 Hz samples, pressure, tilt,
  cancel support, and double-tap eraser toggle.

Sideloaded iOS builds cannot self-install IPAs, so the update check opens the GitHub Release
page in Safari.

## LAN discovery on iOS

iOS drops UDP broadcasts unless the app holds the multicast entitlement, which Apple grants on
request to paid developer accounts. The app therefore also sends the discovery query to every
host of its Wi-Fi subnet (up to /23), which only needs the local network permission. On first
launch iOS asks for that permission; without it only connection codes work.

## Build

Needs macOS with Xcode 26 SDK (for Liquid Glass `#available(iOS 26.0, *)` APIs; deployment
target remains iOS 16.0), [rustup](https://rustup.rs) and
[XcodeGen](https://github.com/yonaskolb/XcodeGen):

```sh
apps/rc-ios/scripts/build-core.sh          # Rust engine -> apps/rc-ios/build/RcCore.xcframework
cd apps/rc-ios && xcodegen generate        # -> RemoteControl.xcodeproj
open RemoteControl.xcodeproj               # pick your team under Signing, then run
```

`build-core.sh` detects the host architecture (`aarch64-apple-ios-sim` on Apple Silicon Macs,
`x86_64-apple-ios` on Intel Macs); override with `IOS_SIM_TARGET=...` if needed.

The `iOS` GitHub Actions workflow runs Rust tests, runs Swift logic tests (`RemoteControlLogicTests`
scheme) on a simulator, builds `RcCore.xcframework`, and uploads an unsigned `remote-control.ipa`
as the `remote-control-ios-unsigned` artifact. Verify the downloaded file with
`python3 -I scripts/verify-ipa.py <ipa> 0.5.6 <run-number>` from this directory.
For device/host acceptance scenarios, see the [session recovery and display switching checklist](TESTING-SESSION.md),
[the 0.5.0 test checklist](TESTING-0.5.0.md), and [the QR scanner checklist](TESTING-QR.md).

## Installing without a Mac

The unsigned IPA has to be signed before iOS installs it. With a free Apple ID, tools such as
Sideloadly or AltStore (Windows or macOS) sign it with that ID and install it over USB; the
signature then lasts 7 days and has to be renewed. A paid Apple Developer account removes the
7-day limit and allows TestFlight.
