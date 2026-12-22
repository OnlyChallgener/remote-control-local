# Local Android / Windows builds

The fork has a separate, compile-time **local** distribution. Runtime environment variables cannot enable an upstream installer in a local binary. Do not set these variables machine-wide or in the upstream publishing workflow.

## Version and identity

- LabRemote / 极客远程 starts at **v0.1.0**. The private release metadata lives in `local-build.properties`: `version=0.1.0` is used for Android versionName, peer announcements and Windows file/product strings. Explorer's numeric file/product versions are `0.1.0.0`. The independent `serial=3` is Android versionCode: increase it on every distributed build, never reset it when rebasing. The two earlier private builds used serial 1 and 2. Public versionCode/versioning is unchanged.
- `upstream=1.3.7-rc.1` is an informational release comparison. `upstreamCommit=e7be06a358fe2986bb018523671a744a26aca073` records the upstream source used: the 17 changed files were verified against upstream Git blobs before being applied to the local baseline. This is a patch integration, not upstream Git ancestry; do not replace the fork's independent version with that release number. Keep upstream author/license/source attribution.
- Only `RC_DISTRIBUTION=local` enables the profile. `RC_BUILD_VERSION` may be omitted; if set it must agree with the profile. Never pass a local version to an upstream build. Default/upstream builds retain their update checks and signed package/install verification. No protocol version change.
- The local Android Debug and optimized localDist builds share the ID `com.rc.android.local.debug`, separate from both the daily official app and the upstream Debug app. Official Release is disabled under the local profile. Use localDist for distribution: it inherits release R8 shrinking, resource shrinking and DEX compression, is not debuggable, and uses the LabRemote launcher mark and localized name. Ordinary Debug remains available for development and unit tests. Keep the same private local signing key for in-place upgrades; do not re-sign the official package. Android data/permissions are separate. The Windows EXE is for a separate folder: do **not** overwrite an existing official EXE or change its service registration. This change does not isolate the Windows service, IPC or user-data directory; avoid running both channels together on the same Windows profile.

## Build once ready (PowerShell, repository root)

Use a new shell for these commands, then close it:
```powershell
$env:RC_DISTRIBUTION = 'local'
# Optional assertion: $env:RC_BUILD_VERSION = '0.1.0'
cargo test --locked --offline -p remote-control --bin remote-control
gradle -p apps/rc-android :app:testDebugUnitTest --offline
```

For a future package, provision sufficient disk space, Android SDK/NDK, the Rust `aarch64-linux-android` target and `cargo-ndk`. Use the repository's supported Gradle 8.11.1 and JDK 17. With that **same local environment**:
```powershell
cargo ndk -t arm64-v8a -P 29 -o apps/rc-android/app/src/main/jniLibs build --profile android-dist --locked -p rc-android
if ($LASTEXITCODE -ne 0) { throw 'Local native build failed; do not package' }
gradle -p apps/rc-android :app:assembleLocalDist
if ($LASTEXITCODE -ne 0) { throw 'Local APK build failed' }
cargo build --release --locked -p remote-control --bin remote-control
```
CI uploads an optimized **staging** APK, the matching localDist R8 mapping and checksums as private artifacts. Do not publish that mapping or install the CI APK over a personal release. Before uploading, CI checks the mapping **and the defined methods in all packaged DEX files**: the concrete callback must still expose the original and ticketed key-frame methods with their exact JNI descriptors, the other cached Rust callbacks must remain callable, and the acknowledgement must still be a native method on the original JNI class. A name in a string table or call site is insufficient.

### Final local release gate (Python 3.11+, JDK 17, Android build-tools 35)

On the owner's computer, extract the artifact from the trusted private CI run for this exact source. Supply the last **locally signed** APK as the baseline, never the CI artifact. From the repo root (PowerShell):

```powershell
$staged = 'C:\build\staging\remote-control-local-arm64-ci.apk'
$mapping = 'C:\build\staging\localDist-mapping.txt'
$previous = 'releases/1.3.7-local.1/RemoteControl-1.3.7-local.1-arm64.apk'
$tools = Join-Path $env:ANDROID_HOME 'build-tools/35.0.0'
python tools/labremote_android_release.py release --staged $staged --mapping $mapping --previous $previous --build-tools $tools --keystore '<existing private local keystore path>' --dest 'releases/v0.1.0'
```

Only the local Android SDK signer opens the existing keystore. It prompts privately; never put its password in a command or in CI. An already locally signed candidate can be verified/promoted by replacing `--keystore ...` with `--signed '<candidate.apk>'`; omit `--dest` to verify without copying. The gate independently verifies the baseline's pinned public signing certificate and the candidate's matching certificate, fixed package ID, expected release version, a strictly increasing versionCode, ZIP alignment, and complete APK payload equivalence to the tested staging file. Failure publishes nothing. The final APK has its own checksum; do not reuse the CI checksum.

