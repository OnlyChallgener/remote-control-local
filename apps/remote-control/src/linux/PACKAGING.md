# Linux package baseline

The Release workflow builds each flavor natively on amd64 and arm64. Choose one:

| Artifact | Published format | Build | Host support |
| --- | --- | --- | --- |
| `headless` | `.tar.gz` | manylinux_2_28, `--no-default-features` | CLI, terminal and file transfer; no GUI or media libraries |
| `desktop-legacy` | `.deb` | manylinux_2_28, `--no-default-features --features desktop` | Desktop client and X11 host. For Wayland hosting, install the modern build or log into X11. |
| `desktop` | `.deb` | Ubuntu 24.04, default features | X11 and Wayland host (PipeWire and a compatible desktop portal) |

The first two target glibc 2.28. Packaging rejects newer glibc requirements and GLIBCXX references for these builds. The modern desktop does not promise this baseline. All builds must be stripped native glibc ELF executables, with no direct FFmpeg or ALSA dependency.

## Install or run

Desktop flavors are published as `.deb` packages: use `sudo apt install ./remote-control-desktop_1.3.3_amd64-legacy.deb` with your actual filename. Both desktop flavors install the same Debian package, `remote-control-desktop`, which conflicts with `remote-control-headless`. The legacy suffix distinguishes files, not installed package names. The packages use xz compression for older dpkg versions.

Headless builds are published as portable `.tar.gz` archives:

```sh
tar -xzf remote-control-headless_1.3.3_amd64.tar.gz
cd remote-control-headless_1.3.3_amd64
ldd ./remote-control
./remote-control --version
./remote-control --help
```

Tarballs are not static builds (they link glibc and `libgcc_s`).

## Build and verify

From a trusted checkout, run the packaging script on the matching native Debian/Ubuntu host, using the binary's version without a leading `v`. For example:

```sh
bash .github/scripts/package-linux.sh path/to/remote-control desktop amd64 1.3.3 dist --max-glibc 2.28 --suffix -legacy
```

For headless use `headless` and omit the suffix. For modern desktop omit both flags. Each local invocation produces both a `.deb` and a `.tar.gz`; the Release workflow publishes `.tar.gz` for `headless` and `.deb` for `desktop` / `desktop-legacy` (6 Linux artifacts total across amd64 and arm64). Release CI checks the `headless` tarballs on AlmaLinux 8, Debian 11/12, and Ubuntu 20.04/22.04/24.04, installs `desktop-legacy` `.deb` packages on Debian 11/12 and Ubuntu 20.04/22.04/24.04, and installs modern `desktop` `.deb` packages on Ubuntu 24.04 (running `selftest-codec` for all desktop packages). These checks do not exercise a live display session.

## System FFmpeg

Desktop loads one matching set of system FFmpeg libraries at runtime. Supported majors (`libavcodec` / `libavutil` / `libswscale`) are 58/56/5 for FFmpeg 4.x, 59/57/6 for 5.x, 60/58/7 for 6.x, and 61/59/8 for 7.x. Do not mix ABI sets or symlink incompatible majors. If H.264 encoding is unavailable on a minimal Debian-family install, check the distro's matching `libavcodec-extra*` variant for encoder support where available. Run the codec self-test again after installation.

Packages depend on the distribution's shared libraries and do not bundle them. The project is `AGPL-3.0-only`; dynamic linking by itself does not decide redistribution obligations or H.264 patent coverage. Do not label this build LGPL-only or publish it without reviewing the exact system-library build and applicable distribution obligations. See [FFmpeg's licensing checklist](https://ffmpeg.org/legal.html) and [Ubuntu Noble libavcodec60](https://packages.ubuntu.com/noble/libavcodec60).

## Graphics in virtual machines

The Vulkan loader alone does not provide a device. The desktop package recommends `mesa-vulkan-drivers` for the software Vulkan fallback on Ubuntu VMs without a working native adapter. Installing the desktop package without recommended packages requires a compatible system graphics driver already present. Software-rendered startup is not a performance qualification.

## Updater

The Linux updater stays disabled. Local SHA-256 checksums detect corruption but do not establish update authenticity or bind an update to an OS, architecture or package flavor. The package metadata is not `latest-linux.json` and must not be served as an updater manifest. Do not enable self-updates until signed metadata binds the intended Linux artifact fields, the installer rejects mismatches, and installation, rollback, and service behavior have been verified. Debian packages should be upgraded by their package manager.
