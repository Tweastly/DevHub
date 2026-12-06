//! The gate's full-screen menu for a refused Java player, like the Bedrock gate's: the
//! dialog of the configuration phase (no world: the whole screen is DevHub's), in two
//! columns, with the texts on the left and the QR code on a card on the right.
//!
//! Laid out like the Bedrock gate's: logo, title and intro, the link in a box as wide as
//! the column, three numbered steps, the QR card as tall as the column on the right, then
//! the buttons side by side under it: the dialog's own (`multi_action`, without exit
//! button), « J'ai ouvert l'accès » orange (a picture behind its label), « Ouvrir le lien »
//! (the game asks, then opens the browser) and « Fermer ». A click on a text of the dialog
//! does nothing (tried: buttons drawn in the text, with `click_event`, in 26.3).
//!
//! A dialog stacks its texts and centres each line, so the two columns are laid out by
//! hand, on the 9-pixel rows of one text: every row is exactly `W` wide, made of the pack's
//! own fonts (Instrument Sans and JetBrains Mono as TrueType, DevHub's pictures as bitmap
//! glyphs) and of space characters of known widths (`pad`) that put each piece at its place.
//! A text in the game's language comes from the pack's language files, padded there for
//! that language (`Cell`), so the row keeps its width whatever the language. Widths are
//! those the game computes: each font's advances (`Ttf`), rounded to the pixel at the
//! size it draws at (`SIZE` × `OVERSAMPLE`).

use super::super::Refusal;
use crate::portguard::qr::{rgba_png, tinted_png, Qr};
use serde_json::{json, Value};
use std::sync::LazyLock;

/// Width of the left column, the gap, the card (GUI pixels), and of every row.
const L: f32 = 236.0;
const G: f32 = 24.0;
/// The card, square, taller than the left column like Bedrock's (Mathéo): from
/// `CARD_ABOVE` over the body's top (inside the text widget's padding of 4) down to the
/// bottom of a second row of buttons under the first, with the countdown in its bottom
/// part, under the QR code's white square. The body is `ROWS` × 9 high, the buttons start
/// `BODY_TO_BUTTONS` under it and their rows are `ROW_GAP` apart (measured in 26.3), so
/// the card is drawn from the last button of the second row (`card_label`), not from the
/// body: the body's text cannot draw over the buttons, which come after it.
const CARD: f32 = (ROWS * 9) as f32 + BODY_TO_BUTTONS + 2.0 * 20.0 + ROW_GAP + CARD_ABOVE;
const CARD_ABOVE: f32 = 3.0;
const BODY_TO_BUTTONS: f32 = 14.0;
const ROW_GAP: f32 = 2.0;
/// The card's top above its button's label row (that row's text sits on pixel 7, and
/// starts 6 under the button's top).
const CARD_ASCENT: i32 = (CARD - 20.0 + 13.0) as i32;
const W: f32 = L + G + CARD;
/// The dialog's buttons, side by side under the body (the game centres each row, with
/// `BUTTON_GAP` between): « J'ai ouvert l'accès » and « Fermer » under the steps, as on
/// Bedrock, then an unseen button under the card (without it the game would centre the two
/// buttons under the whole menu); a second row of three unseen buttons, the last one
/// drawing the card (drawn after the first row, so over it); and on a row of its own,
/// centred under the whole menu like Bedrock's foot, lower than the card, « Protégé par
/// DevHub » alone (choices of Mathéo). The unseen ones have no action (a click does
/// nothing), and their label starts with a picture of the menu's background a little wider
/// than the button (`MASK`, `GAP_MASK`), so only the text shows.
const BUTTON_GAP: f32 = 2.0;
const BUTTON: f32 = (L - BUTTON_GAP) / 2.0;
/// The unseen button: from the left column's end to the menu's (under the gap and the card).
const SPACER_W: f32 = W - L - BUTTON_GAP;
const CLOSE_W: f32 = BUTTON;
const FOOT_W: f32 = CARD;
const MASK: char = '\u{E00A}';
/// The mask overlaps its button by 2 on each side: the label does not start exactly where
/// DevHub counts, and the button's left edge showed (orange under the pointer, seen in 26.3:
/// a button without action is still drawn as a live one).
const MASK_W: f32 = FOOT_W + 4.0;
/// The same, for the second row's two buttons under the left column.
const GAP_MASK: char = '\u{E00B}';
const GAP_MASK_W: f32 = BUTTON + 4.0;
/// The game draws a white frame around the body when it has the focus (a click on the
/// menu outside a button, or Tab), a line of 1 at the text widget's edges: `W` + 40 wide,
/// from 4 over the body's top to 3 under its last row (seen in 26.3). Mathéo wants it gone,
/// and its colour is not the pack's: the card's label, drawn after the body, covers its
/// lines with the menu's background first (`FRAME_COVER`, four pictures side by side, a
/// picture being at most `MAX_TEX` wide), 3 thick to allow for a pixel either way. Nothing
/// else of the menu is there, so they show nothing when the body has no focus.
const FRAME_COVER: [char; 4] = ['\u{E00C}', '\u{E00D}', '\u{E00E}', '\u{E00F}'];
const COVER_W: f32 = 129.0;
/// Where the covers start (from the rows' start), and their height: from 5 over the
/// body's top (2 over the card's), on the card label's row.
const COVER_LEFT: f32 = -22.0;
const COVER_H: i32 = CARD_ASCENT + 2;
/// Rows of the menu's body (9 pixels each): with the buttons under it, it fits a 1080p
/// screen at interface scale 4 (270 high, the dialog's header and footer take 33 each),
/// without scrolling.
const ROWS: usize = 17;
/// Where the steps' texts start (after their numbered circle) and the link (in its box).
const STEP_TEXT: f32 = 17.0;
const LINK_PAD: f32 = 8.0;
/// The pictures are drawn at 4 texture pixels per GUI pixel: 1:1 at GUI scale 4 (1080p).
/// The largest side of a glyph's picture: the game packs glyphs on 256-pixel pages and
/// leaves out (missing-glyph box) a picture that does not fit one.
const MAX_TEX: f32 = 248.0;
const OVERSAMPLE: f32 = 4.0;

pub const ORANGE: &str = "#E0844F";
const TEXT: &str = "#ECECEC";
const DIM: &str = "#A9A9A9";
const STEP: &str = "#C9C9C9";
const DARK: &str = "#111111";
const BUSY: &str = "#AE6A44";
const WHEEL_RING: &str = "#6E4126";
const WHEEL_ARC: &str = "#111111";

// Bitmap glyphs (in every font of the pack, before the TrueType one).
const LOGO: char = '\u{E001}';
const QR_CARD: char = '\u{E002}';
/// The QR code, in the text over the card: the same pack for every player (the game keeps
/// each pack it downloads: one per QR code piled up, Mathéo). For each size of code
/// (`QR_SIZES`), one character per row of modules: a black module of that row, its picture
/// as tall as the code from its top, so every row is drawn from the card's row of text.
const QR_SIZES: [usize; 6] = [21, 25, 29, 33, 37, 41];
const QR_FILES: [&str; 6] = ["qr21", "qr25", "qr29", "qr33", "qr37", "qr41"];
const QR_BASE: u32 = 0xE100;
/// The card's white square (GUI pixels): `QR_INSET` inside the card's sides and
/// `QR_TOP` under its top (about 78 % of the card, as on Bedrock), the countdown under it,
/// on the row of the card's label (it cannot be raised: its digits are sprites).
const QR_INSET: f32 = 23.0;
const QR_TOP: f32 = 18.0;
/// The white margin around the code, in modules (at least).
const QR_QUIET: f32 = 2.0;
const QR_WHITE: f32 = CARD - 2.0 * QR_INSET;
/// The countdown's digits: sprites of the `minecraft:gui` atlas (objects, 1.21.9+, 8 × 8
/// each): the minutes (`timer_m<d>`, one per digit), still, sent with each minute; then
/// the seconds' tens and units, that the game animates by itself from the moment it loads
/// the pack (`timer_c<phase>`, `timer_d<phase % 10>`: `phase`, the seconds they show then,
/// `Timer`). So the menu is sent again once a minute only (every second, it closed the
/// game's confirmation of « Ouvrir › », Mathéo), and the label's width never changes (with
/// the font's digits, the card moved by a pixel every second, seen in 26.3). The digits
/// look like the text around them (« pas la même taille », « même espacement », Mathéo):
/// drawn from `assets/minecraft/timer_glyphs.raw` (Instrument Sans at the text's size, 4
/// pixels per GUI pixel, the pen on the frame's left edge, the baseline on its bottom, the
/// bottom of a sprite's box being one under the text's baseline, seen in 26.3), each sprite
/// followed by spaces that bring the pen back to the digit's own advance (`timer_adv`),
/// the colon written in the font itself, a plain space after the text. The seconds' tens
/// are centred in the widest's advance (`TENS_ADV`), the units take the widest's.
const TIMER_GLYPHS: &[u8] = include_bytes!("../../../../assets/minecraft/timer_glyphs.raw");

