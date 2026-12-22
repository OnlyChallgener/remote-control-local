#!/usr/bin/env bash
# Package a trusted, native Linux build. This does not publish or sign updates.
set -euo pipefail
export LC_ALL=C

usage() {
    echo 'usage: package-linux.sh BINARY headless|desktop amd64|arm64 VERSION OUT_DIR [--max-glibc VERSION] [--suffix SUFFIX]' >&2
    exit 2
}
[[ $# -ge 5 ]] || usage
bin=$(realpath -- "$1")
kind=$2 arch=$3 version=$4 out=$5
shift 5
max_glibc= suffix=
while (($#)); do
    [[ $# -ge 2 ]] || usage
    case "$1" in
        --max-glibc) [[ $2 =~ ^[0-9]+(\.[0-9]+)+$ ]] || usage; max_glibc=$2 ;;
        --suffix) [[ $2 =~ ^[a-zA-Z0-9._+-]+$ ]] || usage; suffix=$2 ;;
        *) usage ;;
    esac
    shift 2
done
[[ -f "$bin" && -x "$bin" ]] || { echo 'Executable required' >&2; exit 1; }
deb_version="${version/-/\~}"
[[ "$version" =~ ^[0-9][0-9a-zA-Z.+~-]*$ ]] && dpkg --validate-version "$deb_version" || { echo 'Invalid package version' >&2; exit 1; }
case "$arch" in
    amd64) machine='Advanced Micro Devices X86-64' ;;
    arm64) machine='AArch64' ;;
    *) echo 'Architecture must be amd64 or arm64' >&2; exit 1 ;;
esac
header=$(readelf -h -- "$bin")
grep -Eq '^ *Class: *ELF64$' <<<"$header" &&
grep -Eq '^ *Data: .*little endian$' <<<"$header" &&
grep -Eq '^ *Machine: *'"$machine"'$' <<<"$header" ||
    { echo 'ELF does not match requested Linux architecture' >&2; exit 1; }
readelf -l -- "$bin" | grep -E 'Requesting program interpreter: .*ld-linux' >/dev/null ||
    { echo 'Expected a Linux glibc executable' >&2; exit 1; }
if readelf -S -W -- "$bin" | grep -E '[[:space:]](\.symtab|\.debug_info)[[:space:]]' >/dev/null; then
    echo 'Expected a stripped release executable (found .symtab or .debug_info)' >&2; exit 1
fi
[[ $(dpkg --print-architecture) == "$arch" ]] ||
    { echo 'Run native packaging for the requested architecture' >&2; exit 1; }
needed=$(readelf -d -- "$bin")
if grep -Eq 'NEEDED.*\[lib(avcodec|avutil|swscale|asound)\.so' <<<"$needed"; then
    echo 'Unexpected direct FFmpeg or ALSA dependency' >&2; exit 1
