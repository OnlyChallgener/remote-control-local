"""Verify the packaged iPhone/iPad app, without extracting or installing it."""

import argparse
import hashlib
import plistlib
import sys
import zipfile
from pathlib import Path


def verify(path, version, build):
    root = "Payload/RemoteControl.app/"
    with zipfile.ZipFile(path) as archive:
        bad_entry = archive.testzip()
        if bad_entry:
            raise ValueError(f"Corrupt ZIP entry: {bad_entry}")
        info = plistlib.loads(archive.read(root + "Info.plist"))
        expected = {
            "CFBundleIdentifier": "com.rc.ios",
            "CFBundleShortVersionString": version,
            "CFBundleVersion": build,
            "CFBundlePackageType": "APPL",
            "CFBundleSupportedPlatforms": ["iPhoneOS"],
        }
        for field, value in expected.items():
            if info.get(field) != value:
                raise ValueError(f"{field}: expected {value!r}, got {info.get(field)!r}")
        executable = info["CFBundleExecutable"]
        if not executable or "/" in executable or archive.getinfo(root + executable).file_size == 0:
            raise ValueError("App executable missing or empty")
    with path.open("rb") as stream:
        digest = hashlib.sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    print(f"iOS {version} ({build}), SDK {info.get('DTSDKName', '?')}, "
          f"Xcode {info.get('DTXcode', '?')}, SHA-256 {digest.hexdigest()}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ipa", type=Path)
    parser.add_argument("version")
    parser.add_argument("build")
    args = parser.parse_args()
    try:
        verify(args.ipa, args.version, args.build)
    except (OSError, KeyError, TypeError, ValueError, plistlib.InvalidFileException, zipfile.BadZipFile) as error:
        sys.exit(f"Invalid IPA: {error}")


if __name__ == "__main__":
    main()
