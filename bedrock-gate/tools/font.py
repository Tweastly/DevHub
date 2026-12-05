"""Draws the gate pack's fonts with DevHub's own font (Instrument Sans, assets/fonts), active
only in the gate's world:

- `pack/font/default8.png`, the game's bitmap font (weight 500), used by the form's labels
  (font_type "default");
- `pack/font/glyph_E8.png`, the same letters in bold (weight 700) for the title: U+E800 +
  the Latin-1 code of a letter (the gate writes the title with them, `bold`).

    pip install pillow fonttools brotli
    python3 tools/font.py   # from bedrock-gate/

The page is the game's 16 x 16 grid, in the order of its characters (Java's old ascii.png
order: accented capitals, then ASCII, then code page 437). Each cell is 64 px for 8 font
units. The game takes a glyph's width from its rightmost drawn column and adds one unit
(8 px) between letters, whatever the letters' size: the letters are drawn as large as a cell
allows (capitals 46 px, baseline at 50 px), so that this gap is close to the font's own. A
glyph that would not fit (accented capitals, W) is shrunk to fit. The space, otherwise as
wide as the game's own, gets an invisible pixel that gives it Instrument Sans' width.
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
BASE = 50  # baseline, from the top of a cell
CAP = 46  # height of a capital
OUT_BOLD = os.path.join(HERE, "..", "pack", "font", "glyph_E8.png")


def font(name, weight):
    f = TTFont(os.path.join(FONTS, f"instrument-sans-{name}.woff2"))
    f.flavor = None
    buf = io.BytesIO()
    f.save(buf)
    cmap = set(f.getBestCmap())
    units, cap = f["head"].unitsPerEm, f["OS/2"].sCapHeight
    size = round(CAP * units / cap)
    buf.seek(0)
    pil = ImageFont.truetype(buf, size)
    pil.set_variation_by_axes([weight])
    return cmap, pil


def glyph(ch, fonts):
    """The letter in a cell: left edge at x = 0, baseline at BASE, shrunk if it overflows."""
    pil = next((p for cmap, p in fonts if ord(ch) in cmap), None)
    if pil is None:
        return None
    big = Image.new("L", (CELL * 3, CELL * 3), 0)
    d = ImageDraw.Draw(big)
    d.text((CELL, CELL + BASE), ch, font=pil, fill=255, anchor="ls")
    box = big.getbbox()
    if box is None:
        return None
    ink = big.crop(box)
    left, top, right, bottom = box[0] - CELL, box[1] - CELL, box[2] - CELL, box[3] - CELL
    # Shrink about the baseline until it fits: room above (BASE), below (CELL - BASE), across.
    k = min(1.0, BASE / max(1, -top + BASE) if top < 0 else 1.0)
    if bottom > CELL:
        k = min(k, (CELL - BASE) / (bottom - BASE))
    if (right - left) * k > CELL - 1:
        k = min(k, (CELL - 1) / (right - left))
    if k < 1:
        ink = ink.resize((max(1, round(ink.width * k)), max(1, round(ink.height * k))), Image.LANCZOS)
        top = BASE - round((BASE - top) * k)
    cell = Image.new("L", (CELL, CELL), 0)
    cell.paste(ink, (0, max(0, top)))
    return cell


def space(fonts):
    """A space as wide as Instrument Sans' (minus the game's gap), marked by one pixel."""
    pil = fonts[0][1]
    width = round(pil.getlength(" ")) - CELL // 8
    cell = Image.new("L", (CELL, CELL), 0)
    cell.putpixel((max(0, width - 1), BASE - 1), 1)
    return cell


def page(chars, fonts):
    out = Image.new("RGBA", (CELL * 16, CELL * 16), (0, 0, 0, 0))
    for i, ch in enumerate(chars):
        if ch == "\0":
            continue
        cell = space(fonts) if ch == " " else glyph(ch, fonts)
        if cell is None:
            continue
        white = Image.new("RGBA", (CELL, CELL), (255, 255, 255, 0))
        white.putalpha(cell)
        out.paste(white, ((i % 16) * CELL, (i // 16) * CELL))
    return out


def main():
    os.makedirs(os.path.dirname(OUT), exist_ok=True)
    page(CHARS, [font("latin", 500), font("latin-ext", 500)]).save(OUT, optimize=True)
    latin1 = "".join(chr(c) if 0x20 <= c < 0x7F or c >= 0xA0 else "\0" for c in range(256))
    page(latin1, [font("latin", 700), font("latin-ext", 700)]).save(OUT_BOLD, optimize=True)


if __name__ == "__main__":
    main()