/// What the countdown under the QR code shows: `text` (« Nouveau code dans »), the minutes
/// left, and the seconds the game's animation showed when it loaded the pack (`phase`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timer<'a> {
    pub text: &'a str,
    pub minutes: u64,
    pub phase: u64,
}
const LINK_BOX: char = '\u{E003}';
/// « Ouvrir › » at the right end of the link box: a small button drawn in the text, which
/// opens the link (`open_url` click in the text). As far from the box's right edge as from
/// its top: the box is drawn 2 short of its glyph's width (seen in 26.3 at scale 3: the
/// pill touched its right border with `L - 1 - 3`).
const OPEN_PILL: char = '\u{E009}';
const PILL_W: f32 = 46.0;
const PILL_X: f32 = L - 1.0 - 3.0 - 2.0 - PILL_W;
const OPEN_BUTTON: char = '\u{E004}';
/// The open button while DevHub waits for access (darker, a wheel turning in it, no text,
/// like the Bedrock gate's), and its wheel: drawn still before 1.21.9.
const BUSY_BUTTON: char = '\u{E006}';
const WHEEL: char = '\u{E007}';
/// The same wheel on the dark transfer screen: grey ring, orange quarter.
const WHEEL_ON_DARK: char = '\u{E008}';
const WHEEL_ON_DARK_SPRITE: &str = "devhub:wheel_dark";
/// The turning wheel: a sprite of the game's interface atlas, animated by its `.mcmeta`,
/// written in the text as an object (1.21.9, protocol 773, and later). 8 pixels wide.
const WHEEL_SPRITE: &str = "devhub:wheel";
const WHEEL_W: f32 = 8.0;
const WHEEL_FRAMES: usize = 12;
/// The first protocol whose texts can hold an object (1.21.9).
pub const OBJECTS: i32 = 773;
const STEPS: [char; 3] = ['\u{E011}', '\u{E012}', '\u{E013}'];

/// A font of the pack: its id, its TrueType file and the size it is drawn at.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Font {
    Sans,
    Title,
    Mono,
}

impl Font {
    fn id(self) -> &'static str {
        match self {
            Font::Sans => "devhub:sans",
            Font::Title => "devhub:title",
            Font::Mono => "devhub:mono",
        }
    }
    fn size(self) -> f32 {
        match self {
            Font::Sans => 9.0,
            Font::Title => 22.0,
            Font::Mono => 10.0,
        }
    }
    fn file(self) -> &'static str {
        match self {
            Font::Sans => "instrument-sans.ttf",
            Font::Title => "instrument-sans-bold.ttf",
            Font::Mono => "jetbrains-mono.ttf",
        }
    }
    fn ttf(self) -> &'static Ttf {
        static SANS: LazyLock<Ttf> = LazyLock::new(|| {
            Ttf::new(include_bytes!(
                "../../../../assets/minecraft/instrument-sans.ttf"
            ))
        });
        static BOLD: LazyLock<Ttf> = LazyLock::new(|| {
            Ttf::new(include_bytes!(
                "../../../../assets/minecraft/instrument-sans-bold.ttf"
            ))
        });
        static MONO: LazyLock<Ttf> = LazyLock::new(|| {
            Ttf::new(include_bytes!(
                "../../../../assets/minecraft/jetbrains-mono.ttf"
            ))
        });
        match self {
            Font::Sans => &SANS,
            Font::Title => &BOLD,
            Font::Mono => &MONO,
        }
    }
    fn bytes(self) -> &'static [u8] {
        self.ttf().data
    }

    /// The width the game gives a text in this font (GUI pixels): pads count for theirs.
    pub fn width(self, s: &str) -> f32 {
        let px = (self.size() * OVERSAMPLE).round();
        s.chars()
            .map(|c| match space(c) {
                Some(w) => w,
                None => match glyph(c) {
                    Some(g) => g.advance(),
                    None => {
                        let t = self.ttf();
                        (t.advance(c) as f32 * px / t.upem as f32).round() / OVERSAMPLE
                    }
                },
            })
            .sum()
    }
}

// ---------- TrueType: just enough to read advances ----------

/// A TrueType font's advances: `cmap` (format 4) and `hmtx`.
pub struct Ttf {
    data: &'static [u8],
    upem: u16,
    hmetrics: u16,
    hmtx: usize,
    cmap: usize,
}

impl Ttf {
    fn new(data: &'static [u8]) -> Ttf {
        let u16_at = |o: usize| u16::from_be_bytes([data[o], data[o + 1]]);
        let u32_at =
            |o: usize| u32::from_be_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
        let table = |tag: &[u8; 4]| {
            (0..u16_at(4) as usize)
                .map(|i| 12 + 16 * i)
                .find(|&r| &data[r..r + 4] == tag)
                .map(|r| u32_at(r + 8) as usize)
                .expect("a TrueType table")
        };
        let cmap = table(b"cmap");
        let sub = (0..u16_at(cmap + 2) as usize)
            .map(|i| cmap + 4 + 8 * i)
            .find(|&r| u16_at(r) == 3 && u16_at(r + 2) == 1)
            .map(|r| cmap + u32_at(r + 4) as usize)
            .expect("a Unicode cmap");
        Ttf {
            data,
            upem: u16_at(table(b"head") + 18),
            hmetrics: u16_at(table(b"hhea") + 34),
            hmtx: table(b"hmtx"),
            cmap: sub,
        }
    }

    fn u16(&self, o: usize) -> u16 {
        u16::from_be_bytes([self.data[o], self.data[o + 1]])
    }

    fn glyph_id(&self, c: char) -> u16 {
        let c = c as u32;
        if c > 0xffff {
            return 0;
        }
        let c = c as u16;
        let t = self.cmap;
        let segs = self.u16(t + 6) as usize / 2;
        let ends = t + 14;
        let starts = ends + 2 * segs + 2;
        let deltas = starts + 2 * segs;
        let ranges = deltas + 2 * segs;
        for i in 0..segs {
            if self.u16(ends + 2 * i) < c {
                continue;
            }
            let start = self.u16(starts + 2 * i);
            if start > c {
                return 0;
            }
            let delta = self.u16(deltas + 2 * i);
            let range = self.u16(ranges + 2 * i) as usize;
            if range == 0 {
                return c.wrapping_add(delta);
            }
            let at = ranges + 2 * i + range + 2 * (c - start) as usize;
            let g = self.u16(at);
            return if g == 0 { 0 } else { g.wrapping_add(delta) };
        }
        0
    }

    /// Advance of a character, in font units.
    pub fn advance(&self, c: char) -> u16 {
        let g = self.glyph_id(c).min(self.hmetrics - 1);
        self.u16(self.hmtx + 4 * g as usize)
    }

    /// Whether the font draws this character.
    pub fn has(&self, c: char) -> bool {
        self.glyph_id(c) != 0
    }
}

// ---------- Space characters ----------

/// The pack's space characters: U+F800… move right by 2^(k−2) (¼ to 256 pixels), U+F810…
/// move left by as much.
const SPACE_STEPS: u32 = 11;

fn space(c: char) -> Option<f32> {
    let c = c as u32;
    let step = |k: u32| 2f32.powi(k as i32 - 2);
    match c {
        0xF800..=0xF80A => Some(step(c - 0xF800)),
        0xF810..=0xF81A => Some(-step(c - 0xF810)),
        _ => None,
    }
}

/// Characters that move by `w` pixels (rounded to the quarter).
pub fn pad(w: f32) -> String {
    let mut q = (w * 4.0).round() as i64;
    let base = if q < 0 { 0xF810 } else { 0xF800 };
    q = q.abs();
    let mut out = String::new();
    for k in (0..SPACE_STEPS).rev() {
        let n = 1i64 << k;
        while q >= n {
            out.push(char::from_u32(base + k).unwrap());
            q -= n;
        }
    }
    out
}

fn space_provider() -> Value {
    let mut advances = serde_json::Map::new();
    for k in 0..SPACE_STEPS {
        for (base, sign) in [(0xF800u32, 1.0f32), (0xF810, -1.0)] {
            let c = char::from_u32(base + k).unwrap();
            advances.insert(c.to_string(), json!(sign * 2f32.powi(k as i32 - 2)));
        }
    }
    json!({ "type": "space", "advances": advances })
}

// ---------- Pictures ----------

/// A bitmap glyph: its picture's file, its size on screen and how far it rises above the
/// baseline (a line's text sits on pixel 7 of its 9).
/// A size of QR code the pack draws: its index in `QR_SIZES`, its module (whole GUI
/// pixels: as large as fit with a margin of `QR_QUIET` modules), and the code's offset from the
/// white square's top-left corner.
fn qr_size(n: usize) -> Option<(usize, f32, f32)> {
    let i = QR_SIZES.iter().position(|&k| k == n)?;
    let m = (QR_WHITE / (n as f32 + 2.0 * QR_QUIET)).floor();
    Some((i, m, ((QR_WHITE - m * n as f32) / 2.0).floor()))
}

/// The character of a black module on row `y` of a code of size `QR_SIZES[i]`.
fn qr_char(i: usize, y: usize) -> char {
    char::from_u32(QR_BASE + 0x40 * i as u32 + y as u32).unwrap()
}

/// Whether the pack can draw the QR code of `qr_text` (otherwise: the squares).
pub fn draws(qr_text: &str) -> bool {
    Qr::new(qr_text, 0).is_some_and(|q| qr_size(q.width).is_some())
}

struct Glyph {
    file: &'static str,
    w: f32,
    h: f32,
    ascent: i32,
}

impl Glyph {
    /// The game moves on by the picture's width, plus one pixel.
    fn advance(&self) -> f32 {
        self.w + 1.0
    }
}

