"""Draws the icon of the Mac application, a camera aperture: python icon.py [OUT.png]

Only the standard library. Its result, icon.png, is kept beside: run it again after a change.
"""
import math
import pathlib
import struct
import sys
import zlib

SIZE = 1024
# macOS leaves a margin around the rounded square.
HALF, CORNER = 412, 186
TOP, BOTTOM = (58, 58, 60), (30, 30, 32)
LIGHT, DARK = (250, 170, 84), (206, 112, 34)
RIM, OPENING, SEAM = 300, 118, 9


def blend(under, over, part):
    return tuple(u + (o - u) * part for u, o in zip(under, over))


def cover(distance):
    """Part of a pixel inside a shape whose edge is at this distance (negative: inside)."""
    return min(1.0, max(0.0, 0.5 - distance))


def pixel(x, y):
    # Rounded square.
    qx, qy = abs(x) - HALF + CORNER, abs(y) - HALF + CORNER
    square = math.hypot(max(qx, 0), max(qy, 0)) + min(max(qx, qy), 0) - CORNER
    alpha = cover(square)
    if alpha == 0:
        return (0, 0, 0, 0)
    ground = blend(TOP, BOTTOM, (y + HALF) / (2 * HALF))
    color = ground
    r = math.hypot(x, y)
    if r < RIM + 1:
        # Six blades: each edge of the opening goes on as a seam up to the rim.
        inside, seam = -math.inf, math.inf
        for k in range(6):
            a = math.radians(60 * k + 12)
            across = x * math.cos(a) + y * math.sin(a) - OPENING
            along = -x * math.sin(a) + y * math.cos(a) - OPENING * math.tan(math.pi / 6)
            inside = max(inside, across)
            seam = min(seam, abs(across) if along > 0 else math.hypot(across, along))
        blade = blend(LIGHT, DARK, (y + RIM) / (2 * RIM))
        blade = blend(ground, blade, cover(SEAM - seam))
        color = blend(ground, blend(ground, blade, cover(SEAM - inside)), cover(r - RIM))
    return (*(round(c) for c in color), round(255 * alpha))


def main(out):
    rows = bytearray()
    for j in range(SIZE):
        rows.append(0)
        for i in range(SIZE):
            rows += bytes(pixel(i + 0.5 - SIZE / 2, j + 0.5 - SIZE / 2))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)
    out.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(rows), 9)) + chunk(b"IEND", b""))


if __name__ == "__main__":
    main(pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else pathlib.Path(__file__).with_name("icon.png"))
