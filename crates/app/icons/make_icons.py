"""Draws the Cut'n'Duck icon and writes every size the app and its installers need.
Run: python3 make_icons.py (needs Pillow).

The duck is drawn with waveform bars, green like the voice in the app, with an amber bill like
the ducking line; one bar is cut out between the tail and the body. Smaller sizes use fewer,
thicker bars so the duck still reads on a taskbar.
"""

import base64
import io
import os
import re
from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).parent
BG = "#1a1d24"
GREEN = "#5fd39a"  # the voice in the app
AMBER = "#ffb347"  # the ducking line in the app
S = 1024  # drawn at this size, then scaled down
UI = HERE.parent.parent.parent / "ui" / "index.html"  # shows the icon in its heading
# a look at every size, light and dark; not part of the app
PREVIEW = Path(os.environ.get("ICON_PREVIEW", HERE / "preview.png"))


def silhouette(bill: bool) -> Image.Image:
    """The duck's outline (white on black), facing right: body, tail and head, or the bill."""
    m = Image.new("L", (S, S), 0)
    d = ImageDraw.Draw(m)
    if bill:
        d.rounded_rectangle((770, 330, 940, 420), radius=40, fill=255)
    else:
        d.polygon([(200, 600), (140, 400), (350, 520)], fill=255)  # tail
        d.ellipse((180, 470, 800, 800), fill=255)  # body
        d.ellipse((520, 215, 800, 495), fill=255)  # head
    return m


def columns(mask: Image.Image, xs) -> dict[int, tuple[int, int]]:
    """Top and bottom of the mask in each column x."""
    px = mask.load()
    out = {}
    for x in xs:
        ys = [y for y in range(0, S, 2) if px[x, y]]
        if ys:
            out[x] = (min(ys), max(ys))
    return out


def draw(step: int, width: int, cut: int, min_height: int) -> Image.Image:
    """`step`: distance between bars, `width`: bar width, `cut`: which bar is cut out,
    `min_height`: shorter bars (the tip of the tail) are left out."""
    im = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle((32, 32, S - 32, S - 32), radius=200, fill=BG)
    k, ox, oy = 0.8, S * 0.1 - 10, S * 0.1 + 30  # the duck at 80 %, centred
    xs = range(150, 950, step)
    body, bill = columns(silhouette(False), xs), columns(silhouette(True), xs)

    def bar(x, top, bottom, colour):
        cx = ox + x * k
        d.rounded_rectangle((cx - width * k / 2, oy + top * k, cx + width * k / 2, oy + bottom * k),
                            radius=width * k / 2, fill=colour)

    for i, x in enumerate(xs):
        if x in body:
            top, bottom = body[x]
            if i != cut and bottom - top >= min_height:
                bar(x, top, bottom, GREEN)
        elif x in bill:  # only past the head, so no bar is half green, half amber
            bar(x, *bill[x], AMBER)
    # the eye
    ex, ey, r = ox + 672 * k, oy + 330 * k, 30 * k
    d.ellipse((ex - r, ey - r, ex + r, ey + r), fill=BG)
    return im


def main():
    big = draw(step=48, width=30, cut=7, min_height=120)
    small = draw(step=64, width=42, cut=5, min_height=120)

    def at(n):
        return (small if n <= 48 else big).resize((n, n), Image.LANCZOS)

    for n in [32, 64, 128, 256, 512]:
        at(n).save(HERE / f"{n}x{n}.png")
    at(256).save(HERE / "128x128@2x.png")
    at(512).save(HERE / "icon.png")
    # Windows: every size in one file; the small ones get the bolder drawing
    sizes = [16, 24, 32, 48, 64, 128, 256]
    at(256).save(HERE / "icon.ico", sizes=[(n, n) for n in sizes], append_images=[at(n) for n in sizes])
    big.resize((1024, 1024), Image.LANCZOS).save(HERE / "icon.icns")  # macOS
    # the copy in the page's heading
    png = io.BytesIO()
    at(64).save(png, "PNG")
    src = "data:image/png;base64," + base64.b64encode(png.getvalue()).decode()
    page = UI.read_text(encoding="utf-8")
    new = re.sub(r'(<img class="logo" alt="" src=")[^"]*', lambda m: m.group(1) + src, page)
    if new == page and src not in page:
        raise SystemExit("ui/index.html: no heading logo to update")
    UI.write_text(new, encoding="utf-8")
    prev = Image.new("RGBA", (700, 560), "#f3f3f3")
    ImageDraw.Draw(prev).rectangle((0, 280, 700, 560), fill="#202020")
    for row in (0, 280):
        xpos = 10
        for n in [256, 128, 64, 48, 32, 24, 16]:
            prev.paste(at(n), (xpos, row + 270 - n), at(n))
            xpos += n + 14
    prev.save(PREVIEW)


if __name__ == "__main__":
    main()