fn glyph(c: char) -> Option<Glyph> {
    let k = (c as u32).wrapping_sub(QR_BASE);
    if k < 0x40 * QR_SIZES.len() as u32 && (k % 0x40) < QR_SIZES[(k / 0x40) as usize] as u32 {
        let i = (k / 0x40) as usize;
        let (_, m, off) = qr_size(QR_SIZES[i])?;
        // Its top on the code's top: the card's top (`CARD_ASCENT`), less the inset.
        let ascent = CARD_ASCENT - QR_TOP as i32 - off as i32;
        return Some(Glyph {
            file: QR_FILES[i],
            w: m,
            h: ascent as f32,
            ascent,
        });
    }
    Some(match c {
        // Over rows 0 and 1, on row 1.
        LOGO => Glyph {
            file: "logo",
            w: 18.0,
            h: 18.0,
            ascent: 16,
        },
        // In the label of the button under it (its row starts 6 under the button's top):
        // up to `CARD_ABOVE` over the body's top, down to the button's bottom, and the menu's
        // background around it (the gap on its left, 2 on its right and under it), over the
        // button's edges (orange under the pointer).
        QR_CARD => Glyph {
            file: "card",
            w: G + CARD + 2.0,
            h: CARD + 2.0,
            ascent: CARD_ASCENT,
        },
        // As wide as the left column, centred on the text of its row.
        LINK_BOX => Glyph {
            file: "box",
            w: L - 1.0,
            h: 19.0,
            ascent: 13,
        },
        // Inside the link box: 3 from its top and bottom.
        OPEN_PILL => Glyph {
            file: "pill",
            w: PILL_W,
            h: 13.0,
            ascent: 10,
        },
        // A whole button (20 high; its label's row starts 6 below its top).
        // Behind a button's label: the whole button.
        MASK | GAP_MASK => Glyph {
            file: if c == MASK { "mask" } else { "gap_mask" },
            w: if c == MASK { MASK_W } else { GAP_MASK_W },
            h: 20.0,
            ascent: 13,
        },
        OPEN_BUTTON | BUSY_BUTTON => Glyph {
            file: if c == OPEN_BUTTON { "open" } else { "busy" },
            w: BUTTON,
            h: 20.0,
            ascent: 13,
        },
        // In the middle of the button: 8 high, rows' text sits on pixel 7 of 9.
        WHEEL | WHEEL_ON_DARK => Glyph {
            file: if c == WHEEL { "wheel" } else { "wheel_dark" },
            w: WHEEL_W,
            h: WHEEL_W,
            ascent: 7,
        },
        c if FRAME_COVER.contains(&c) => Glyph {
            file: ["cover1", "cover2", "cover3", "cover4"]
                [FRAME_COVER.iter().position(|&f| f == c).unwrap()],
            w: COVER_W,
            h: COVER_H as f32,
            ascent: COVER_H,
        },
        c if STEPS.contains(&c) => Glyph {
            file: ["step1", "step2", "step3"][STEPS.iter().position(|&s| s == c).unwrap()],
            w: 11.0,
            h: 11.0,
            ascent: 9,
        },
        _ => return None,
    })
}

/// RGBA pixels, painted with rounded rectangles.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[u8; 4]>,
}

fn rgb(hex: &str) -> [u8; 3] {
    let h = hex.trim_start_matches('#');
    let v = u32::from_str_radix(h, 16).unwrap_or(0);
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

impl Canvas {
    fn new(w: usize, h: usize) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![[0; 4]; w * h],
        }
    }

    /// A rounded rectangle (texture pixels), edges smoothed (4×4 samples a pixel).
    fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: [u8; 3]) {
        let inside = |px: f32, py: f32| {
            let cx = px.clamp(x + r, x + w - r);
            let cy = py.clamp(y + r, y + h - r);
            (px - cx).powi(2) + (py - cy).powi(2) <= r * r
                && px >= x
                && px <= x + w
                && py >= y
                && py <= y + h
        };
        let (x0, y0) = (x.floor().max(0.0) as usize, y.floor().max(0.0) as usize);
        let (x1, y1) = (
            ((x + w).ceil() as usize).min(self.w),
            ((y + h).ceil() as usize).min(self.h),
        );
        for py in y0..y1 {
            for px in x0..x1 {
                let mut n = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        n += inside(
                            px as f32 + (sx as f32 + 0.5) / 4.0,
                            py as f32 + (sy as f32 + 0.5) / 4.0,
                        ) as u32;
                    }
                }
                if n > 0 {
                    self.blend(px, py, color, n as f32 / 16.0);
                }
            }
        }
    }

    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: [u8; 3]) {
        for py in y..(y + h).min(self.h) {
            for px in x..(x + w).min(self.w) {
                self.blend(px, py, color, 1.0);
            }
        }
    }

    fn blend(&mut self, x: usize, y: usize, c: [u8; 3], a: f32) {
        let d = &mut self.px[y * self.w + x];
        let da = d[3] as f32 / 255.0;
        let oa = a + da * (1.0 - a);
        if oa <= 0.0 {
            return;
        }
        for i in 0..3 {
            d[i] = ((c[i] as f32 * a + d[i] as f32 * da * (1.0 - a)) / oa).round() as u8;
        }
        d[3] = (oa * 255.0).round() as u8;
    }

    fn png(&self) -> Vec<u8> {
        rgba_png(self.w as u32, self.h as u32, &self.px.concat())
    }
}

/// The size of a glyph's picture for `w`×`h` on screen: up to four texture pixels per
/// screen pixel (sharp at large interface scales), never past `MAX_TEX`, and with the
/// proportions the game turns back into exactly `w` (`round(tex_w·h/tex_h)`).
fn tex_size(w: f32, h: f32) -> (usize, usize, f32) {
    let mut th = (h * (MAX_TEX / w.max(h)).min(4.0)).floor().max(h);
    while th > h && (w * th / h).round().max(th) > MAX_TEX {
        th -= 1.0;
    }
    let tw = (w * th / h).round();
    (tw as usize, th as usize, th / h)
}

/// A box with a border of one screen pixel: `border` color around, `fill` inside, its
/// corners rounded by `r` screen pixels; `f` texture pixels per screen pixel.
fn bordered(w: usize, h: usize, f: f32, r: f32, fill: &str, border: &str) -> Canvas {
    let mut c = Canvas::new(w, h);
    let (w, h, r) = (w as f32, h as f32, r * f);
    c.round_rect(0.0, 0.0, w, h, r, rgb(border));
    c.round_rect(f, f, w - 2.0 * f, h - 2.0 * f, r - f, rgb(fill));
    c
}

/// The QR code's white square, on a dark card, on the menu's background (the gap on its
/// left, 2 on its right: it hides the buttons under it).
fn card_png() -> Vec<u8> {
    let (tw, th, f) = tex_size(G + CARD + 2.0, CARD + 2.0);
    let mut c = Canvas::new(tw, th);
    c.rect(0, 0, tw, th, rgb("#121212"));
    // Down to the next row of buttons (2 lower than the square): room under the countdown.
    let (x, side, tall) = (G * f, CARD * f, th as f32);
    c.round_rect(x, 0.0, side, tall, 7.5 * f, rgb("#2A2A2A"));
    c.round_rect(
        x + f,
        f,
        side - 2.0 * f,
        tall - 2.0 * f,
        6.5 * f,
        rgb("#1B1B1B"),
    );
    c.round_rect(
        x + QR_INSET * f,
        QR_TOP * f,
        QR_WHITE * f,
        QR_WHITE * f,
        3.0 * f,
        [255; 3],
    );
    // The modules: in the text (`Row::qr`).
    c.png()
}

/// A rounded box of `w`×`h` on screen, as a glyph's picture.
fn panel_png(w: f32, h: f32, fill: &str, border: &str) -> Vec<u8> {
    let (tw, th, f) = tex_size(w, h);
    bordered(tw, th, f, 3.0, fill, border).png()
}

/// The wheel: `frames` squares of 32 pixels one above the other (an animation strip), a
/// faint ring with a darker quarter that turns by a frame's share each frame.
fn wheel_png(frames: usize, ring: &str, arc: &str) -> Vec<u8> {
    const S: usize = 32;
    let mut c = Canvas::new(S, S * frames);
    let (ring, arc) = (rgb(ring), rgb(arc));
    for f in 0..frames {
        let turn = f as f32 / frames as f32 * std::f32::consts::TAU;
        for y in 0..S {
            for x in 0..S {
                let mut n = [0u32; 2];
                for sy in 0..4 {
                    for sx in 0..4 {
                        let dx = x as f32 + (sx as f32 + 0.5) / 4.0 - S as f32 / 2.0;
                        let dy = y as f32 + (sy as f32 + 0.5) / 4.0 - S as f32 / 2.0;
                        let d = (dx * dx + dy * dy).sqrt();
                        if !(10.5..=15.5).contains(&d) {
                            continue;
                        }
                        let a = (dy.atan2(dx) - turn).rem_euclid(std::f32::consts::TAU);
                        n[(a < std::f32::consts::FRAC_PI_2 * 1.5) as usize] += 1;
                    }
                }
                if n[0] > 0 {
                    c.blend(x, f * S + y, ring, n[0] as f32 / 16.0);
                }
                if n[1] > 0 {
                    c.blend(x, f * S + y, arc, n[1] as f32 / 16.0);
                }
            }
        }
    }
    c.png()
}

/// Cover `i` of the body's focus frame (`FRAME_COVER`): the menu's background over the
/// frame's lines (3 thick, centred on them), transparent elsewhere.
fn cover_png(i: usize) -> Vec<u8> {
    let (w, h) = (COVER_W as usize, COVER_H as usize);
    let mut c = Canvas::new(w, h);
    let bg = rgb("#121212");
    // Rows from 5 over the body's top: the top line 4 over it, the bottom one 3 under its
    // last row.
    let bottom = ROWS * 9 + 3 + 5;
    c.rect(0, 0, w, 3, bg);
    c.rect(0, bottom - 1, w, 3, bg);
    // The left and right lines, at -20 and `W` + 19 from the rows' start.
    let left = COVER_LEFT + i as f32 * COVER_W;
    for line in [-20.0, W + 19.0] {
        let at = line - 1.0 - left;
        if at >= 0.0 && at + 3.0 <= COVER_W {
            c.rect(at as usize, 0, 3, bottom + 2, bg);
        }
    }
    c.png()
}

fn solid_png(w: usize, h: usize, color: Option<&str>) -> Vec<u8> {
    let mut c = Canvas::new(w, h);
    if let Some(color) = color {
        c.rect(0, 0, w, h, rgb(color));
    }
    c.png()
}

// ---------- Rows ----------