fi
versions=$(readelf -V -- "$bin")
glibc=$(grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' <<<"$versions" | sed 's/^GLIBC_//' | sort -Vu | tail -n 1)
[[ -n "$glibc" ]] || { echo 'Could not determine glibc ABI' >&2; exit 1; }
if [[ -n "$max_glibc" ]]; then
    dpkg --compare-versions "$glibc" le "$max_glibc" ||
        { echo "Requires glibc $glibc, above $max_glibc" >&2; exit 1; }
    if grep -Fq 'GLIBCXX_' <<<"$versions"; then
        echo 'Unexpected GLIBCXX dependency' >&2; exit 1
    fi
fi
[[ $("$bin" --version) == "remote-control $version" ]] ||
    { echo 'Binary version differs from package version' >&2; exit 1; }
help=$("$bin" --help)
depends="libc6 (>= $glibc)"
if grep -Fq '[libgcc_s.so.1]' <<<"$needed"; then depends+=', libgcc-s1 | libgcc1'; fi
case "$kind" in
    headless)
        if grep -Eq '(^[[:space:]]+(lobby|view)[[:space:]]|\[lib(pipewire|pulse|X11|wayland|vulkan|EGL))' <<<"$help"$'\n'"$needed"; then
            echo 'Desktop binary cannot be packed as headless' >&2; exit 1
        fi
        other=desktop
        ;;
    desktop)
        grep -Eq '^[[:space:]]+lobby[[:space:]]' <<<"$help" &&
        grep -Eq '^[[:space:]]+view[[:space:]]' <<<"$help" ||
            { echo 'Expected the Linux desktop command set' >&2; exit 1; }
        depends+=', libpulse0, libavcodec61 | libavcodec-extra61 | libavcodec60 | libavcodec-extra60 | libavcodec59 | libavcodec-extra59 | libavcodec58 | libavcodec-extra58'
        depends+=', libavutil59 | libavutil58 | libavutil57 | libavutil56, libswscale8 | libswscale7 | libswscale6 | libswscale5'
        depends+=', libx11-6, libxext6, libxkbcommon0, libxkbcommon-x11-0, libxcb-xkb1, libegl1'
        recommends='libwayland-client0, libgl1, libvulkan1, mesa-vulkan-drivers, xdg-desktop-portal, zenity'
        pipewire='libpipewire-0.3-0t64 | libpipewire-0.3-0'
        if grep -Fq '[libpipewire-0.3.so.0]' <<<"$needed"; then
            depends+=", $pipewire"
        else
            recommends+=", $pipewire"
        fi
        other=headless
        ;;
    *) echo 'Package type must be headless or desktop' >&2; exit 1 ;;
esac

repo=$(cd "$(dirname "$0")/../.." && pwd)
pkg=remote-control-$kind
name="${pkg}_${version}_${arch}${suffix}"
mkdir -p -- "$out"
out=$(realpath -- "$out")
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
root="$work/deb"
mkdir -p "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/doc/$pkg" "$work/$name"
install -m 0755 "$bin" "$root/usr/bin/remote-control"
install -m 0755 "$bin" "$work/$name/remote-control"
install -m 0644 "$repo/LICENSE" "$root/usr/share/doc/$pkg/copyright"
install -m 0644 "$repo/LICENSE" "$work/$name/LICENSE"
printf 'Package: %s\nVersion: %s\nArchitecture: %s\nMaintainer: Remote Control project\nDepends: %s\nConflicts: remote-control-%s\nDescription: Remote Control Linux (%s)\n' \
    "$pkg" "$deb_version" "$arch" "$depends" "$other" "$kind" > "$root/DEBIAN/control"
if [[ "$kind" == desktop ]]; then
    printf ' .\n Uses system FFmpeg shared libraries (may include GPL components).\nRecommends: %s\n' "$recommends" >> "$root/DEBIAN/control"
    {
        printf 'Remote Control: AGPL-3.0-only (complete license below).\n\n'
        printf '%s\n' 'This package uses system FFmpeg shared libraries.' \
            'Distro builds with --enable-gpl include GPL components;' \
            'the FFmpeg libraries are distribution dependencies and are not bundled.' \
            'See the FFmpeg packages in /usr/share/doc/ for their notices and source information.'
        printf '\n'
        cat "$repo/LICENSE"
    } > "$root/usr/share/doc/$pkg/copyright"
    mkdir -p "$root/usr/share/applications"
    cat > "$root/usr/share/applications/remote-control.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Remote Control
Comment=Open the remote desktop lobby
Exec=remote-control lobby
Icon=network-server
Terminal=false
Categories=Network;RemoteAccess;
DESKTOP
    install -m 0644 "$root/usr/share/applications/remote-control.desktop" "$work/$name/remote-control.desktop"
fi

export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-0}
# Older dpkg versions cannot unpack zstd members.
dpkg-deb -Zxz --root-owner-group --build "$root" "$out/$name.deb"
tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner -C "$work" -cf - "$name" | gzip -n > "$out/$name.tar.gz"
[[ $(dpkg-deb -f "$out/$name.deb" Architecture) == "$arch" ]]
[[ $(dpkg-deb -f "$out/$name.deb" Package) == "$pkg" ]]
