"""Verify the linked x64 WDF class binding, not a project setting or DLL version string."""
from pathlib import Path
import struct
import sys


def iddcx_version(image):
    def field(fmt, pos):
        return struct.unpack_from("<" + fmt, image, pos)[0]

    pe = field("I", 0x3C)
    if (image[:2] != b"MZ" or image[pe:pe + 4] != b"PE\0\0"
            or field("H", pe + 4) != 0x8664 or field("H", pe + 24) != 0x20B):
        raise ValueError("not an AMD64 PE32+ image")

    if field("H", pe + 24 + 70) & 0x80:  # IMAGE_DLLCHARACTERISTICS_FORCE_INTEGRITY
        raise ValueError("unexpected linker /INTEGRITYCHECK on the SDR DLL")
    base = field("Q", pe + 48)
    table = pe + 24 + field("H", pe + 20)
    sections = []
    for i in range(field("H", pe + 6)):
        entry = table + 40 * i
        rva, size, offset = struct.unpack_from("<III", image, entry + 12)
        if offset + size > len(image):
            raise ValueError("truncated PE section")
        sections.append((rva, size, offset, field("I", entry + 36)))

    # An x64 WDF_CLASS_BIND_INFO (80 bytes) or INFO2 (120 bytes) has
    # Size at +0, a ClassName VA at +8 and the WDF_CLASS_VERSION at +16.
    name = "IddCx\0".encode("utf-16le")
    versions = []
    for _, length, offset, flags in sections:
        if not flags & 0x40:  # IMAGE_SCN_CNT_INITIALIZED_DATA
            continue
        for pos in range(offset, offset + length - 79, 8):
            size = field("I", pos)
            if size not in (80, 120) or pos + size > offset + length:
                continue
            rva = field("Q", pos + 8) - base
            for start, n, raw, _ in sections:
                if start <= rva and rva + len(name) <= start + n:
                    at = raw + rva - start
                    if image[at:at + len(name)] == name:
                        versions.append(struct.unpack_from("<II", image, pos + 16))
                    break
    if len(versions) != 1:
        raise ValueError(f"expected one IddCx WDF_CLASS_BIND_INFO, found {versions}")
    return versions[0]


if __name__ == "__main__":
    major, minor = iddcx_version(Path(sys.argv[1]).read_bytes())
    print(f"WDF_CLASS_BIND_INFO: IddCx {major}.{minor}")
    if (major, minor) != (1, 4):
        sys.exit("expected IddCx 1.4")