/// A text of the pack's language files, laid out in a span of its row: padded so that it
/// fills it (left-aligned, or centred), whatever its language.
struct Cell {
    key: &'static str,
    font: Font,
    span: (f32, f32),
    centred: bool,
}

impl Cell {
    fn value(&self, text: &str) -> String {
        let room = self.span.1 - self.span.0 - self.font.width(text);
        if self.centred {
            let before = (room / 2.0 * 4.0).round() / 4.0;
            format!("{}{text}{}", pad(before), pad(room - before))
        } else {
            format!("{text}{}", pad(room))
        }
    }
}

/// The texts, in French and in English: the game shows those of its language.
pub const TEXTS: [(&str, &str, &str); 12] = [
    ("devhub.title", "Serveur privé", "Private server"),
    (
        "devhub.intro1",
        "Ce serveur est protégé par DevHub.",
        "This server is protected by DevHub.",
    ),
    (
        "devhub.intro2",
        "Connecte-toi pour y entrer.",
        "Sign in to join it.",
    ),
    (
        "devhub.step1",
        "Ouvre ce lien, ou scanne le QR code",
        "Open this link, or scan the QR code",
    ),
    (
        "devhub.step2",
        "Connecte-toi et ouvre l'accès",
        "Sign in and open access",
    ),
    (
        "devhub.step3",
        "Le jeu te fait entrer tout seul",
        "The game lets you in by itself",
    ),
    ("devhub.open_short", "Ouvrir ›", "Open ›"),
    ("devhub.open", "J'ai ouvert l'accès", "I've opened access"),
    ("devhub.close", "Fermer", "Close"),
    ("devhub.footer", "Protégé par DevHub", "Protected by DevHub"),
    (
        "devhub.transfer.title",
        "Connexion au serveur…",
        "Connecting to the server…",
    ),
    (
        "devhub.transfer.text",
        "Tu vas être renvoyé sur le serveur. Si ton accès est ouvert, tu entres directement dans le monde.",
        "You're being sent back to the server. If your access is open, you'll go straight into the world.",
    ),
];

fn text_of(key: &str, french: bool) -> &'static str {
    let t = TEXTS.iter().find(|t| t.0 == key).expect("a known text");
    if french {
        t.1
    } else {
        t.2
    }
}

/// The cells of the menu.
fn cells() -> Vec<Cell> {
    let left = |key, font| Cell {
        key,
        font,
        span: (0.0, L),
        centred: false,
    };
    let step = |key| Cell {
        key,
        font: Font::Sans,
        span: (STEP_TEXT, L),
        centred: false,
    };
    vec![
        left("devhub.title", Font::Title),
        left("devhub.intro1", Font::Sans),
        left("devhub.intro2", Font::Sans),
        step("devhub.step1"),
        step("devhub.step2"),
        step("devhub.step3"),
        Cell {
            key: "devhub.open_short",
            font: Font::Sans,
            span: (PILL_X, PILL_X + PILL_W),
            centred: true,
        },
    ]
}

/// The pack's language file: the texts, padded to their place.
pub fn lang_file(french: bool) -> Vec<u8> {
    let mut m = serde_json::Map::new();
    for (key, f, e) in TEXTS {
        m.insert(key.into(), (if french { f } else { e }).into());
    }
    for c in cells() {
        m.insert(c.key.into(), c.value(text_of(c.key, french)).into());
    }
    let label = Font::Sans.width(text_of("devhub.open", french));
    m.insert(OPEN_BG.into(), open_bg(label).into());
    let foot = Font::Sans.width(text_of("devhub.footer", french));
    m.insert(FOOT_BG.into(), behind(MASK, MASK_W, foot).into());
    Value::Object(m).to_string().into_bytes()
}

/// A text of the language files; `fallback`: the project's language, padded the same way.
fn tr(key: &str, r: &Refusal) -> Value {
    let fr = text_of(key, true);
    let en = text_of(key, false);
    let value = |t: &str| match cells().into_iter().find(|c| c.key == key) {
        Some(c) => c.value(t),
        None => t.to_string(),
    };
    json!({ "translate": key, "fallback": value(&r.say(fr, en)) })
}

/// One row of the menu: pieces put at their place, then padded to `W`.
struct Row {
    parts: Vec<Value>,
    x: f32,
}

impl Row {
    fn new() -> Row {
        Row {
            parts: Vec::new(),
            x: 0.0,
        }
    }
    fn to(&mut self, x: f32) {
        if (x - self.x).abs() > 0.01 {
            self.parts
                .push(json!({ "text": pad(x - self.x), "font": Font::Sans.id() }));
        }
        self.x = x;
    }
    fn glyph(mut self, x: f32, c: char, width: f32) -> Row {
        self.to(x);
        self.parts
            .push(json!({ "text": c.to_string(), "font": Font::Sans.id(), "color": "white" }));
        self.x = x + width + 1.0;
        self
    }
    fn text(mut self, x: f32, s: &str, font: Font, color: &str) -> Row {
        self.to(x);
        self.parts
            .push(json!({ "text": s, "font": font.id(), "color": color }));
        self.x = x + font.width(s);
        self
    }
    fn cell(mut self, key: &str, color: &str, r: &Refusal) -> Row {
        let c = cells().into_iter().find(|c| c.key == key).expect("a cell");
        self.to(c.span.0);
        let mut t = tr(key, r);
        t["font"] = c.font.id().into();
        t["color"] = color.into();
        self.parts.push(t);
        self.x = c.span.1;
        self
    }
    /// Clicking the pieces from `from` on opens `url`.
    fn opens(mut self, from: usize, url: &str) -> Row {
        for p in &mut self.parts[from..] {
            p["click_event"] = json!({ "action": "open_url", "url": url });
        }
        self
    }
    fn end(mut self) -> Vec<Value> {
        self.to(W);
        self.parts
    }
}

/// The open button: ready, or busy (DevHub waits for access, the wheel turns).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Waiting,
    NotYet,
}

/// The menu's body: one text of `ROWS` rows.
pub fn grid(r: &Refusal) -> Value {
    let link = r.short();
    let rows: Vec<Vec<Value>> = vec![
        Row::new().end(),
        Row::new().glyph(0.0, LOGO, 18.0).end(),
        Row::new().end(),
        Row::new().end(),
        Row::new().cell("devhub.title", TEXT, r).end(),
        Row::new().end(),
        Row::new().cell("devhub.intro1", DIM, r).end(),
        Row::new().cell("devhub.intro2", DIM, r).end(),
        Row::new().end(),
        {
            let mut row =
                Row::new()
                    .glyph(0.0, LINK_BOX, L - 1.0)
                    .text(LINK_PAD, link, Font::Sans, "white");
            row.to(PILL_X);
            let from = row.parts.len();
            row.glyph(PILL_X, OPEN_PILL, PILL_W)
                .cell("devhub.open_short", TEXT, r)
                .opens(from, &r.link)
                .end()
        },
        Row::new().end(),
        Row::new()
            .glyph(0.0, STEPS[0], 11.0)
            .cell("devhub.step1", STEP, r)
            .end(),
        Row::new().end(),
        Row::new()
            .glyph(0.0, STEPS[1], 11.0)
            .cell("devhub.step2", STEP, r)
            .end(),
        Row::new().end(),
        Row::new()
            .glyph(0.0, STEPS[2], 11.0)
            .cell("devhub.step3", STEP, r)
            .end(),
        Row::new().end(),
    ];
    debug_assert_eq!(rows.len(), ROWS);
    let mut extra = Vec::new();
    for (i, row) in rows.into_iter().enumerate() {
        if i > 0 {
            extra.push(json!({ "text": "\n" }));
        }
        extra.extend(row);
    }
    json!({ "text": "", "extra": extra, "shadow_color": 0 })
}

/// The label of the last button of the second row: the card and the QR code, drawn up
/// from it (a label is not cut to its button). Its width is 0, so it starts in the middle of the
/// button; positions are counted from the rows' start, the buttons'
/// row lining up with them. The QR code: a module character for each black module (its
/// row in the character), spaces between.
fn card_label(qr: &str) -> String {
    let start = L + BUTTON_GAP + SPACER_W / 2.0;
    let mut x = start;
    let mut out = String::new();
    for (i, &c) in FRAME_COVER.iter().enumerate() {
        let at = COVER_LEFT + i as f32 * COVER_W;
        out.push_str(&pad(at - x));
        out.push(c);
        x = at + COVER_W + 1.0;
    }
    out.push_str(&pad(L - x));
    out.push(QR_CARD);
    x = L + G + CARD + 2.0 + 1.0;
    let code = Qr::new(qr, 0).and_then(|q| Some((qr_size(q.width)?, q)));
    if let Some(((i, m, off), q)) = code {
        let left = L + G + QR_INSET + off;
        for y in 0..q.width {
            for col in 0..q.width {
                if q.dark(col, y) {
                    let at = left + col as f32 * m;
                    out.push_str(&pad(at - x));
                    out.push(qr_char(i, y));
                    x = at + m + 1.0;
                }
            }
        }
    }
    out.push_str(&pad(start - x));
    out
}

/// A digit's advance in the text's font, and the colon's.
fn timer_adv(d: usize) -> f32 {
    Font::Sans.width(&d.to_string())
}

fn colon_adv() -> f32 {
    Font::Sans.width(":")
}

/// The narrowest and widest advances of the seconds' tens (0 to 5), and the widest digit's.
fn tens_min() -> f32 {
    (0..6).map(timer_adv).fold(f32::MAX, f32::min)
}

fn tens_max() -> f32 {
    (0..6).map(timer_adv).fold(0.0, f32::max)
}

fn digit_max() -> f32 {
    (0..10).map(timer_adv).fold(0.0, f32::max)
}

