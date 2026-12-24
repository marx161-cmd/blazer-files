#!/usr/bin/env python3
"""Preview of "fonts from Lawnchair" in the browser tree, drawn on comrade.

Places (tree layer 0) in Lawnchair's heading-medium font, everything else in
its body font (logic/TextRoles.kt), layer colours from app/build/layer-colours.txt
(written by LayerColourTest).  Left column: the system font (no Lawnchair).

    python3 tools/fonts_preview.py HEADING_MEDIUM.ttf BODY.ttf [out.png]

The font files are passed by path (never committed: third-party licences).
"""
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).resolve().parent
TABLE = HERE.parent / "app/build/layer-colours.txt"
HEAD, BODY = sys.argv[1], sys.argv[2]
OUT = Path(sys.argv[3]) if len(sys.argv) > 3 else Path.home() / "drop/blazer_fonts_preview.png"
SYSTEM = next(p for p in ("/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
                          "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf") if Path(p).exists())

ROWS = [
    (0, "Internal storage", "", True),
    (0, "Termux home", "uid 0 via blazer-rootd", True),
    (1, "tmp", "13 items  24/12/2026 20:23", True),
    (1, "shaders", "400 items  23/12/2026 04:43", True),
    (2, "backdrops", "26 items  07/12/2026 04:30", True),
    (2, "Old", "54 items  22/11/2026 06:29", True),
    (3, "worms-fable-v7.glsl", "71.0 KB  19/10/2026 06:04", False),
    (3, "worms-fable-v7-noconf.glsl", "69.8 KB  19/10/2026 06:04", False),
    (4, "layer 4 (and deeper)", "", True),
]
STRIP = ["Up", "Sort", "Grid", "Refresh", "New", "Copy", "Move", "Rename"]


def rgb(h):
    v = int(h.lstrip("#"), 16) & 0xFFFFFF
    return (v >> 16 & 255, v >> 8 & 255, v & 255)


def colours():
    out, bg = {}, None
    for line in TABLE.read_text().splitlines():
        if line.startswith("#") or not line.strip():
            continue
        style, depth, argb, bgs = line.split()
        if style == "GLASS":
            out[int(depth)] = rgb(argb)
            bg = rgb(bgs.split(",")[1])  # glass row over a dark wallpaper
    return out, bg


def column(d, x0, w, h, layer, bg, head_font, body_font, title):
    f = lambda p, s: ImageFont.truetype(p, s)
    d.rectangle([x0, 0, x0 + w - 1, h], fill=bg)
    d.text((x0 + 14, 14), title, fill=(255, 255, 255), font=f(SYSTEM, 22))
    d.text((x0 + 14, 56), "Files", fill=(255, 255, 255), font=f(body_font, 30))
    d.text((x0 + 14, 104), "root:/data/data/com.termux/files/home/shaders/Old",
           fill=rgb("FF2D55"), font=f(body_font, 17))
    sec = (0xD6, 0xF0, 0xF5)
    y, rowh, strip_w = 140, 78, 110
    for depth, name, sub, folder in ROWS:
        c = layer[min(depth, max(layer))]
        x = x0 + 14 + depth * 30
        cy = y + rowh // 2
        r = 20
        d.ellipse([x, cy - r, x + 2 * r, cy + r], outline=c, width=3)
        if folder:
            d.rectangle([x + 10, cy - 7, x + 30, cy + 9], outline=c, width=3)
        else:
            d.rectangle([x + 13, cy - 10, x + 27, cy + 10], outline=c, width=3)
        tx = x + 2 * r + 14
        nf = f(head_font if depth == 0 else body_font, 27)
        d.text((tx, y + (8 if sub else 22)), name, fill=c, font=nf)
        if sub:
            d.text((tx, y + 46), sub, fill=sec, font=f(body_font, 18))
        y += rowh
    sx = x0 + w - strip_w
    d.line([sx, 140, sx, h], fill=(70, 90, 95), width=1)
    for i, label in enumerate(STRIP):
        d.text((sx + 18, 160 + i * 70), label, fill=(255, 255, 255), font=f(body_font, 20))


def main():
    layer, bg = colours()
    w, h = 820, 140 + 78 * len(ROWS) + 20
    img = Image.new("RGB", (w * 2, h), (0, 0, 0))
    d = ImageDraw.Draw(img)
    column(d, 0, w, h, layer, bg, SYSTEM, SYSTEM, "Before: system font")
    column(d, w, w, h, layer, bg, HEAD, BODY,
           f"Lawnchair: places = {Path(HEAD).stem}, rest = {Path(BODY).stem}")
    d.line([w, 0, w, h], fill=(255, 255, 255), width=2)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    img.save(OUT)
    print(OUT)


if __name__ == "__main__":
    main()
