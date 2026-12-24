#!/usr/bin/env python3
"""Preview of the tree layer colours (GlassPalette.layerColor), drawn on comrade.

Reads app/build/layer-colours.txt, which LayerColourTest writes from the Kotlin
function itself, so the picture shows exactly the ints the app uses.

    ./gradlew :app:testDevDebugUnitTest --tests dev.blazer.files.LayerColourTest
    python3 tools/layer_colours_preview.py [out.png]
"""
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).resolve().parent
TABLE = HERE.parent / "app/build/layer-colours.txt"
OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else Path.home() / "drop/blazer_layer_colours.png"

# The owner's 2026-12-24 screenshot situation (four layers), then deeper rows.
ROWS = [
    (0, "Favourites", "7 folders", True),
    (0, "Internal storage", "", True),
    (0, "Termux home", "uid 0 via blazer-rootd", True),
    (1, "tmp", "13 items  24/12/2026 20:23", True),
    (1, "shaders", "400 items  23/12/2026 04:43", True),
    (2, "backdrops", "26 items  07/12/2026 04:30", True),
    (2, "Old", "54 items  22/11/2026 06:29", True),
    (3, "worms-fable-v7.glsl", "71.0 KB  19/10/2026 06:04", False),
    (4, "layer 4 (last)", "", True),
    (5, "layer 5 = 4", "", False),
]

SECONDARY = {"GLASS": 0xD6F0F5, "LIGHT": 0x5F6368, "DARK": 0xB7CDD4, "OLED": 0xA9C1C8}


def rgb(h):
    v = int(h.lstrip("#"), 16) & 0xFFFFFF
    return (v >> 16 & 255, v >> 8 & 255, v & 255)


def load():
    colours, bgs = {}, {}
    for line in TABLE.read_text().splitlines():
        if line.startswith("#") or not line.strip():
            continue
        style, depth, argb, bg = line.split()
        colours[(style, int(depth))] = argb
        bgs[style] = bg.split(",")
    return colours, bgs


def font(size):
    for p in ("/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
              "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf"):
        if Path(p).exists():
            return ImageFont.truetype(p, size)
    return ImageFont.load_default()


def main():
    colours, bgs = load()
    columns = [("GLASS", bgs["GLASS"][1], "Glass, dark wallpaper"),
               ("GLASS", bgs["GLASS"][0], "Glass, WHITE wallpaper (3:1 floor)"),
               ("LIGHT", bgs["LIGHT"][0], "Light"),
               ("DARK", bgs["DARK"][0], "Dark (and System at night)"),
               ("OLED", bgs["OLED"][0], "OLED")]
    colw, rowh, head = 640, 74, 60
    img = Image.new("RGB", (colw * len(columns), head + rowh * len(ROWS)), (20, 20, 20))
    d = ImageDraw.Draw(img)
    fname, fsub, fhead = font(26), font(17), font(20)
    for ci, (style, bg, title) in enumerate(columns):
        x0 = ci * colw
        d.rectangle([x0, 0, x0 + colw - 1, img.height], fill=rgb(bg))
        d.text((x0 + 12, 16), title, fill=(255, 255, 255) if style != "LIGHT" else (30, 30, 30), font=fhead)
        for ri, (depth, name, sub, folder) in enumerate(ROWS):
            c = rgb(colours[(style, min(depth, 10))])
            y = head + ri * rowh
            x = x0 + 14 + depth * 30
            cy = y + rowh // 2
            r = 20
            # Icon: a ring with a glyph (folder bar or file page) in the layer colour.
            d.ellipse([x, cy - r, x + 2 * r, cy + r], outline=c, width=3)
            if folder:
                d.rectangle([x + 10, cy - 7, x + 30, cy + 9], outline=c, width=3)
            else:
                d.rectangle([x + 13, cy - 10, x + 27, cy + 10], outline=c, width=3)
            tx = x + 2 * r + 14
            d.text((tx, y + (10 if sub else 22)), name, fill=c, font=fname)
            if sub:
                d.text((tx, y + 44), sub, fill=rgb("%06X" % SECONDARY[style]), font=fsub)
            d.text((x0 + colw - 92, cy - 9), colours[(style, min(depth, 10))][3:],
                   fill=c, font=fsub)
    OUT.parent.mkdir(parents=True, exist_ok=True)
    img.save(OUT)
    print(OUT)


if __name__ == "__main__":
    main()