/// The countdown, centred on the card under the QR code's white square, after the card's
/// label (which ends where it started, the button's middle): it takes no room either.
fn countdown(t: &Timer) -> Value {
    let start = L + BUTTON_GAP + SPACER_W / 2.0;
    let sans = Font::Sans.id();
    // A sprite, then the spaces that make its advance `adv` (a sprite's is 8).
    let digit = |s: String, adv: f32| {
        (
            json!({ "type": "object", "object": "atlas", "atlas": "minecraft:gui", "sprite": s, "font": sans, "color": "white" }),
            adv,
        )
    };
    // The minutes' tens only from 10 (its width changes then, with the menu sent again).
    let mut parts = Vec::new();
    if t.minutes >= 10 {
        let d = ((t.minutes / 10) % 10) as usize;
        parts.push(digit(format!("devhub:timer_m{d}"), timer_adv(d)));
    }
    let d = (t.minutes % 10) as usize;
    parts.push(digit(format!("devhub:timer_m{d}"), timer_adv(d)));
    // The colon and the seconds' tens, then the units, moved in their sprite by the tens'
    // advance: the pen after the narrowest tens, the room for the widest.
    parts.push(digit(
        format!("devhub:timer_c{}", t.phase % 60),
        colon_adv() + tens_min(),
    ));
    parts.push(digit(
        format!("devhub:timer_d{}", t.phase % 60),
        tens_max() - tens_min() + digit_max(),
    ));
    let text = format!("{} ", t.text);
    let w = Font::Sans.width(&text) + parts.iter().map(|p| p.1).sum::<f32>();
    let before = ((L + G + CARD / 2.0 - w / 2.0 - start) * 4.0).round() / 4.0;
    let mut extra = vec![json!({ "text": format!("{}{text}", pad(before)) })];
    for (v, adv) in parts {
        extra.push(v);
        extra.push(json!({ "text": pad(adv - WHEEL_W) }));
    }
    extra.push(json!({ "text": pad(-(before + w)) }));
    json!({ "text": "", "font": sans, "color": DIM, "extra": extra })
}

/// Glyph `g`'s opacity (a digit, or 10: the colon) at `x`, `y` of its 32 × 32 frame (the
/// pen at 0, the baseline at 32).
fn timer_glyph(g: usize, x: usize, y: usize) -> u8 {
    TIMER_GLYPHS[g * 32 * 32 + y * 32 + x]
}

/// Pixels of a 32-pixel frame for `w` GUI pixels.
fn px(w: f32) -> usize {
    (w * 4.0).round().max(0.0) as usize
}

/// A countdown sprite: one 32 × 32 frame per entry of `frames`, each the glyphs it lists
/// with how far they move right (pixels of the frame).
fn timer_png(frames: &[Vec<(usize, usize)>]) -> Vec<u8> {
    let mut alpha = vec![0u8; 32 * 32 * frames.len()];
    for (i, glyphs) in frames.iter().enumerate() {
        for &(gl, dx) in glyphs {
            for y in 0..32 {
                for x in 0..32usize.saturating_sub(dx) {
                    let at = &mut alpha[(32 * i + y) * 32 + x + dx];
                    *at = (*at).max(timer_glyph(gl, x, y));
                }
            }
        }
    }
    tinted_png(32, 32 * frames.len() as u32, rgb(DIM), &alpha)
}

/// The frames of the seconds' sprites: colon and tens, and units moved by the tens'
/// advance, for the seconds 0 to 59.
fn tens_frame(s: usize) -> Vec<(usize, usize)> {
    vec![(10, 0), (s / 10, px(colon_adv()))]
}

fn units_frame(s: usize) -> Vec<(usize, usize)> {
    vec![(s % 10, px(timer_adv(s / 10) - tens_min()))]
}

/// The countdown's sprites: (name, picture, animation if any).
fn timer_sprites() -> Vec<(String, Vec<u8>, Option<Value>)> {
    let mut out = Vec::new();
    for d in 0..10 {
        out.push((format!("timer_m{d}"), timer_png(&[vec![(d, 0)]]), None));
    }
    // A frame a second (20 ticks), from the seconds `phase` at the pack's load, down: the
    // tens' picture holds 0 to 5 (frame `s / 10`), the units' the 60 seconds (frame `s`:
    // where the units sit depends on the tens).
    let anim = |frames: Vec<usize>| json!({ "animation": { "frametime": 20, "interpolate": false, "frames": frames } });
    let tens = timer_png(&(0..6).map(|t| tens_frame(10 * t)).collect::<Vec<_>>());
    let units = timer_png(&(0..60).map(units_frame).collect::<Vec<_>>());
    for phase in 0..60usize {
        let shown: Vec<usize> = (0..60).map(|e| (phase + 60 - e) % 60).collect();
        let tens_frames = shown.iter().map(|s| s / 10).collect();
        out.push((
            format!("timer_c{phase}"),
            tens.clone(),
            Some(anim(tens_frames)),
        ));
        out.push((format!("timer_d{phase}"), units.clone(), Some(anim(shown))));
    }
    out
}

/// The open button's orange picture behind its label: centred on the button whatever the
/// label's width (the label is centred, by its width), from the pack's language files.
const OPEN_BG: &str = "devhub.open_bg";

fn open_bg(label_w: f32) -> String {
    behind(OPEN_BUTTON, BUTTON, label_w)
}

/// The mask behind the foot's label: the menu's background over the whole button.
const FOOT_BG: &str = "devhub.foot_bg";

/// A picture as wide as its button (`w`), drawn behind a centred label `label_w` wide.
fn behind(c: char, w: f32, label_w: f32) -> String {
    let before = -(w - label_w) / 2.0;
    format!("{}{c}{}", pad(before), pad(-(w + 1.0) - before))
}

/// The busy button's label: its darker picture, and the wheel in its middle; no text, so
/// nothing in it depends on the language. `animated`: the wheel turns (`OBJECTS`).
fn busy_label(animated: bool) -> Value {
    let wheel_w = if animated { WHEEL_W } else { WHEEL_W + 1.0 };
    // The label is centred by its width: a width of 0 puts its start in the middle.
    let a = -BUTTON / 2.0;
    let b = (BUTTON - WHEEL_W) / 2.0 - (BUTTON + 1.0);
    let c = -(a + BUTTON + 1.0 + b + wheel_w);
    let sans = Font::Sans.id();
    let wheel = if animated {
        json!({ "type": "object", "object": "atlas", "atlas": "minecraft:gui", "sprite": WHEEL_SPRITE, "font": sans, "color": "white" })
    } else {
        json!({ "text": WHEEL.to_string(), "font": sans, "color": "white" })
    };
    json!({ "text": "", "shadow_color": 0, "extra": [
        { "text": format!("{}{BUSY_BUTTON}{}", pad(a), pad(b)), "font": sans, "color": "white" },
        wheel,
        { "text": pad(c), "font": sans },
    ]})
}

/// The menu: no title (the whole screen is the body), the buttons under it, side by side,
/// and no exit button (nothing at the bottom).
pub fn dialog(r: &Refusal, status: Status, animated: bool) -> Value {
    dialog_timed(r, status, animated, None)
}

/// The menu, with `timer` under the QR code when it renews itself (« Nouveau code dans
/// 14:59 », like Bedrock's): DevHub sends the menu again with each minute, a new QR code
/// when the time is up (`java::QR_EVERY`).
pub fn dialog_timed(r: &Refusal, status: Status, animated: bool, timer: Option<&Timer>) -> Value {
    let card = match timer {
        Some(t) => {
            json!({ "text": card_label(&r.qr), "font": Font::Sans.id(), "color": "white", "shadow_color": 0, "extra": [countdown(t)] })
        }
        None => {
            json!({ "text": card_label(&r.qr), "font": Font::Sans.id(), "color": "white", "shadow_color": 0 })
        }
    };
    let label = |key: &str, color: &str| {
        let mut t = tr(key, r);
        t["font"] = Font::Sans.id().into();
        t["color"] = color.into();
        t
    };
    let open_label = match status {
        Status::Waiting => {
            let mut bg = json!({ "translate": OPEN_BG, "fallback": "" });
            bg["font"] = Font::Sans.id().into();
            bg["color"] = "white".into();
            json!({ "text": "", "extra": [bg, label("devhub.open", DARK)], "shadow_color": 0 })
        }
        Status::NotYet => busy_label(animated),
    };
    let gap = json!({
        "label": { "text": behind(GAP_MASK, GAP_MASK_W, 0.0), "font": Font::Sans.id(), "color": "white", "shadow_color": 0 },
        "width": BUTTON as i32,
    });
    let mut foot_bg = json!({ "translate": FOOT_BG, "fallback": "" });
    foot_bg["font"] = Font::Sans.id().into();
    foot_bg["color"] = "white".into();
    json!({
        "type": "minecraft:multi_action",
        "title": "",
        // Wider than the rows: the widget keeps a margin on each side and wraps a row
        // that reaches it (seen in 26.3); the rows stay centred.
        "body": [{ "type": "minecraft:plain_message", "width": (W as i32) + 40, "contents": grid(r) }],
        "columns": 3,
        "can_close_with_escape": false,
        "pause": false,
        // A click leaves the menu as it is (no « En attente du serveur » screen of the game,
        // seen in 26.3): DevHub answers with the next screen (busy button, transfer screen,
        // or « À bientôt ! »). Allowed because the game is not paused.
        "after_action": "none",
        "actions": [
            {
                "label": open_label,
                "width": BUTTON as i32,
                "action": { "type": "minecraft:custom", "id": "devhub:open" },
            },
            {
                "label": { "text": "", "extra": [label("devhub.close", TEXT)], "shadow_color": 0 },
                "width": CLOSE_W as i32,
                "action": { "type": "minecraft:custom", "id": "devhub:close" },
            },
            { "label": "", "width": SPACER_W as i32 },
            gap.clone(),
            gap,
            {
                "label": card,
                "width": SPACER_W as i32,
            },
            {
                "label": { "text": "", "extra": [foot_bg, label("devhub.footer", DIM)], "shadow_color": 0 },
                "width": FOOT_W as i32,
            },
        ],
    })
}

