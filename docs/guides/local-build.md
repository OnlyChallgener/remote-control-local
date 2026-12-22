# Local Android / Windows builds

The fork has a separate, compile-time **local** distribution. Runtime environment variables cannot enable an upstream installer in a local binary. Do not set these variables machine-wide or in the upstream publishing workflow.

## Version and identity

- LabRemote / 极客远程 starts at **v0.1.0**. The private release metadata lives in `local-build.properties`: `version=0.1.0` is used for Android versionName, peer announcements and Windows file/product strings. Explorer's numeric file/product versions are `0.1.0.0`. The independent `serial=3` is Android versionCode: increase it on every distributed build, never reset it when rebasing. The two earlier private builds used serial 1 and 2. Public versionCode/versioning is unchanged.
- `upstream=1.3.7-rc.1` is an informational release comparison. `upstreamCommit=e7be06a358fe2986bb018523671a744a26aca073` records the source baseline; do not replace the fork's independent version with that release number. Keep upstream author/license/source attribution.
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
CI uploads only the optimized APK and its SHA-256 checksum. The hosted runner signs with a temporary debug key; re-sign on the desktop **before installing** with the same private local key used for the existing local installation. The CI checksum is not the checksum of the re-signed APK.

Gradle local packaging checks that the bundled JNI is ARM64 and built for the same local version. A Java/JVM test does **not** prove native packaging, signing, installation or real-device acceptance.

## What “check for updates” means

The existing settings entry checks the official manifest when tapped. A local build shows the actual returned upstream version; only the upstream **release baseline** is used to determine whether it is newer. The local serial is never compared with the public versionCode. There is no offered payload or action for downloading, installing or elevating. The Windows CLI allows metadata via `update --check`; write requests, apply helpers, node-triggered and batch official updates are rejected. Local startup does not resume an old official update. Independent plugin updates are unchanged. An update check does not publish anything.

## Local artwork

The approved, unmodified 512px crop is `apps/rc-android/app/src/localDist/res/drawable-nodpi/labremote_logo.png`. Regenerate the Windows shell icon (16-256px) and small in-app title mark from that PNG with `python tools/make-labremote-icons.py` (Pillow). Only exterior white canvas is removed from the Windows icons; never recolor the interior LR symbol. Android applies its launcher mask and retains the original crop. The native Windows lookup title is intentionally unchanged for existing-window activation/handoff; the app's visible title bar, About, tray and file properties carry the fork name.

## Windows: one installed service, one permanent executable

Use one fixed installation directory. Start the lobby from the same path registered with Windows Service Control Manager; do not run the downloaded/staging copy as a second installation. Opening a different copy does not take over or stop the registered service. A matching service is reused without reinstall. A stopped service from the same path can be started on opening that installed lobby; a foreign service is left alone.

The self-use lobby checks the responding service's release and local IPC version before it reads a snapshot or sends a change. A foreign or incompatible service is not used. A stale snapshot is discarded, not interpreted as valid settings. If the registered path or build needs changing, use the existing explicit **Use This Version** action from the intended permanent executable, or perform an explicit maintenance install. An adjacent deploy.toml is not consumed on ordinary launch when a service already exists; use the explicit deploy command for intentional reconfiguration.

Closing the window still hides it. **Quit Lobby** exits the interface without changing the background service. To deliberately take this installation offline, use **Quit and Stop Background Service**. Only explicitly switching/updating the service may briefly interrupt hosted sessions. For a manual update, back up the executable separately and retain the existing identity, settings, and device list; never uninstall/delete the identity merely to change a binary.
