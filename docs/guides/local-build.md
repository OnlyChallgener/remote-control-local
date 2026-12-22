# Local Android / Windows builds

The fork has a separate, compile-time **local** distribution. Runtime environment variables cannot enable an upstream installer in a local binary. Do not set these variables machine-wide or in the upstream publishing workflow.

## Version and identity

- One version for Android, Android peer announcements and Windows: see the repository-root `local-build.properties`. The initial value is `1.3.7-local.1`. The number after `local.` is the private Android versionCode; always increase it globally (including when changing the upstream base). Never reuse or reset it; keep all four numeric fields within 16 bits for Windows PE fixed-version metadata (e.g. 1.3.7.1). The public app retains the original upstream versionCode scheme.
- `upstream=1.3.7-rc.1` means the **release** used for informational comparisons, not a claim of identical source. The integrated source starts from main `19c4dcb` (CHANGELOG starts at that release) plus the Android Direct IME change `98807f7`. Update the base after confirming the next release is included, not just because its manifest exists.
- Only `RC_DISTRIBUTION=local` enables the profile. `RC_BUILD_VERSION` may be omitted; if set it must agree with the profile. Never pass a local version to an upstream build. Default/upstream builds retain their update checks and signed package/install verification. No protocol version change.
- The local Android Debug and optimized localDist builds share the ID `com.rc.android.local.debug`, separate from both the daily official app and the upstream Debug app. Official Release is disabled under the local profile. Use localDist for distribution: it inherits release R8 shrinking, resource shrinking and DEX compression, is not debuggable, and keeps the Dev launcher label. Ordinary Debug remains available for development and unit tests. Keep the same private local signing key for in-place upgrades; do not re-sign the official package. Android data/permissions are separate. The Windows EXE is for a separate folder: do **not** overwrite an existing official EXE or change its service registration. This change does not isolate the Windows service, IPC or user-data directory; avoid running both channels together on the same Windows profile.

## Build once ready (PowerShell, repository root)

Use a new shell for these commands, then close it:
```powershell
$env:RC_DISTRIBUTION = 'local'
# Optional assertion: $env:RC_BUILD_VERSION = '1.3.7-local.1'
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