/// Access is open: the transfer screen, like the Bedrock gate's, until the game leaves for
/// the server: « Connexion au serveur… », what happens next, and the wheel turning. No
/// button, nothing closes it (`server_links` without links nor exit button).
pub fn transfer(r: &Refusal, animated: bool) -> Value {
    let line = |key: &str, font: Font, color: &str| {
        let mut t = tr(key, r);
        t["font"] = font.id().into();
        t["color"] = color.into();
        t
    };
    // The lines are centred one by one: the wheel's width moves nothing else.
    let wheel = if animated {
        json!({
            "type": "object", "object": "atlas",
            "atlas": "minecraft:gui", "sprite": WHEEL_ON_DARK_SPRITE,
            "font": Font::Sans.id(), "color": "white",
        })
    } else {
        json!({ "text": WHEEL_ON_DARK.to_string(), "font": Font::Sans.id(), "color": "white" })
    };
    json!({
        "type": "minecraft:server_links",
        "title": "",
        "body": [{ "type": "minecraft:plain_message", "width": 300, "contents": { "text": "", "shadow_color": 0, "extra": [
            { "text": format!("\n{LOGO}\n\n\n"), "font": Font::Sans.id(), "color": "white" },
            line("devhub.transfer.title", Font::Title, TEXT),
            { "text": "\n\n" },
            line("devhub.transfer.text", Font::Sans, DIM),
            { "text": "\n\n\n" },
            wheel,
        ]}}],
        "can_close_with_escape": false,
        "pause": false,
    })
}

// ---------- The pack ----------

