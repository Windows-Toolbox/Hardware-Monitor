"""Draws assets/icon.ico: a processor with a pulse line on dark blue ("Chip mit Puls", chosen by the user on
2026-12-20 from six proposals) – in every size Windows asks for. Drawn large and shrunk, so the small sizes stay
smooth; up to 24 px the chip loses its pins and gets thicker lines, else they would blur into a grey frame.

Run from anywhere: python tools/make_icon.py (needs Pillow). The exe gets the icon at its next build.
"""
from pathlib import Path

from PIL import Image, ImageDraw

BIG = 1024
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
GROUND = (0x17, 0x23, 0x30, 255)
CHIP = (0x22, 0x36, 0x4C, 255)
EDGE = (0x8A, 0xA0, 0xB6, 255)
PULSE = (0x4A, 0xDE, 0x80, 255)


def at(x: float, y: float) -> tuple[float, float]:
    return (x * BIG, y * BIG)


def line(d: ImageDraw.ImageDraw, points: list[tuple[float, float]], color, width: float) -> None:
    """A line through the points, round at its ends and corners."""
    pts = [at(*p) for p in points]
    d.line(pts, fill=color, width=int(width * BIG), joint="curve")
    r = width * BIG / 2
    for x, y in (pts[0], pts[-1]):
        d.ellipse([x - r, y - r, x + r, y + r], fill=color)


def chip(size: int) -> Image.Image:
    img = Image.new("RGBA", (BIG, BIG), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    small = size <= 24
    # The ground: a rounded square, with a little room around it from 32 px on (like the Toolbox's other programs).
    m = 0.0 if small else 0.03
    d.rounded_rectangle([at(m, m), at(1 - m, 1 - m)], radius=BIG * 0.2, fill=GROUND)
    edge = 0.17 if small else 0.24
    if not small:
        # Three pins on each side.
        for k in (0.38, 0.5, 0.62):
            for a, b in (((k, edge - 0.1), (k, edge)), ((k, 1 - edge), (k, 1 - edge + 0.1)),
                         ((edge - 0.1, k), (edge, k)), ((1 - edge, k), (1 - edge + 0.1, k))):
                line(d, [a, b], EDGE, 0.04)
    d.rounded_rectangle([at(edge, edge), at(1 - edge, 1 - edge)], radius=BIG * 0.07, fill=CHIP, outline=EDGE,
                        width=int((0.085 if small else 0.045) * BIG))
    if small:
        line(d, [(0.27, 0.55), (0.40, 0.55), (0.48, 0.33), (0.56, 0.70), (0.63, 0.55), (0.73, 0.55)], PULSE, 0.10)
    else:
        line(d, [(0.32, 0.54), (0.41, 0.54), (0.47, 0.38), (0.54, 0.66), (0.60, 0.50), (0.64, 0.54), (0.68, 0.54)], PULSE, 0.055)
    return img.resize((size, size), Image.LANCZOS)


def main() -> None:
    out = Path(__file__).resolve().parent.parent / "assets" / "icon.ico"
    images = [chip(s) for s in SIZES]
    images[-1].save(out, format="ICO", sizes=[(s, s) for s in SIZES], append_images=images[:-1])
    print(out)


if __name__ == "__main__":
    main()