Gradle local packaging checks that the bundled JNI is ARM64 and built for the same local version. A Java/JVM test does **not** prove native packaging, signing, installation or real-device acceptance.

## What “check for updates” means

The existing settings entry checks the official manifest when tapped. A local build shows the actual returned upstream version; only the upstream **release baseline** is used to determine whether it is newer. The local serial is never compared with the public versionCode. There is no offered payload or action for downloading, installing or elevating. The Windows CLI allows metadata via `update --check`; write requests, apply helpers, node-triggered and batch official updates are rejected. Local startup does not resume an old official update. Independent plugin updates are unchanged. An update check does not publish anything.

## Local artwork

The approved, unmodified 512px crop is `apps/rc-android/app/src/localDist/res/drawable-nodpi/labremote_logo.png`. Regenerate the Windows shell icon (16-256px) and small in-app title mark from that PNG with `python tools/make-labremote-icons.py` (Pillow). Only exterior white canvas is removed from the Windows icons; never recolor the interior LR symbol. Android applies its launcher mask and retains the original crop. The native Windows lookup title is intentionally unchanged for existing-window activation/handoff; the app's visible title bar, About, tray and file properties carry the fork name.

## Windows: one installed service, one permanent executable

Use one fixed installation directory. Start the lobby from the same path registered with Windows Service Control Manager; do not run the downloaded/staging copy as a second installation. Opening a different copy does not take over or stop the registered service. A matching service is reused without reinstall. A stopped service from the same path can be started on opening that installed lobby; a foreign service is left alone.

The self-use lobby checks the responding service's release and local IPC version before it reads a snapshot or sends a change. A foreign or incompatible service is not used. A stale snapshot is discarded, not interpreted as valid settings. If the registered path or build needs changing, use the existing explicit **Use This Version** action from the intended permanent executable, or perform an explicit maintenance install. An adjacent deploy.toml is not consumed on ordinary launch when a service already exists; use the explicit deploy command for intentional reconfiguration.

Closing the window still hides it. **Quit Lobby** exits the interface without changing the background service. To deliberately take this installation offline, use **Quit and Stop Background Service**. Only explicitly switching/updating the service may briefly interrupt hosted sessions. For a manual update, back up the executable separately and retain the existing identity, settings, and device list; never uninstall/delete the identity merely to change a binary.

## Upstream increment merge (2026-12-22, v0.1.0 candidate)

- Source baseline: local `local/android-remote-tools` HEAD `55be833221109dda49b15aaed776c7c5ee872543` plus the uncommitted local candidate (including the P1-1/P1-2, pairing-test isolation and release-gate fixes; verified private snapshot `97c2c03a10f2ecb1012ba5402e5c5a49aed63e0d`).
- Original upstream network baseline `e7be06a358fe2986bb018523671a744a26aca073`; incremental target `926b9ca655ed774fed5b9e18e7e163ee60b28caa`.
- Merged only the Windows/Android shared relevant increments: conservative IPv6 route groups in `PathReferee` (known same source address and path cost + remote /64, UDP port and scope guide candidate ordering, rather than permanently excluding same-group candidates; sustained undersupply may try a same-group path with fresh evidence and rate limiting; missing source or link-local scope stays ungrouped; genuine dead-path failover ignores quality cooldown). Rollback commits only after the selected path succeeds and the peer ACKs on the current connection; a lost ACK permits one same-epoch retransmission to the same target, and exhausted rollback recovery uses the existing reconnect. Iroh nomination validates the actual path before reporting success; stale decoder errors do not mask a confirmed closed connection; Windows decode queue caps (8 frames / 8 MiB) with keyframe priority and `DroppedPFrame` recovery; high-DPI cursor rendering from the OS-loaded HCURSOR and visible-overlay wake (no user-theme file access); native BBRv3 remains the production controller, with the unvalidated WirelessBbr3 experiment archived under docs/guides/archives/wireless-bbr3-experimental/.
- Excluded: Linux desktop/FFmpeg 8 headers, winit vendoring, Liquid Glass, iOS/macOS UI, Android IME (already aligned), group UI/gamepad redesign, and all unrelated upstream UI changes.
- Product identity/version, package/signature flow, service/IPC/data directories, update strategy and LICENSE attribution remain unchanged. Full Windows/Android regression is only valid on the isolated private CI runner; no local self-connect, service switch or UI injection is used for verification.
