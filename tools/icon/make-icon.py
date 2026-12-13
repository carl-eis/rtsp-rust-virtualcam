"""Draws the app icon: crates/rtspcam-app/assets/icon.png (256 px; the window, the tray and
the Linux packages) and icon.ico (16 to 256 px; embedded in rtspcam.exe by the app's build.rs
and used by the installer). The drawing matches assets/icon.svg, which the window's header
shows. Needs Pillow. Run from the repository root:

    python tools/icon/make-icon.py
"""

import io
import struct
import sys

from PIL import Image, ImageDraw

out = sys.argv[1] if len(sys.argv) > 1 else "crates/rtspcam-app/assets"

# Drawn large and scaled down, for smooth edges. Units are those of icon.svg (a 28 px square).
N = 1024
k = N / 28
im = Image.new("RGBA", (N, N), (0, 0, 0, 0))
d = ImageDraw.Draw(im)
d.rounded_rectangle([0, 0, N - 1, N - 1], radius=8 * k, fill="#ffb224")
for r in (2.667, 6):
    w = 1.6 * k
    R = r * k + w / 2
    d.ellipse([N / 2 - R, N / 2 - R, N / 2 + R, N / 2 + R], outline="#1a1200", width=round(w))

im.resize((256, 256), Image.LANCZOS).save(out + "/icon.png")


def entries(fmt, sizes):
    """The directory entries and image data of an .ico with these sizes."""
    b = io.BytesIO()
    im.save(b, format="ICO", sizes=[(s, s) for s in sizes], bitmap_format=fmt)
    data = b.getvalue()
    result = []
    for i in range(struct.unpack_from("<HHH", data)[2]):
        entry = data[6 + 16 * i : 22 + 16 * i]
        size, offset = struct.unpack_from("<II", entry, 8)
        result.append((entry[:8], data[offset : offset + size]))
    return result


# Windows wants uncompressed pictures for the small sizes; PNG keeps the large ones small.
es = entries("bmp", [16, 20, 24, 32, 40, 48, 64]) + entries("png", [128, 256])
head = struct.pack("<HHH", 0, 1, len(es))
body = b""
for meta, data in es:
    head += meta + struct.pack("<II", len(data), 6 + 16 * len(es) + len(body))
    body += data
with open(out + "/icon.ico", "wb") as f:
    f.write(head + body)
