"""Draws the gate pack's font, `pack/font/default8.png`, with DevHub's own font (Instrument
Sans, assets/fonts): the game's bitmap font, used by the form's labels (font_type
"default") and active only in the gate's world.

    pip install pillow fonttools brotli
    python3 tools/font.py   # from bedrock-gate/

The page is the game's 16 x 16 grid, in the order of its characters (Java's old ascii.png
order: accented capitals, then ASCII, then code page 437). Each cell is 64 px for 8 font
units; the game takes a glyph's width from its rightmost drawn column. Baseline at 51 px,
capitals 38 px high, so that accents above them, descenders below and the widest letters fit in a cell.
"""
import io
import os

from fontTools.ttLib import TTFont
from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
FONTS = os.path.join(HERE, "..", "..", "assets", "fonts")
OUT = os.path.join(HERE, "..", "pack", "font", "default8.png")

CHARS = (
    "ÀÁÂÈÊËÍÓÔÕÚßãõğİıŒœŞşŴŵžȇ\0\0\0\0\0\0\0"
    " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~\0"
    "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»"
    "░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀"
    "αβΓπΣσμτΦΘΩδ∞∅∈∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\0"
)
assert len(CHARS) == 256, len(CHARS)

CELL = 64
BASE = 51  # baseline, from the top of a cell
CAP = 38  # height of a capital: room above for accents, and for W or M across


def font(name):
    f = TTFont(os.path.join(FONTS, f"instrument-sans-{name}.woff2"))
    f.flavor = None
    buf = io.BytesIO()
    f.save(buf)
    cmap = set(f.getBestCmap())
    units, cap = f["head"].unitsPerEm, f["OS/2"].sCapHeight
    size = round(CAP * units / cap)
    buf.seek(0)
    pil = ImageFont.truetype(buf, size)
    pil.set_variation_by_axes([500])
    return cmap, pil


def main():
    fonts = [font("latin"), font("latin-ext")]
    page = Image.new("RGBA", (CELL * 16, CELL * 16), (0, 0, 0, 0))
    for i, ch in enumerate(CHARS):
        if ch in "\0 ":
            continue
        pil = next((p for cmap, p in fonts if ord(ch) in cmap), None)
        if pil is None:
            continue
        glyph = Image.new("L", (CELL * 2, CELL * 2), 0)
        d = ImageDraw.Draw(glyph)
        # Left edge at x = 0 of the cell, baseline at BASE.
        left = d.textbbox((0, 0), ch, font=pil, anchor="ls")[0]
        d.text((-left, BASE), ch, font=pil, fill=255, anchor="ls")
        box = glyph.getbbox()
        if box and (box[2] > CELL or box[1] < 0 or box[3] > CELL):
            print(f"{ch!r} doesn't fit in its cell: {box}")
        glyph = glyph.crop((0, 0, CELL, CELL))
        white = Image.new("RGBA", (CELL, CELL), (255, 255, 255, 0))
        white.putalpha(glyph)
        page.paste(white, ((i % 16) * CELL, (i // 16) * CELL))
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    page.save(OUT, optimize=True)


if __name__ == "__main__":
    main()
