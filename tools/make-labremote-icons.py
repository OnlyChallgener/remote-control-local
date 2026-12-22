"""Reproduce the Windows icon resources from the approved Android master (Pillow)."""
from collections import deque
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "apps/rc-android/app/src/localDist/res/drawable-nodpi/labremote_logo.png"
OUT = ROOT / "apps/remote-control/assets"


def main():
    with Image.open(SOURCE) as master:
        if master.size != (512, 512):
            raise ValueError("Expected the approved 512px crop")
        icon = master.convert("RGBA")
    # Remove only near-white pixels connected to the outer edge. White interior letters stay intact.
    pixels = icon.load()
    w, h = icon.size
    queue = deque([(x, y) for x in range(w) for y in (0, h - 1)] +
                  [(x, y) for y in range(h) for x in (0, w - 1)])
    while queue:
        x, y = queue.popleft()
        r, g, b, a = pixels[x, y]
        if a == 0 or min(r, g, b) < 239:
            continue
        pixels[x, y] = (0, 0, 0, 0)
        for dx, dy in ((0, 1), (1, 0), (0, -1), (-1, 0)):
            nx, ny = x + dx, y + dy
            if 0 <= nx < w and 0 <= ny < h:
                queue.append((nx, ny))
    sizes = (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)
    icon.save(OUT / "labremote.ico", sizes=[(v, v) for v in sizes])
    (OUT / "labremote-48.rgba").write_bytes(icon.resize((48, 48), Image.Resampling.LANCZOS).tobytes())


if __name__ == "__main__":
    main()