/// The pack's files: fonts, pictures, the game's own backgrounds made dark and its
/// buttons clear (only while the player is at the gate: the game drops the pack when they
/// leave), and the language files.
pub fn files() -> Option<Vec<(String, Vec<u8>)>> {
    let mut providers = vec![space_provider()];
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: &str, data: Vec<u8>| out.push((name.to_string(), data));
    for c in [
        LOGO,
        QR_CARD,
        LINK_BOX,
        OPEN_PILL,
        OPEN_BUTTON,
        BUSY_BUTTON,
        MASK,
        GAP_MASK,
        FRAME_COVER[0],
        FRAME_COVER[1],
        FRAME_COVER[2],
        FRAME_COVER[3],
        WHEEL,
        WHEEL_ON_DARK,
        STEPS[0],
        STEPS[1],
        STEPS[2],
    ] {
        let g = glyph(c).unwrap();
        providers.push(json!({
            "type": "bitmap",
            "file": format!("devhub:font/{}.png", g.file),
            "height": g.h as i32,
            "ascent": g.ascent,
            "chars": [c.to_string()],
        }));
    }
    add(
        "assets/devhub/textures/font/logo.png",
        include_bytes!("../../../../assets/minecraft/logo.png").to_vec(),
    );
    add("assets/devhub/textures/font/card.png", card_png());
    for i in 0..FRAME_COVER.len() {
        add(
            &format!("assets/devhub/textures/font/cover{}.png", i + 1),
            cover_png(i),
        );
    }
    // The QR modules: for each size, a strip of one character per row.
    for (i, &n) in QR_SIZES.iter().enumerate() {
        let g = glyph(qr_char(i, 0))?;
        let m = g.w as usize;
        let mut c = Canvas::new(m * n, g.h as usize);
        for y in 0..n {
            c.rect(y * m, y * m, m, m, [0; 3]);
        }
        add(
            &format!("assets/devhub/textures/font/{}.png", g.file),
            c.png(),
        );
        providers.push(json!({
            "type": "bitmap",
            "file": format!("devhub:font/{}.png", g.file),
            "height": g.h as i32,
            "ascent": g.ascent,
            "chars": [(0..n).map(|y| qr_char(i, y)).collect::<String>()],
        }));
    }
    add(
        "assets/devhub/textures/font/box.png",
        panel_png(L - 1.0, 19.0, "#1B1B1B", "#2E2E2E"),
    );
    add(
        "assets/devhub/textures/font/pill.png",
        panel_png(PILL_W, 13.0, "#2A2A2A", "#444444"),
    );
    add(
        "assets/devhub/textures/font/open.png",
        panel_png(BUTTON, 20.0, ORANGE, ORANGE),
    );
    add(
        "assets/devhub/textures/font/mask.png",
        solid_png(MASK_W as usize, 20, Some("#121212")),
    );
    add(
        "assets/devhub/textures/font/gap_mask.png",
        solid_png(GAP_MASK_W as usize, 20, Some("#121212")),
    );
    add(
        "assets/devhub/textures/font/busy.png",
        panel_png(BUTTON, 20.0, BUSY, BUSY),
    );
    for (name, ring, arc) in [
        ("wheel", WHEEL_RING, WHEEL_ARC),
        ("wheel_dark", "#3A3A3A", ORANGE),
    ] {
        add(
            &format!("assets/devhub/textures/font/{name}.png"),
            wheel_png(1, ring, arc),
        );
        add(
            &format!("assets/devhub/textures/gui/sprites/{name}.png"),
            wheel_png(WHEEL_FRAMES, ring, arc),
        );
        add(
            &format!("assets/devhub/textures/gui/sprites/{name}.png.mcmeta"),
            json!({ "animation": { "frametime": 1, "interpolate": false } })
                .to_string()
                .into_bytes(),
        );
    }
    for (i, step) in [
        include_bytes!("../../../../assets/minecraft/step1.png").as_slice(),
        include_bytes!("../../../../assets/minecraft/step2.png"),
        include_bytes!("../../../../assets/minecraft/step3.png"),
    ]
    .into_iter()
    .enumerate()
    {
        add(
            &format!("assets/devhub/textures/font/step{}.png", i + 1),
            step.to_vec(),
        );
    }
    for (name, png, anim) in timer_sprites() {
        let base = format!("assets/devhub/textures/gui/sprites/{name}.png");
        add(&base, png);
        if let Some(anim) = anim {
            add(&format!("{base}.mcmeta"), anim.to_string().into_bytes());
        }
    }
    for font in [Font::Sans, Font::Title, Font::Mono] {
        let mut p = providers.clone();
        if font != Font::Sans {
            p.truncate(1); // spaces only: the pictures are written in the sans font
        }
        p.push(json!({
            "type": "ttf",
            "file": format!("devhub:{}", font.file()),
            "size": font.size(),
            "oversample": OVERSAMPLE,
        }));
        let name = font.id().trim_start_matches("devhub:");
        add(
            &format!("assets/devhub/font/{name}.json"),
            json!({ "providers": p }).to_string().into_bytes(),
        );
        add(
            &format!("assets/devhub/font/{}", font.file()),
            font.bytes().to_vec(),
        );
    }
    // The game's screens behind the menu: plain dark, no panorama, no separators.
    for i in 0..6 {
        add(
            &format!("assets/minecraft/textures/gui/title/background/panorama_{i}.png"),
            solid_png(16, 16, Some("#121212")),
        );
    }
    for name in [
        "menu_background",
        "menu_list_background",
        "inworld_menu_background",
        "inworld_menu_list_background",
    ] {
        add(
            &format!("assets/minecraft/textures/gui/{name}.png"),
            solid_png(16, 16, Some("#121212")),
        );
    }
    for name in [
        "header_separator",
        "footer_separator",
        "inworld_header_separator",
        "inworld_footer_separator",
    ] {
        add(
            &format!("assets/minecraft/textures/gui/{name}.png"),
            solid_png(32, 2, None),
        );
    }
    // Buttons: dark and rounded, outlined in orange under the pointer. A sprite keeps the
    // game's size, 200×20, or it is drawn in magenta and black (seen in 26.3).
    let meta = json!({ "gui": { "scaling": { "type": "nine_slice", "width": 200, "height": 20, "border": 3 } } })
        .to_string()
        .into_bytes();
    for (name, fill, border) in [
        ("button", "#1D1D1D", "#2E2E2E"),
        ("button_highlighted", "#262626", ORANGE),
        ("button_disabled", "#161616", "#232323"),
    ] {
        let base = format!("assets/minecraft/textures/gui/sprites/widget/{name}.png");
        add(&base, bordered(200, 20, 1.0, 3.0, fill, border).png());
        add(&format!("{base}.mcmeta"), meta.clone());
    }
    let (fr, en) = (lang_file(true), lang_file(false));
    add("assets/devhub/lang/en_us.json", en);
    for l in ["fr_fr", "fr_ca", "fr_be", "fr_ch"] {
        add(&format!("assets/devhub/lang/{l}.json"), fr.clone());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal() -> Refusal {
        Refusal {
            link: "https://dev.example.com/a/K7F3QZ".into(),
            qr: "DEV.EXAMPLE.COM/A/K7F3QZ".into(),
            mysql: false,
            lang: super::super::super::Lang::Fr,
            watch: None,
        }
    }

    #[test]
    fn pictures_fit_a_glyph_page_and_keep_their_width() {
        for (w, h) in [
            (G + CARD + 2.0, CARD + 2.0),
            (BUTTON - 1.0, 20.0),
            (L - 1.0, 19.0),
            (18.0, 18.0),
            (11.0, 11.0),
        ]
        .into_iter()
        .chain((40..=236).map(|w| (w as f32, 17.0)))
        {
            let (tw, th, _) = tex_size(w, h);
            assert!(tw as f32 <= MAX_TEX && th as f32 <= MAX_TEX, "{w}×{h}");
            assert_eq!((tw as f32 * h / th as f32).round(), w, "{w}×{h}");
        }
        let png = card_png();
        let side = u32::from_be_bytes(png[16..20].try_into().unwrap());
        assert!(side as f32 <= MAX_TEX && side >= 240, "{side}");
    }

    #[test]
    fn fonts_give_their_advances() {
        assert_eq!(Font::Sans.ttf().advance('a'), 533);
        assert_eq!(Font::Mono.ttf().advance('a'), 600);
        // 600 units of 1000 at 10 × 4 pixels: 24 pixels, 6 on the GUI.
        assert_eq!(Font::Mono.width("dev.example.com/a/K7F3QZ"), 24.0 * 6.0);
        for t in TEXTS {
            for s in [t.1, t.2] {
                for c in s.chars() {
                    assert!(Font::Sans.ttf().has(c), "{c:?} in {s}");
                }
            }
        }
        assert!(Font::Title.ttf().has('é'));
    }

    #[test]
    fn pads_move_by_their_width() {
        for w in [0.0, 0.25, 7.5, 17.0, -3.75, 236.0, -151.0, 399.0] {
            assert_eq!(Font::Sans.width(&pad(w)), w, "{w}");
        }
    }

    /// Every row is exactly `W` wide in both languages: the columns line up.
    #[test]
    fn every_row_is_as_wide_as_the_menu() {
        let r = refusal();
        for french in [true, false] {
            let lang: Value = serde_json::from_slice(&lang_file(french)).unwrap();
            {
                let g = grid(&r);
                let mut widths = vec![0.0f32];
                for part in g["extra"].as_array().unwrap() {
                    if part["text"] == "\n" {
                        widths.push(0.0);
                        continue;
                    }
                    if part["sprite"] == WHEEL_SPRITE {
                        *widths.last_mut().unwrap() += WHEEL_W;
                        continue;
                    }
                    let font = [Font::Sans, Font::Title, Font::Mono]
                        .into_iter()
                        .find(|f| part["font"] == f.id())
                        .unwrap();
                    let s = match part["translate"].as_str() {
                        Some(k) => lang[k].as_str().unwrap().to_string(),
                        None => part["text"].as_str().unwrap().to_string(),
                    };
                    *widths.last_mut().unwrap() += font.width(&s);
                }
                assert_eq!(widths.len(), ROWS);
                for (i, w) in widths.iter().enumerate() {
                    assert!((w - W).abs() < 0.01, "row {i}: {w} ({french})");
                }
            }
            // Each text fits in its span (no negative padding at its end).
            for c in cells() {
                let room = c.span.1 - c.span.0 - c.font.width(text_of(c.key, french));
                assert!(room >= 0.0, "{} too wide by {}", c.key, -room);
            }
        }
    }

    /// The buttons: the dialog's own, side by side, orange behind « J'ai ouvert l'accès »
    /// (as wide as the button, label centred) or the wheel, the link opened by the game,
    /// and nothing at the bottom.
    #[test]
    fn the_link_box_ends_with_an_open_button() {
        let r = refusal();
        let g = grid(&r);
        let parts = g["extra"].as_array().unwrap();
        let clicks: Vec<&Value> = parts
            .iter()
            .filter(|p| p.get("click_event").is_some())
            .collect();
        // The picture, the step back to its start, and its label.
        assert_eq!(clicks.len(), 3);
        assert_eq!(clicks[0]["text"], OPEN_PILL.to_string());
        assert_eq!(clicks[2]["translate"], "devhub.open_short");
        for c in clicks {
            assert_eq!(c["click_event"]["action"], "open_url");
            assert_eq!(c["click_event"]["url"], r.link.as_str());
        }
        // Inside the box, after the link.
        assert!(PILL_X > LINK_PAD + Font::Sans.width(r.short()) + 4.0);
        assert!(PILL_X + PILL_W < L - 1.0);
    }

    #[test]
    fn the_buttons_are_the_dialogs_own() {
        let r = refusal();
        for french in [true, false] {
            let lang: Value = serde_json::from_slice(&lang_file(french)).unwrap();
            let bg = lang[OPEN_BG].as_str().unwrap();
            assert!(Font::Sans.width(bg).abs() < 0.3);
            assert!(bg.contains(OPEN_BUTTON));
        }
        for animated in [true, false] {
            let busy = busy_label(animated);
            let w: f32 = busy["extra"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| match p["sprite"].as_str() {
                    Some(_) => WHEEL_W,
                    None => Font::Sans.width(p["text"].as_str().unwrap()),
                })
                .sum();
            assert!(w.abs() < 0.3, "{w}");
        }
        let d = dialog(&r, Status::Waiting, true);
        assert_eq!(d["type"], "minecraft:multi_action");
        assert!(d.get("exit_action").is_none());
        assert_eq!(d["after_action"], "none");
        let a = d["actions"].as_array().unwrap();
        assert_eq!(a[0]["action"]["id"], "devhub:open");
        // The link opens from « Ouvrir › » in its box, not from a button below.
        assert_eq!(a.len(), 7);
        assert_eq!(d["columns"], 3);
        assert_eq!(a[1]["action"]["id"], "devhub:close");
        // Two rows as wide as the menu: the two buttons under the left column, the third
        // under the card; then two unseen ones and the card's. Then the foot alone on its
        // row, centred like Bedrock's. The unseen ones do nothing, and show only the
        // menu's background (and the foot's text).
        for row in [&a[..3], &a[3..6]] {
            let widths: f32 = row
                .iter()
                .map(|b| b["width"].as_f64().unwrap() as f32)
                .sum();
            assert_eq!(widths + 2.0 * BUTTON_GAP, W);
            assert_eq!(row[2]["width"], SPACER_W as i64);
        }
        assert_eq!(a[6]["width"], CARD as i64);
        for b in &a[2..] {
            assert!(b.get("action").is_none());
        }
        for b in &a[3..5] {
            let t = b["label"]["text"].as_str().unwrap();
            assert!(t.contains(GAP_MASK));
            assert!(Font::Sans.width(t).abs() < 0.3);
        }
        // The second row's last button draws the card (up from its label, which takes no
        // room), over the first row's.
        let card = a[5]["label"]["text"].as_str().unwrap();
        assert!(card.contains(QR_CARD));
        assert!(Font::Sans.width(card).abs() < 0.01);
        assert!(a[6].to_string().contains(FOOT_BG));
        assert!(a[6].to_string().contains("devhub.footer"));
        for french in [true, false] {
            let lang: Value = serde_json::from_slice(&lang_file(french)).unwrap();
            let bg = lang[FOOT_BG].as_str().unwrap();
            assert!(bg.contains(MASK));
            // The mask's start, its step back: the label starts where it would alone.
            let w: f32 = Font::Sans.width(bg);
            assert!(w.abs() < 0.3, "{w}");
        }
        let busy = dialog(&r, Status::NotYet, true).to_string();
        assert!(busy.contains(BUSY_BUTTON) && busy.contains(WHEEL_SPRITE));
    }

    /// The QR code is in the text, module by module: every black module at its place, and
    /// only those; the pack holds no QR code (the same for everyone). The card from the
    /// left column's top to its buttons' bottom.
    #[test]
    fn the_qr_code_is_drawn_by_the_text() {
        let r = refusal();
        let q = Qr::new(&r.qr, 0).unwrap();
        let (i, m, off) = qr_size(q.width).unwrap();
        let left = L + G + QR_INSET + off;
        let label = card_label(&r.qr);
        // The label starts in the middle of its button.
        let mut x = L + BUTTON_GAP + SPACER_W / 2.0;
        let mut seen = std::collections::HashSet::new();
        {
            let t = label.as_str();
            for c in t.chars() {
                if c == QR_CARD {
                    assert!((x - L).abs() < 0.01, "{x}");
                }
                let k = (c as u32).wrapping_sub(QR_BASE + 0x40 * i as u32);
                if k < q.width as u32 {
                    let col = (x - left) / m;
                    assert!((col - col.round()).abs() < 0.01, "{col}");
                    seen.insert((col.round() as usize, k as usize));
                }
                x += match glyph(c) {
                    Some(g) => g.advance(),
                    None => Font::Sans.width(&c.to_string()),
                };
            }
        }
        let mut want = std::collections::HashSet::new();
        for y in 0..q.width {
            for col in 0..q.width {
                if q.dark(col, y) {
                    want.insert((col, y));
                }
            }
        }
        assert_eq!(seen, want);
        // Inside the card's white square, with a margin of `QR_QUIET` modules.
        assert!(off >= QR_QUIET * m && m * q.width as f32 + 2.0 * off <= QR_WHITE);
        assert!(draws(&r.qr) && !draws(&"X".repeat(400)));
        // Its top `CARD_ABOVE` over the body's top, its bottom on the second row's bottom:
        // the label's row sits 6 under its button's top, which is a row and `ROW_GAP` under
        // the first row, `BODY_TO_BUTTONS` under the body; the button's top, 20 above its
        // bottom.
        let button_top = (ROWS * 9) as f32 + BODY_TO_BUTTONS + 20.0 + ROW_GAP;
        let baseline = button_top + 6.0 + 7.0;
        let g = glyph(QR_CARD).unwrap();
        assert_eq!(baseline - g.ascent as f32, -CARD_ABOVE);
        assert_eq!(baseline - g.ascent as f32 + CARD, button_top + 20.0);
        assert!(g.ascent as f32 <= g.h);
        // Wider than the left column is tall (Bedrock's card goes past its buttons).
        assert!(CARD > (ROWS * 9) as f32 + BODY_TO_BUTTONS + 20.0 + CARD_ABOVE);
        for (k, &n) in QR_SIZES.iter().enumerate() {
            let g = glyph(qr_char(k, 0)).unwrap();
            assert!(g.h >= g.w * n as f32 && g.h <= MAX_TEX && g.w * n as f32 <= MAX_TEX);
        }
    }

    /// The countdown sits under the QR code's white square, centred on the card, and the
    /// card's label still takes no room (the game centres it on its button). Its digits
    /// are sprites, the seconds' animated by the game: its width never changes.
    #[test]
    fn the_countdown_is_centred_under_the_qr_code() {
        let r = refusal();
        let t = Timer {
            text: "Nouveau code dans",
            minutes: 14,
            phase: 37,
        };
        let d = dialog_timed(&r, Status::Waiting, true, Some(&t));
        let label = &d["actions"][5]["label"];
        let parts = label["extra"][0]["extra"].as_array().unwrap();
        let sprites: Vec<&str> = parts.iter().filter_map(|p| p["sprite"].as_str()).collect();
        assert_eq!(
            sprites,
            [
                "devhub:timer_m1",
                "devhub:timer_m4",
                "devhub:timer_c37",
                "devhub:timer_d37"
            ]
        );
        let width = |p: &Value| match p["sprite"].as_str() {
            Some(_) => WHEEL_W,
            None => Font::Sans.width(p["text"].as_str().unwrap()),
        };
        let card = Font::Sans.width(label["text"].as_str().unwrap());
        let total: f32 = parts.iter().map(width).sum();
        assert!((card + total).abs() < 0.01, "{total}");
        let first = parts[0]["text"].as_str().unwrap();
        let lead: String = first.chars().take_while(|c| space(*c).is_some()).collect();
        let w = total - parts.last().map(width).unwrap() - Font::Sans.width(&lead);
        let start = L + BUTTON_GAP + SPACER_W / 2.0;
        let middle = start + Font::Sans.width(&lead) + w / 2.0;
        assert!((middle - (L + G + CARD / 2.0)).abs() <= 0.25, "{middle}");
        // Spaced like the font's own text: « dans », a space, then each digit at its own
        // advance (its sprite and the spaces after it); the colon in the seconds' tens.
        assert!(first.ends_with("dans "), "{first}");
        let texts: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
        assert!(!texts.contains(&":"));
        for (i, p) in parts.iter().enumerate() {
            let Some(s) = p["sprite"].as_str() else {
                continue;
            };
            let adv = WHEEL_W + width(&parts[i + 1]);
            let want = match s {
                "devhub:timer_m1" => timer_adv(1),
                "devhub:timer_m4" => timer_adv(4),
                "devhub:timer_c37" => colon_adv() + tens_min(),
                _ => tens_max() - tens_min() + digit_max(),
            };
            assert!((adv - want).abs() < 0.13, "{s} {adv} {want}");
        }
        assert!(colon_adv() + tens_min() < WHEEL_W && (5.5..6.5).contains(&digit_max()));
        // Under 10 minutes, no minutes' tens.
        let t = Timer { minutes: 9, ..t };
        let d = dialog_timed(&r, Status::Waiting, true, Some(&t)).to_string();
        assert_eq!(d.matches("devhub:timer_m").count(), 1);
        assert!(d.contains("devhub:timer_m9"));
        // Without a countdown, nothing after the card.
        assert!(dialog(&r, Status::Waiting, true)["actions"][5]["label"]["extra"].is_null());
        // Under the white square, inside the card: the text (6 high over its baseline,
        // its label's row) between the square and the card's bottom edge.
        let baseline = CARD_ASCENT as f32;
        assert!(baseline - 6.5 > QR_TOP + QR_WHITE + 8.0 && baseline < CARD - 5.0);
    }

    /// The seconds' sprites count down from their phase, a frame a second, and every
    /// sprite the countdown names is in the pack; digits sit as close as the font's.
    #[test]
    fn the_countdown_sprites_count_down() {
        let all = timer_sprites();
        assert_eq!(all.len(), 10 + 60 + 60);
        let frames = |name: &str| -> Vec<u64> {
            let a = &all
                .iter()
                .find(|s| s.0 == name)
                .unwrap()
                .2
                .as_ref()
                .unwrap()["animation"];
            assert_eq!(a["frametime"], 20);
            a["frames"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| f.as_u64().unwrap())
                .collect()
        };
        // Phase 37: 37, 36 … 30, 29 … then 0, 59, 58 … back to 38 (the units' frame: the
        // seconds, the tens': its tens).
        let (t, u) = (frames("timer_c37"), frames("timer_d37"));
        assert_eq!((t.len(), u.len()), (60, 60));
        for e in 0..60 {
            let shown = (37 + 60 - e) % 60;
            assert_eq!((t[e], u[e]), (shown as u64 / 10, shown as u64), "{e}");
        }
        for (name, png, anim) in &all {
            let frames = if name.starts_with("timer_c") {
                6
            } else if name.starts_with("timer_d") {
                60
            } else {
                1
            };
            let size = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            assert_eq!((size(16), size(20)), (32, 32 * frames), "{name}");
            assert_eq!(anim.is_some(), frames > 1);
        }
        // The glyphs: the font's at the text's size (digits about 6.5 GUI pixels high, 26
        // of the frame's, on its bottom row: the baseline), from the pen, inside the frame:
        // the widest tens after the colon, the widest units after the widest tens.
        for d in 0..10 {
            let ink = |x: usize, y: usize| timer_glyph(d, x, y) > 0;
            let rows: Vec<usize> = (0..32).filter(|&y| (0..32).any(|x| ink(x, y))).collect();
            let cols: Vec<usize> = (0..32).filter(|&x| (0..32).any(|y| ink(x, y))).collect();
            assert_eq!(*rows.last().unwrap(), 31, "{d}");
            assert!((24..=28).contains(&rows.len()), "{d}");
            assert!(
                cols[0] <= 3 && *cols.last().unwrap() < (timer_adv(d) * 4.0) as usize,
                "{d}"
            );
            if d < 6 {
                assert!(cols.last().unwrap() + px(colon_adv()) < 32, "{d}");
            }
            assert!(
                cols.last().unwrap() + px(tens_max() - tens_min()) < 32,
                "{d}"
            );
        }
    }

    /// The body's focus frame is covered: the card's label starts with the four covers,
    /// side by side from `COVER_LEFT`, before the card, and between them they paint the
    /// menu's background over the frame's four lines and a pixel either side.
    #[test]
    fn the_focus_frame_is_covered() {
        let label = card_label("DEV.EXAMPLE.COM/A/K7F3QZ");
        let start = L + BUTTON_GAP + SPACER_W / 2.0;
        let mut x = start;
        let mut seen = Vec::new();
        for c in label.chars() {
            if let Some(w) = space(c) {
                x += w;
            } else if let Some(g) = glyph(c) {
                if FRAME_COVER.contains(&c) {
                    seen.push(x);
                }
                if c == QR_CARD {
                    assert_eq!(seen.len(), 4);
                    assert!((x - L).abs() < 0.01);
                }
                x += g.advance();
            }
        }
        assert!((x - start).abs() < 0.01);
        for (i, at) in seen.iter().enumerate() {
            assert!((at - (COVER_LEFT + i as f32 * COVER_W)).abs() < 0.01);
        }
        // The pictures' opacity at a menu position (from the rows' start; `y` from the
        // body's top).
        let pics: Vec<Vec<u8>> = (0..4).map(cover_png).collect();
        let opaque = |gx: f32, gy: i32| {
            let k = ((gx - COVER_LEFT) / COVER_W).floor() as usize;
            let lx = (gx - COVER_LEFT - k as f32 * COVER_W) as usize;
            let png = &pics[k];
            let w = COVER_W as usize;
            let row = (gy + 5) as usize;
            png_alpha(png, w, lx, row) == 255
        };
        let bottom = (ROWS * 9 + 3) as i32;
        for d in -1..=1 {
            for gx in [-15.0, 100.0, 300.0, W + 10.0] {
                assert!(opaque(gx, -4 + d) && opaque(gx, bottom + d), "{gx} {d}");
            }
            for gy in [-3, 50, 150] {
                assert!(opaque(-20.0 + d as f32, gy) && opaque(W + 19.0 + d as f32, gy));
            }
        }
        assert!(!opaque(100.0, 50) && !opaque(-24.0 + 2.0, 50));
        assert!(-20.0 - (COVER_LEFT) >= 1.0 && W + 21.0 <= COVER_LEFT + 4.0 * COVER_W);
    }

    /// The opacity of pixel `x`, `y` of an RGBA PNG `w` wide made by `Canvas`.
    fn png_alpha(png: &[u8], w: usize, x: usize, y: usize) -> u8 {
        let mut at = 8;
        let mut data = Vec::new();
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            if &png[at + 4..at + 8] == b"IDAT" {
                data.extend_from_slice(&png[at + 8..at + 8 + len]);
            }
            at += 12 + len;
        }
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&data[..]), &mut raw)
            .unwrap();
        raw[y * (w * 4 + 1) + 1 + x * 4 + 3]
    }

    #[test]
    fn the_pack_has_its_fonts_pictures_and_texts() {
        let files = files().unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
        for n in [
            "assets/devhub/font/sans.json",
            "assets/devhub/font/instrument-sans.ttf",
            "assets/devhub/textures/font/card.png",
            "assets/minecraft/textures/gui/menu_background.png",
            "assets/minecraft/textures/gui/sprites/widget/button.png.mcmeta",
            "assets/devhub/lang/fr_fr.json",
        ] {
            assert!(names.contains(&n), "{n}");
        }
        let sans: Value = serde_json::from_slice(
            &files
                .iter()
                .find(|f| f.0 == "assets/devhub/font/sans.json")
                .unwrap()
                .1,
        )
        .unwrap();
        let p = sans["providers"].as_array().unwrap();
        assert_eq!(p[0]["type"], "space");
        assert_eq!(p.last().unwrap()["type"], "ttf");
        let d = dialog(&refusal(), Status::Waiting, true).to_string();
        assert!(d.contains("devhub:open") && d.contains("devhub:close") && d.contains(QR_CARD));
        assert!(!d.contains("exit_action"));
        assert!(!d.contains("wait_for_response"));
        assert!(d.contains("dev.example.com/a/K7F3QZ"));
    }
}
