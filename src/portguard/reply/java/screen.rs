//! The gate's full-screen menu for a refused Java player, like the Bedrock gate's: the
//! dialog of the configuration phase (no world: the whole screen is DevHub's), in two
//! columns in one big rounded card, with the texts on the left and the QR code on the right.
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

mod loading;

/// Width of the left column, the gap (a thin line in its middle), the right column (the QR
/// code) and every row (GUI pixels).
const L: f32 = 236.0;
const G: f32 = 24.0;
const RIGHT: f32 = 168.0;
const W: f32 = L + G + RIGHT;
/// The body is `ROWS` × 9 high, the buttons start `BODY_TO_BUTTONS` under it and their
/// rows are `ROW_GAP` apart (measured in 26.3): the first row's top and the second's.
const BODY_TO_BUTTONS: f32 = 14.0;
const ROW_GAP: f32 = 2.0;
const ROW1: f32 = (ROWS * 9) as f32 + BODY_TO_BUTTONS;
const ROW2: f32 = ROW1 + 20.0 + ROW_GAP;
/// One big rounded card holds the whole menu, texts, buttons and QR code (style 4,
/// « Grande carte unique », chosen by Mathéo), with a thin line between the columns:
/// from the body's top edge (4 over its text, where the game cuts what the body draws)
/// down to 13 under the buttons, 20 past the rows on each side. Each part of the menu is
/// drawn by what the game draws there, and only those parts of it (`SHEET`, all cut from
/// one picture, `sheet`): its upper part by the body, under the texts; its lower part by
/// the open button's label (before its orange picture), under the next buttons; then the
/// unseen buttons' labels draw it over their own button (`MASK`-like), and the label of
/// the unseen button under the QR code draws it over the white frame the game draws around
/// the body when it has the focus (a click outside a button, or Tab: a line of 1 at the
/// body's edges, `W` + 40 wide, from 4 over its text to 3 under its last row, seen in
/// 26.3; its colour is not the pack's, Mathéo wants it gone), 3 thick to allow for a pixel
/// either way.
const SHEET_TOP: f32 = -4.0;
const SHEET_BOTTOM: f32 = ROW1 + 20.0 + 13.0;
const SHEET_SIDE: f32 = 20.0;
const DIVIDER: f32 = L + G / 2.0;
const SHEET_FILL: &str = "#1B1B1B";
const SHEET_EDGE: &str = "#2E2E2E";
const PAGE: &str = "#121212";
/// The dialog's buttons, side by side under the body (the game centres each row, with
/// `BUTTON_GAP` between): « J'ai ouvert l'accès » and « Fermer » under the steps, as on
/// Bedrock, then an unseen button under the QR code (without it the game would centre the
/// two buttons under the whole menu), whose label draws the QR code and the countdown; a
/// second row of three unseen buttons (the card's bottom goes past the first row); and on a
/// row of its own, centred under the whole menu like Bedrock's foot, under the card,
/// « Protégé par DevHub » alone (choices of Mathéo). The unseen ones have no action (a
/// click does nothing), and their label starts with a picture of what is behind them (the
/// card's part, `SHEET`; the menu's background, `MASK`, for the foot), a little wider than
/// the button, so only the text shows.
const BUTTON_GAP: f32 = 2.0;
const BUTTON: f32 = (L - BUTTON_GAP) / 2.0;
/// The unseen button: from the left column's end to the menu's (under the gap and the QR).
const SPACER_W: f32 = W - L - BUTTON_GAP;
const CLOSE_W: f32 = BUTTON;
const FOOT_W: f32 = 212.0;
const MASK: char = '\u{E00A}';
/// The mask overlaps its button by 2 on each side: the label does not start exactly where
/// DevHub counts, and the button's left edge showed (orange under the pointer, seen in 26.3:
/// a button without action is still drawn as a live one).
const MASK_W: f32 = FOOT_W + 4.0;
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
/// Colours that mark what a fade treats apart (`faded`): the card's pieces, which go no
/// darker than the page (they are darker than white text), and pictures of the page itself,
/// which stay as they are. White to the eye.
const CARD_TINT: &str = "#FFFFFE";
const KEEP_TINT: &str = "#FFFFFD";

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
/// The QR code's white square (GUI pixels), in the right column, 20 from the line between
/// the columns and from the card's edge, the countdown under it, on the row of the first
/// row's labels (its digits are sprites: only in a label; the square comes down to it).
const QR_WHITE: f32 = 152.0;
const QR_X: f32 = W + SHEET_SIDE - 20.0 - QR_WHITE;
const QR_Y: f32 = 10.0;
/// The first row's labels sit on this line (6 under their button's top, on pixel 7).
const ROW1_BASE: f32 = ROW1 + 13.0;
const ROW2_BASE: f32 = ROW2 + 13.0;
const QR_ASCENT: i32 = (ROW1_BASE - QR_Y) as i32;
/// The white margin around the code, in modules (at least).
const QR_QUIET: f32 = 2.0;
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
    /// The transfer screen's title: bold, smaller than the menu's.
    Heading,
    Mono,
}

impl Font {
    fn id(self) -> &'static str {
        match self {
            Font::Sans => "devhub:sans",
            Font::Title => "devhub:title",
            Font::Heading => "devhub:heading",
            Font::Mono => "devhub:mono",
        }
    }
    fn size(self) -> f32 {
        match self {
            Font::Sans => 9.0,
            Font::Title => 22.0,
            Font::Heading => 14.0,
            Font::Mono => 10.0,
        }
    }
    fn file(self) -> &'static str {
        match self {
            Font::Sans => "instrument-sans.ttf",
            Font::Title | Font::Heading => "instrument-sans-bold.ttf",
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
            Font::Title | Font::Heading => &BOLD,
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
    file: String,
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
        // Its top on the code's top: the white square's, less the margin.
        let ascent = QR_ASCENT - off as i32;
        return Some(Glyph {
            file: QR_FILES[i].into(),
            w: m,
            h: ascent as f32,
            ascent,
        });
    }
    if let Some(p) = sheet_piece(c) {
        let ascent = (p.base - p.y) as i32;
        return Some(Glyph {
            file: p.file.into(),
            w: p.w,
            h: p.h.max(ascent as f32),
            ascent,
        });
    }
    Some(match c {
        // Over rows 1 and 2, on row 2.
        LOGO => Glyph {
            file: "logo".into(),
            w: 18.0,
            h: 18.0,
            ascent: 16,
        },
        // In the label of the button under it (the first row's line): the white square,
        // up from that line.
        QR_CARD => Glyph {
            file: "card".into(),
            w: QR_WHITE,
            h: QR_ASCENT as f32,
            ascent: QR_ASCENT,
        },
        // As wide as the left column, centred on the text of its row.
        LINK_BOX => Glyph {
            file: "box".into(),
            w: L - 1.0,
            h: 19.0,
            ascent: 13,
        },
        // Inside the link box: 3 from its top and bottom.
        OPEN_PILL => Glyph {
            file: "pill".into(),
            w: PILL_W,
            h: 13.0,
            ascent: 10,
        },
        // A whole button (20 high; its label's row starts 6 below its top).
        // Behind a button's label: the whole button.
        MASK => Glyph {
            file: "mask".into(),
            w: MASK_W,
            h: 20.0,
            ascent: 13,
        },
        OPEN_BUTTON | BUSY_BUTTON => Glyph {
            file: if c == OPEN_BUTTON { "open" } else { "busy" }.into(),
            w: BUTTON,
            h: 20.0,
            ascent: 13,
        },
        // In the middle of the button: 8 high, rows' text sits on pixel 7 of 9.
        WHEEL => Glyph {
            file: "wheel".into(),
            w: WHEEL_W,
            h: WHEEL_W,
            ascent: 7,
        },
        // The transfer card, from 4 above the first line: its top is on the line's.
        TRANSFER_L | TRANSFER_R => Glyph {
            file: if c == TRANSFER_L {
                "transfer_l"
            } else {
                "transfer_r"
            }
            .into(),
            w: TRANSFER_W / 2.0,
            h: TRANSFER_H,
            ascent: 7 - TRANSFER_TOP as i32,
        },
        // Like a sprite of the bar: 8 high, on the line.
        BAR_STILL => Glyph {
            file: "bar".into(),
            w: BAR_TILES as f32 * 8.0,
            h: 8.0,
            ascent: 7,
        },
        c if STEPS.contains(&c) => Glyph {
            file: ["step1", "step2", "step3"][STEPS.iter().position(|&s| s == c).unwrap()].into(),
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

/// The QR code's white square, at the top of its picture (down to the first row's line).
fn card_png() -> Vec<u8> {
    let (tw, th, f) = tex_size(QR_WHITE, QR_ASCENT as f32);
    let mut c = Canvas::new(tw, th);
    c.round_rect(0.0, 0.0, QR_WHITE * f, QR_WHITE * f, 6.0 * f, [255; 3]);
    // The modules: in the label (`qr_label`).
    c.png()
}

/// A part of the big card (`SHEET`): drawn by `who` on the line `base`, its picture covers
/// `x`, `y`, `w`, `h` of the menu (from the rows' start and the body's top); `frame`: only
/// along the body's focus frame.
struct Piece {
    c: char,
    file: &'static str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    base: f32,
    frame: bool,
}

/// The card's parts, by who draws them: the body (its first row, under everything), the
/// open button's label, the unseen first-row button's (over its button, then over the focus
/// frame, two pieces each: a picture is at most `MAX_TEX` wide), and the second row's.
const SHEET_W: f32 = W + 2.0 * SHEET_SIDE;
fn sheet() -> [Piece; 11] {
    let half = SHEET_W / 2.0;
    let left = -SHEET_SIDE;
    let body = (ROWS * 9) as f32 + 4.0;
    let p = |c: u32, file, x, y, w, h, base, frame| Piece {
        c: char::from_u32(c).unwrap(),
        file,
        x,
        y,
        w,
        h,
        base,
        frame,
    };
    [
        p(
            0xE020,
            "sheet_top1",
            left,
            SHEET_TOP,
            half,
            body - SHEET_TOP,
            7.0,
            false,
        ),
        // The body wraps a row whose pen goes past `W` (seen in 26.3: the menu one row
        // taller, the buttons and labels 9 lower): the second piece ends at `W`, the
        // card's right margin is drawn by the label under the QR code (`sheet_right`).
        p(
            0xE021,
            "sheet_top2",
            left + half,
            SHEET_TOP,
            W - 1.0 - (left + half),
            body - SHEET_TOP,
            7.0,
            false,
        ),
        p(
            0xE022,
            "sheet_low1",
            left,
            body,
            half,
            SHEET_BOTTOM - body,
            ROW1_BASE,
            false,
        ),
        p(
            0xE023,
            "sheet_low2",
            left + half,
            body,
            half,
            SHEET_BOTTOM - body,
            ROW1_BASE,
            false,
        ),
        p(
            0xE024,
            "sheet_spacer",
            L + BUTTON_GAP - 2.0,
            ROW1,
            SPACER_W + 4.0,
            20.0,
            ROW1_BASE,
            false,
        ),
        p(
            0xE025,
            "sheet_frame1",
            left - 2.0,
            SHEET_TOP - 2.0,
            half + 2.0,
            body + 8.0,
            ROW1_BASE,
            true,
        ),
        p(
            0xE026,
            "sheet_frame2",
            left + half,
            SHEET_TOP - 2.0,
            half + 2.0,
            body + 8.0,
            ROW1_BASE,
            true,
        ),
        p(
            0xE027,
            "sheet_gap1",
            -2.0,
            ROW2,
            BUTTON + 4.0,
            20.0,
            ROW2_BASE,
            false,
        ),
        p(
            0xE028,
            "sheet_gap2",
            BUTTON + BUTTON_GAP - 2.0,
            ROW2,
            BUTTON + 4.0,
            20.0,
            ROW2_BASE,
            false,
        ),
        p(
            0xE029,
            "sheet_gap3",
            L + BUTTON_GAP - 2.0,
            ROW2,
            SPACER_W + 4.0,
            20.0,
            ROW2_BASE,
            false,
        ),
        p(
            0xE02A,
            "sheet_right",
            W - 1.0,
            SHEET_TOP,
            SHEET_SIDE + 1.0,
            body - SHEET_TOP,
            ROW1_BASE,
            false,
        ),
    ]
}

fn sheet_piece(c: char) -> Option<Piece> {
    sheet().into_iter().find(|p| p.c == c)
}

/// Whether the menu's pixel `x`, `y` is on the body's focus frame (or a pixel from it).
fn on_frame(x: f32, y: f32) -> bool {
    let bottom = (ROWS * 9) as f32 + 3.0;
    let (l, r) = (-SHEET_SIDE, W + SHEET_SIDE - 1.0);
    let near = |a: f32, b: f32| (a - b).abs() <= 1.0;
    let inside_x = (l - 1.0..=r + 1.0).contains(&x);
    let inside_y = (SHEET_TOP - 1.0..=bottom + 1.0).contains(&y);
    (inside_x && (near(y, SHEET_TOP) || near(y, bottom)))
        || (inside_y && (near(x, l) || near(x, r)))
}

/// The menu's colour at pixel `x`, `y`: the card (edge, fill, the line between the
/// columns) or the page around it.
fn sheet_color(x: f32, y: f32) -> [u8; 3] {
    // Pixel centres, in the card's rounded rectangle.
    let (cx, cy) = (x + 0.5, y + 0.5);
    let (l, t, r, b) = (-SHEET_SIDE, SHEET_TOP, W + SHEET_SIDE, SHEET_BOTTOM);
    let inside = |inset: f32, radius: f32| {
        let (l, t, r, b) = (l + inset, t + inset, r - inset, b - inset);
        if cx < l || cx > r || cy < t || cy > b {
            return false;
        }
        let dx = (l + radius - cx).max(cx - (r - radius)).max(0.0);
        let dy = (t + radius - cy).max(cy - (b - radius)).max(0.0);
        dx * dx + dy * dy <= radius * radius
    };
    if !inside(0.0, 10.0) {
        rgb(PAGE)
    } else if !inside(1.0, 9.0) {
        rgb(SHEET_EDGE)
    } else if x == DIVIDER && (QR_Y..ROW1 + 20.0).contains(&y) {
        rgb("#2A2A2A")
    } else {
        rgb(SHEET_FILL)
    }
}

/// A piece's picture, one texture pixel per GUI pixel (the card's edges and line stay sharp
/// and fit the 248-pixel limit): its area, then transparent down to its height.
fn sheet_png(p: &Piece) -> Vec<u8> {
    let g = glyph(p.c).unwrap();
    let (w, h) = (p.w as usize, g.h as usize);
    let mut c = Canvas::new(w, h);
    for y in 0..(p.h as usize).min(h) {
        for x in 0..w {
            let (mx, my) = (p.x + x as f32, p.y + y as f32);
            if !p.frame || on_frame(mx, my) {
                c.rect(x, y, 1, 1, sheet_color(mx, my));
            }
        }
    }
    c.png()
}

/// Glyphs of the card's pieces put at their places in a label starting at `start`, which
/// ends where it started (it takes no room).
fn place(start: f32, items: &[(f32, char)]) -> String {
    let mut x = start;
    let mut out = String::new();
    for &(at, c) in items {
        out.push_str(&pad(at - x));
        out.push(c);
        x = at + glyph(c).unwrap().advance();
    }
    out.push_str(&pad(start - x));
    out
}

/// A piece at its place.
fn at(i: usize) -> (f32, char) {
    let p = &sheet()[i];
    (p.x, p.c)
}

/// A rounded box of `w`×`h` on screen, as a glyph's picture.
fn panel_png(w: f32, h: f32, fill: &str, border: &str) -> Vec<u8> {
    let (tw, th, f) = tex_size(w, h);
    bordered(tw, th, f, 3.0, fill, border).png()
}

/// The wheel: `frames` squares of 32 pixels one above the other (an animation strip), a
/// faint ring with a darker quarter that turns by a frame's share each frame.
fn wheel_png(frames: usize, ring: &str, arc: &str) -> Vec<u8> {
    wheel_png_alpha(frames, ring, arc, 1.0)
}

/// The wheel, `alpha` opaque (its fade in).
fn wheel_png_alpha(frames: usize, ring: &str, arc: &str, alpha: f32) -> Vec<u8> {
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
    for p in &mut c.px {
        p[3] = (p[3] as f32 * alpha).round() as u8;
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
        "Ton accès est ouvert. Chargement du monde.",
        "Your access is open. Loading the world.",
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
    m.insert(OPEN_SHEET.into(), open_sheet(label).into());
    let foot = Font::Sans.width(text_of("devhub.footer", french));
    m.insert(FOOT_BG.into(), behind(MASK, MASK_W, FOOT_W, foot).into());
    // The game's tooltip on the hidden ⚠ button: empty (language files of every namespace
    // are merged, ours come after the game's).
    m.insert("menu.custom_screen_info.tooltip".into(), "".into());
    // The game's « Chargement du terrain », once on the server: the transfer card.
    m.insert(loading::KEY.into(), loading::line(french).into());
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
        let color = if sheet_piece(c).is_some() {
            CARD_TINT
        } else {
            "white"
        };
        self.parts
            .push(json!({ "text": c.to_string(), "font": Font::Sans.id(), "color": color }));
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
    /// Busy, the wheel appearing: step 1 to `WHEEL_IN` (more and more opaque), then `NotYet`.
    Appearing(u8),
}

/// The steps of the wheel's fade in (the menu itself does not move, Mathéo).
pub const WHEEL_IN: u8 = 3;

/// Where the game starts a button's label `label_w` wide, from the button's left edge:
/// centred in whole pixels (`AbstractWidget::renderScrollingString`: the middle of the
/// button, less half the label's width rounded up, both rounded down). Laid out with
/// halves, the card's pieces drawn by a label were a pixel off (the line between the
/// columns, seen in 26.3).
fn label_start(button: f32, label_w: f32) -> f32 {
    (button / 2.0).floor() - (label_w.ceil() / 2.0).floor()
}

/// The menu's body: one text of `ROWS` rows.
pub fn grid(r: &Refusal) -> Value {
    let link = r.short();
    let sheet = sheet();
    let rows: Vec<Vec<Value>> = vec![
        // Under everything: the card's upper part, as far as the body draws.
        Row::new()
            .glyph(sheet[0].x, sheet[0].c, sheet[0].w)
            .glyph(sheet[1].x, sheet[1].c, sheet[1].w)
            .end(),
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

/// The label of the unseen button under the QR code (first row): the card over its button
/// and over the body's focus frame, then the QR code's white square and the code, drawn up
/// from it (a label is not cut to its button). Its width is 0, so it starts in the middle
/// of the button; positions are counted from the rows' start, the buttons' row lining up
/// with them. The QR code: a module character for each black module (its row in the
/// character), spaces between.
#[cfg(test)]
fn qr_label(qr: &str) -> String {
    let (sheet, code) = qr_parts(qr);
    sheet + &code
}

/// The QR label's two parts, each ending where it started: the card's pieces, and the
/// white square with the code (tinted apart in a fade).
fn qr_parts(qr: &str) -> (String, String) {
    let start = L + BUTTON_GAP + label_start(SPACER_W, 0.0);
    let sheet = place(start, &[at(4), at(10), at(5), at(6)]);
    let mut out = String::new();
    let mut x = start;
    out.push_str(&pad(QR_X - x));
    out.push(QR_CARD);
    x = QR_X + QR_WHITE + 1.0;
    let code = Qr::new(qr, 0).and_then(|q| Some((qr_size(q.width)?, q)));
    if let Some(((i, m, off), q)) = code {
        let left = QR_X + off;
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
    (sheet, out)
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
    let start = L + BUTTON_GAP + label_start(SPACER_W, 0.0);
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
    let before = ((QR_X + QR_WHITE / 2.0 - w / 2.0 - start) * 4.0).round() / 4.0;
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
/// Before it, the card's lower part (the next buttons are drawn over it).
const OPEN_SHEET: &str = "devhub.open_sheet";

fn open_bg(label_w: f32) -> String {
    place(label_start(BUTTON, label_w), &[(0.0, OPEN_BUTTON)])
}

fn open_sheet(label_w: f32) -> String {
    place(label_start(BUTTON, label_w), &[at(2), at(3)])
}

/// The mask behind the foot's label: the menu's background over the whole button.
const FOOT_BG: &str = "devhub.foot_bg";

/// A picture `w` wide centred on its button `button` wide, drawn behind the button's
/// label `label_w` wide.
fn behind(c: char, w: f32, button: f32, label_w: f32) -> String {
    let before = -label_start(button, label_w) - (w - button) / 2.0;
    format!("{}{c}{}", pad(before), pad(-(w + 1.0) - before))
}

/// The busy button's label: its darker picture, and the wheel in its middle; no text, so
/// nothing in it depends on the language. `animated`: the wheel turns (`OBJECTS`).
fn busy_label(animated: bool, step: Option<u8>) -> Value {
    let wheel_w = if animated { WHEEL_W } else { WHEEL_W + 1.0 };
    // The label is centred by its width: a width of 0 puts its start in the middle.
    let start = label_start(BUTTON, 0.0);
    let sprite = match step {
        Some(k) => format!("{WHEEL_SPRITE}_in{k}"),
        None => WHEEL_SPRITE.to_string(),
    };
    let to_wheel = (BUTTON - WHEEL_W) / 2.0 - start;
    let sans = Font::Sans.id();
    let wheel = if animated {
        json!({ "type": "object", "object": "atlas", "atlas": "minecraft:gui", "sprite": sprite, "font": sans, "color": "white" })
    } else {
        json!({ "text": WHEEL.to_string(), "font": sans, "color": "white" })
    };
    let sheet = place(start, &[at(2), at(3)]);
    let first = place(start, &[(0.0, BUSY_BUTTON)]);
    json!({ "text": "", "shadow_color": 0, "extra": [
        { "text": sheet, "font": sans, "color": CARD_TINT },
        { "text": format!("{first}{}", pad(to_wheel)), "font": sans, "color": "white" },
        wheel,
        { "text": pad(-(to_wheel + wheel_w)), "font": sans },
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
    let (sheet_part, code) = qr_parts(&r.qr);
    let mut extra = vec![json!({ "text": code, "font": Font::Sans.id(), "color": "white" })];
    if let Some(t) = timer {
        extra.push(countdown(t));
    }
    let qr = json!({ "text": sheet_part, "font": Font::Sans.id(), "color": CARD_TINT, "shadow_color": 0, "extra": extra });
    let label = |key: &str, color: &str| {
        let mut t = tr(key, r);
        t["font"] = Font::Sans.id().into();
        t["color"] = color.into();
        t
    };
    let open_label = match status {
        Status::Waiting => {
            let mut sheet = json!({ "translate": OPEN_SHEET, "fallback": "" });
            sheet["font"] = Font::Sans.id().into();
            sheet["color"] = CARD_TINT.into();
            let mut bg = json!({ "translate": OPEN_BG, "fallback": "" });
            bg["font"] = Font::Sans.id().into();
            bg["color"] = "white".into();
            json!({ "text": "", "extra": [sheet, bg, label("devhub.open", DARK)], "shadow_color": 0 })
        }
        Status::NotYet => busy_label(animated, None),
        Status::Appearing(k) => busy_label(animated, Some(k)),
    };
    // The second row: each unseen button draws the card's part over itself.
    let unseen = |i: usize, start: f32, w: f32| {
        json!({
            "label": { "text": place(start, &[at(i)]), "font": Font::Sans.id(), "color": CARD_TINT, "shadow_color": 0 },
            "width": w as i32,
        })
    };
    let mut foot_bg = json!({ "translate": FOOT_BG, "fallback": "" });
    foot_bg["font"] = Font::Sans.id().into();
    foot_bg["color"] = KEEP_TINT.into();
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
            { "label": qr, "width": SPACER_W as i32 },
            unseen(7, label_start(BUTTON, 0.0), BUTTON),
            unseen(8, BUTTON + BUTTON_GAP + label_start(BUTTON, 0.0), BUTTON),
            unseen(9, L + BUTTON_GAP + label_start(SPACER_W, 0.0), SPACER_W),
            {
                "label": { "text": "", "extra": [foot_bg, label("devhub.footer", DIM)], "shadow_color": 0 },
                "width": FOOT_W as i32,
            },
        ],
    })
}

/// Access is open: the transfer screen, like the Bedrock gate's (its card A), until the game
/// leaves for the server: a card with the logo, « Connexion au serveur… », what happens
/// next, and an orange bar going to and fro on its rail. No button, nothing closes it
/// (`server_links` without links nor exit button). The card is the first line (two glyphs
/// that take no room, drawn under the rest), every line is centred by the game.
pub fn transfer(r: &Refusal, animated: bool) -> Value {
    let line = |key: &str, font: Font, color: &str| {
        let mut t = tr(key, r);
        t["font"] = font.id().into();
        t["color"] = color.into();
        t
    };
    let sans = Font::Sans.id();
    let half = TRANSFER_W / 2.0;
    let card = format!(
        "{}{TRANSFER_L}{}{TRANSFER_R}{}",
        pad(-half),
        pad(-1.0),
        pad(-(half + 1.0))
    );
    // The bar: sprites side by side that the game animates in step (all from the pack's
    // load); before 1.21.9, the bar still, in the middle of its rail.
    let bar: Vec<Value> = if animated {
        (0..BAR_TILES)
            .map(|i| json!({ "type": "object", "object": "atlas", "atlas": "minecraft:gui", "sprite": format!("devhub:bar{i}"), "font": sans, "color": "white" }))
            .collect()
    } else {
        vec![json!({ "text": BAR_STILL.to_string(), "font": sans, "color": "white" })]
    };
    let mut extra = vec![
        json!({ "text": card, "font": sans, "color": CARD_TINT }),
        json!({ "text": format!("\n\n{LOGO}\n\n\n"), "font": sans, "color": "white" }),
        line("devhub.transfer.title", Font::Heading, TEXT),
        json!({ "text": "\n\n" }),
        line("devhub.transfer.text", Font::Sans, DIM),
        json!({ "text": "\n\n" }),
    ];
    extra.extend(bar);
    extra.push(json!({ "text": "\n".repeat(TRANSFER_ROWS - 1 - TRANSFER_BAR_ROW) }));
    json!({
        "type": "minecraft:server_links",
        "title": "",
        "body": [{ "type": "minecraft:plain_message", "width": 300, "contents": { "text": "", "shadow_color": 0, "extra": extra }}],
        "can_close_with_escape": false,
        "pause": false,
    })
}

/// The transfer card: as wide as Bedrock's (220), from 4 above the first line to 3 under
/// the last (the text is cut 4 beyond its lines, `TRANSFER_ROWS`).
const TRANSFER_W: f32 = 220.0;
const TRANSFER_ROWS: usize = 11;
const TRANSFER_BAR_ROW: usize = 9;
const TRANSFER_TOP: f32 = -4.0;
const TRANSFER_H: f32 = (TRANSFER_ROWS * 9) as f32 + 3.0 - TRANSFER_TOP;
const TRANSFER_L: char = '\u{E030}';
const TRANSFER_R: char = '\u{E031}';
/// The bar: a rail as wide as Bedrock's (the card less 14 on each side), 4 high with round
/// ends, and an orange part 80 wide that goes from one end to the other in 0.9 s and back
/// (in-out sine, like Bedrock's), in 8×8 sprites of 32 texture pixels.
const BAR_TILES: usize = 24;
const BAR_W: f32 = 80.0;
const BAR_FRAMES: usize = 36;
const BAR_RAIL: &str = "#2B2A27";
const BAR_ORANGE: &str = "#E8834E";
const BAR_STILL: char = '\u{E032}';

/// Where the orange part starts at animation frame `f` (GUI pixels from the rail's start).
fn bar_at(f: usize) -> f32 {
    let travel = BAR_TILES as f32 * 8.0 - BAR_W;
    let half = BAR_FRAMES / 2;
    let t = if f < half {
        f as f32 / half as f32
    } else {
        1.0 - (f - half) as f32 / half as f32
    };
    travel * (1.0 - (t * std::f32::consts::PI).cos()) / 2.0
}

/// The rail and the orange part at `at`, `k` texture pixels per GUI pixel, onto `c` from
/// texture row `y`, the rail's start `x0` texture pixels left of the canvas (rows 2 to 6
/// of the 8 of a sprite: centred).
fn draw_bar(c: &mut Canvas, x0: f32, y: f32, k: f32, at: f32) {
    let rail = BAR_TILES as f32 * 8.0;
    c.round_rect(-x0, y + 2.0 * k, rail * k, 4.0 * k, 2.0 * k, rgb(BAR_RAIL));
    c.round_rect(
        -x0 + at * k,
        y + 2.0 * k,
        BAR_W * k,
        4.0 * k,
        2.0 * k,
        rgb(BAR_ORANGE),
    );
}

/// Sprite `i` of the bar: its 8 pixels of every frame, one above the other.
fn bar_tile(i: usize) -> Vec<u8> {
    const S: usize = 32;
    let mut c = Canvas::new(S, S * BAR_FRAMES);
    for f in 0..BAR_FRAMES {
        // Frame by frame, so that nothing spills into the next one.
        let mut frame = Canvas::new(S, S);
        draw_bar(&mut frame, (i * S) as f32, 0.0, 4.0, bar_at(f));
        for y in 0..S {
            for x in 0..S {
                c.px[(f * S + y) * S + x] = frame.px[y * S + x];
            }
        }
    }
    c.png()
}

/// The still bar (before 1.21.9): the orange part in the middle of the rail.
fn bar_still_png() -> Vec<u8> {
    let (tw, th, k) = tex_size(BAR_TILES as f32 * 8.0, 8.0);
    let mut c = Canvas::new(tw, th);
    draw_bar(&mut c, 0.0, 0.0, k, bar_at(BAR_FRAMES / 4));
    c.png()
}

/// The transfer card's two halves (each within a glyph page): one rounded card cut in two.
fn transfer_halves() -> [Vec<u8>; 2] {
    let (tw, th, k) = tex_size(TRANSFER_W / 2.0, TRANSFER_H);
    let mut whole = Canvas::new(tw * 2, th);
    let (w, h) = (whole.w as f32, whole.h as f32);
    whole.round_rect(0.0, 0.0, w, h, 10.0 * k, rgb(SHEET_EDGE));
    whole.round_rect(k, k, w - 2.0 * k, h - 2.0 * k, 9.0 * k, rgb(SHEET_FILL));
    let half = |from: usize| {
        let mut c = Canvas::new(tw, th);
        for y in 0..th {
            for x in 0..tw {
                c.px[y * tw + x] = whole.px[y * whole.w + from + x];
            }
        }
        c.png()
    };
    [half(0), half(tw)]
}

/// A screen again with its colours moved towards the page's by `t` (0: the page, 1: as it
/// is), for the fades: DevHub sends a few of these one after the other (a dialog cannot
/// fade by itself). The game tints pictures by their text's colour; the card's pieces
/// (`CARD_TINT`) go only as dark as the page, the page's own pictures (`KEEP_TINT`) stay.
pub fn faded(screen: &Value, t: f32) -> Value {
    let page = rgb(PAGE);
    let mut v = screen.clone();
    fn walk(v: &mut Value, f: &dyn Fn(&str) -> String) {
        match v {
            Value::Object(m) => {
                if let Some(Value::String(c)) = m.get_mut("color") {
                    *c = f(c);
                }
                for (_, x) in m.iter_mut() {
                    walk(x, f);
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|x| walk(x, f)),
            _ => {}
        }
    }
    let hex = |c: [f32; 3]| {
        format!(
            "#{:02X}{:02X}{:02X}",
            c[0].round() as u8,
            c[1].round() as u8,
            c[2].round() as u8
        )
    };
    let t = t.clamp(0.0, 1.0);
    walk(&mut v, &|c: &str| {
        if c == KEEP_TINT {
            return c.to_string();
        }
        if c == CARD_TINT {
            let low = page[0] as f32 / rgb(SHEET_FILL)[0] as f32;
            let k = 255.0 * (low + (1.0 - low) * t);
            return hex([k; 3]);
        }
        let from = if c == "white" { [255; 3] } else { rgb(c) };
        hex(std::array::from_fn(|i| {
            page[i] as f32 + (from[i] as f32 - page[i] as f32) * t
        }))
    });
    v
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
        WHEEL,
        STEPS[0],
        STEPS[1],
        STEPS[2],
        TRANSFER_L,
        TRANSFER_R,
        BAR_STILL,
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
    let [tl, tr] = transfer_halves();
    add("assets/devhub/textures/font/transfer_l.png", tl);
    add("assets/devhub/textures/font/transfer_r.png", tr);
    add("assets/devhub/textures/font/bar.png", bar_still_png());
    for i in 0..BAR_TILES {
        let base = format!("assets/devhub/textures/gui/sprites/bar{i}.png");
        add(&base, bar_tile(i));
        add(
            &format!("{base}.mcmeta"),
            json!({ "animation": { "frametime": 1, "interpolate": false } })
                .to_string()
                .into_bytes(),
        );
    }
    for p in sheet() {
        let g = glyph(p.c)?;
        providers.push(json!({
            "type": "bitmap",
            "file": format!("devhub:font/{}.png", p.file),
            "height": g.h as i32,
            "ascent": g.ascent,
            "chars": [p.c.to_string()],
        }));
        add(
            &format!("assets/devhub/textures/font/{}.png", p.file),
            sheet_png(&p),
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
        panel_png(L - 1.0, 19.0, "#141414", "#2E2E2E"),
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
        "assets/devhub/textures/font/busy.png",
        panel_png(BUTTON, 20.0, BUSY, BUSY),
    );
    add(
        "assets/devhub/textures/font/wheel.png",
        wheel_png(1, WHEEL_RING, WHEEL_ARC),
    );
    add(
        "assets/devhub/textures/gui/sprites/wheel.png",
        wheel_png(WHEEL_FRAMES, WHEEL_RING, WHEEL_ARC),
    );
    add(
        "assets/devhub/textures/gui/sprites/wheel.png.mcmeta",
        json!({ "animation": { "frametime": 1, "interpolate": false } })
            .to_string()
            .into_bytes(),
    );
    // Its fade in: the same wheel, turning in step, less opaque.
    for k in 1..=WHEEL_IN {
        let base = format!("assets/devhub/textures/gui/sprites/wheel_in{k}.png");
        let alpha = k as f32 / (WHEEL_IN + 1) as f32;
        add(
            &base,
            wheel_png_alpha(WHEEL_FRAMES, WHEEL_RING, WHEEL_ARC, alpha),
        );
        add(
            &format!("{base}.mcmeta"),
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
    for font in [Font::Sans, Font::Title, Font::Heading, Font::Mono] {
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
        // The heading shares the title's file.
        if font != Font::Heading {
            add(
                &format!("assets/devhub/font/{}", font.file()),
                font.bytes().to_vec(),
            );
        }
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
    // The ⚠ button the game puts at the top of a server's dialog (it opens its own warning
    // screen): drawn transparent, Mathéo wants it hidden; it stays there, and clickable.
    for name in [
        "warning_button",
        "warning_button_highlighted",
        "warning_button_disabled",
    ] {
        add(
            &format!("assets/minecraft/textures/gui/sprites/dialog/{name}.png"),
            solid_png(20, 20, None),
        );
    }
    for (name, data) in loading::files() {
        add(&name, data);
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
            (QR_WHITE, QR_ASCENT as f32),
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
        let tall = u32::from_be_bytes(png[20..24].try_into().unwrap());
        assert!(tall as f32 <= MAX_TEX && tall >= 240, "{tall}");
        // The card's pieces: one texture pixel per GUI pixel, within the limit.
        for p in sheet() {
            let g = glyph(p.c).unwrap();
            assert!(
                p.w <= MAX_TEX && g.h <= MAX_TEX && g.ascent as f32 <= g.h,
                "{}",
                p.file
            );
            let png = sheet_png(&p);
            let size = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            assert_eq!((size(16) as f32, size(20) as f32), (p.w, g.h), "{}", p.file);
        }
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
                    let font = [Font::Sans, Font::Title, Font::Heading, Font::Mono]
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
            let busy = busy_label(animated, None);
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
        // under the QR code (it draws it); then three unseen ones. Then the foot alone on
        // its row, centred like Bedrock's. The unseen ones do nothing, and show only what
        // is behind them (and the foot's text).
        for row in [&a[..3], &a[3..6]] {
            let widths: f32 = row
                .iter()
                .map(|b| b["width"].as_f64().unwrap() as f32)
                .sum();
            assert_eq!(widths + 2.0 * BUTTON_GAP, W);
            assert_eq!(row[2]["width"], SPACER_W as i64);
        }
        assert_eq!(a[6]["width"], FOOT_W as i64);
        for b in &a[2..] {
            assert!(b.get("action").is_none());
        }
        for (b, i) in a[3..6].iter().zip(7..) {
            let t = b["label"]["text"].as_str().unwrap();
            assert!(t.contains(sheet()[i].c));
            assert!(Font::Sans.width(t).abs() < 0.01);
        }
        // The first row's unseen button draws the QR code (up from its label, which takes
        // no room).
        let label = &a[2]["label"];
        let sheet_part = label["text"].as_str().unwrap();
        let card = label["extra"][0]["text"].as_str().unwrap();
        assert!(card.contains(QR_CARD));
        assert!(Font::Sans.width(card).abs() < 0.01);
        assert!(Font::Sans.width(sheet_part).abs() < 0.01);
        assert_eq!(label["color"], CARD_TINT);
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
        let left = QR_X + off;
        let label = qr_label(&r.qr);
        // The label starts in the middle of its button.
        let mut x = L + BUTTON_GAP + SPACER_W / 2.0;
        let mut seen = std::collections::HashSet::new();
        {
            let t = label.as_str();
            for c in t.chars() {
                if c == QR_CARD {
                    assert!((x - QR_X).abs() < 0.01, "{x}");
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
        // The white square from `QR_Y` under the body's top down to the first row's line,
        // its label's (6 under its button's top, on pixel 7), the button `BODY_TO_BUTTONS`
        // under the body; inside the card, right of the line between the columns.
        let baseline = (ROWS * 9) as f32 + BODY_TO_BUTTONS + 13.0;
        let g = glyph(QR_CARD).unwrap();
        assert_eq!(baseline - g.ascent as f32, QR_Y);
        assert!(QR_Y + QR_WHITE < baseline - 7.0 && g.ascent as f32 <= g.h);
        assert!(QR_X > DIVIDER + 10.0 && QR_X + QR_WHITE < W + SHEET_SIDE - 10.0);
        assert!(QR_Y > SHEET_TOP + 8.0);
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
        let label = &d["actions"][2]["label"];
        let parts = label["extra"][1]["extra"].as_array().unwrap();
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
        let start = L + BUTTON_GAP + label_start(SPACER_W, 0.0);
        let middle = start + Font::Sans.width(&lead) + w / 2.0;
        assert!((middle - (QR_X + QR_WHITE / 2.0)).abs() <= 0.25, "{middle}");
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
        // Without a countdown, nothing after the QR code.
        assert!(
            dialog(&r, Status::Waiting, true)["actions"][2]["label"]["extra"]
                .as_array()
                .is_some_and(|e| e.len() == 1)
        );
        // Under the white square, inside the card: the text (6 high over its baseline,
        // its label's row) between the square and the card's bottom edge.
        assert!(ROW1_BASE - 6.5 > QR_Y + QR_WHITE + 3.0 && ROW1_BASE < SHEET_BOTTOM - 5.0);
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

    /// The big card: each piece at its place in the label or row that draws it, and
    /// between them the pieces cover the card from the body's top to under the buttons;
    /// the frame pieces paint the card over the body's focus frame and a pixel either side.
    #[test]
    fn the_big_card_is_drawn_by_its_pieces() {
        let r = refusal();
        // In a label: where each glyph starts.
        let starts = |label: &str, start: f32| {
            let mut x = start;
            let mut out = Vec::new();
            for c in label.chars() {
                if let Some(w) = space(c) {
                    x += w;
                } else if let Some(g) = glyph(c) {
                    out.push((c, x));
                    x += g.advance();
                } else {
                    x += Font::Sans.width(&c.to_string());
                }
            }
            assert!((x - start).abs() < 0.01, "{x} {start}");
            out
        };
        let sheet = sheet();
        let check = |label: &str, start: f32, pieces: &[usize]| {
            let seen = starts(label, start);
            for &i in pieces {
                let p = &sheet[i];
                let at = seen.iter().find(|s| s.0 == p.c).expect(p.file).1;
                assert!((at - p.x).abs() < 0.01, "{} {at}", p.file);
            }
        };
        let start = L + BUTTON_GAP + label_start(SPACER_W, 0.0);
        check(&qr_label(&r.qr), start, &[4, 10, 5, 6]);
        for french in [true, false] {
            let lang: Value = serde_json::from_slice(&lang_file(french)).unwrap();
            let label_w = Font::Sans.width(text_of("devhub.open", french));
            let sheet = lang[OPEN_SHEET].as_str().unwrap();
            check(sheet, label_start(BUTTON, label_w), &[2, 3]);
        }
        // The upper part in the body's first row, as wide as every row.
        let body = grid(&r).to_string();
        assert!(body.contains(sheet[0].c) && body.contains(sheet[1].c));
        // Upper and lower parts side by side, edge to edge, top to bottom.
        assert_eq!(sheet[0].x + sheet[0].w, sheet[1].x);
        assert_eq!(sheet[0].x, -SHEET_SIDE);
        assert_eq!(sheet[1].x + sheet[1].w + 1.0, W);
        assert_eq!(sheet[1].x + sheet[1].w, sheet[10].x);
        assert_eq!(sheet[10].x + sheet[10].w, W + SHEET_SIDE);
        assert_eq!(sheet[0].y + sheet[0].h, sheet[2].y);
        assert_eq!(sheet[2].y + sheet[2].h, SHEET_BOTTOM);
        // The card: page outside, edge, fill, the line between the columns.
        assert_eq!(sheet_color(-SHEET_SIDE - 1.0, 50.0), rgb(PAGE));
        assert_eq!(sheet_color(-SHEET_SIDE, 50.0), rgb(SHEET_EDGE));
        assert_eq!(sheet_color(100.0, 50.0), rgb(SHEET_FILL));
        assert_eq!(sheet_color(DIVIDER, 50.0), rgb("#2A2A2A"));
        assert_eq!(sheet_color(-SHEET_SIDE, SHEET_TOP), rgb(PAGE)); // rounded corner
        assert_eq!(sheet_color(100.0, SHEET_BOTTOM), rgb(PAGE));
        // The frame pieces: opaque on the frame's lines and a pixel either side, clear
        // elsewhere.
        let frame = |gx: f32, gy: f32| {
            let p = if gx < sheet[6].x {
                &sheet[5]
            } else {
                &sheet[6]
            };
            let png = sheet_png(p);
            png_alpha(&png, p.w as usize, (gx - p.x) as usize, (gy - p.y) as usize) == 255
        };
        let bottom = (ROWS * 9 + 3) as f32;
        for d in [-1.0, 0.0, 1.0] {
            for gx in [-15.0, 100.0, 300.0, W + 10.0] {
                assert!(
                    frame(gx, SHEET_TOP + d) && frame(gx, bottom + d),
                    "{gx} {d}"
                );
            }
            for gy in [-3.0, 50.0, 150.0] {
                assert!(frame(-SHEET_SIDE + d, gy) && frame(W + SHEET_SIDE - 1.0 + d, gy));
            }
        }
        assert!(!frame(100.0, 50.0) && !frame(DIVIDER, 50.0));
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
            "assets/minecraft/textures/gui/sprites/dialog/warning_button.png",
            "assets/minecraft/textures/gui/sprites/dialog/warning_button_highlighted.png",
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

    #[test]
    fn a_fade_moves_the_colours_from_the_page() {
        let r = refusal();
        let d = dialog_timed(&r, Status::Waiting, true, None);
        let colors = |v: &Value| {
            let mut out = Vec::new();
            fn walk(v: &Value, out: &mut Vec<String>) {
                match v {
                    Value::Object(m) => {
                        if let Some(Value::String(c)) = m.get("color") {
                            out.push(c.clone());
                        }
                        m.values().for_each(|x| walk(x, out));
                    }
                    Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                    _ => {}
                }
            }
            walk(v, &mut out);
            out
        };
        // Faded all the way: everything is the page, the card's pieces as dark as it.
        let gone = faded(&d, 0.0);
        let page = rgb(PAGE);
        let card = (rgb(SHEET_FILL)[0] as f32
            * rgb(&faded(&json!({"color": CARD_TINT}), 0.0)["color"]
                .as_str()
                .unwrap()
                .to_string())[0] as f32
            / 255.0)
            .round() as u8;
        assert!(card.abs_diff(page[0]) <= 1, "{card}");
        for c in colors(&gone) {
            // The card's pieces: a grey that makes their fill the page's.
            assert!(c == "#121212" || c == KEEP_TINT || c == "#AAAAAA", "{c}");
        }
        // Not faded: as it was (named colours written out).
        assert_eq!(faded(&json!({"color": "#E0844F"}), 1.0)["color"], "#E0844F");
        assert_eq!(faded(&json!({"color": "white"}), 0.5)["color"], "#898989");
        // The card's pieces, the transfer screen's too, carry their own colour.
        assert!(colors(&d).iter().any(|c| c == CARD_TINT));
        assert!(colors(&transfer(&r, true)).iter().any(|c| c == CARD_TINT));
        assert!(colors(&d).iter().any(|c| c == KEEP_TINT));
    }

    #[test]
    fn the_transfer_screen_is_a_card_with_a_sliding_bar() {
        let r = refusal();
        let t = transfer(&r, true);
        let extra = t["body"][0]["contents"]["extra"].as_array().unwrap();
        // The card takes no room and stays within its first line.
        let card = extra[0]["text"].as_str().unwrap();
        assert!(Font::Sans.width(card).abs() < 0.01);
        assert!(card.contains(TRANSFER_L) && card.contains(TRANSFER_R));
        let bar: Vec<&Value> = extra.iter().filter(|p| p["sprite"].is_string()).collect();
        assert_eq!(bar.len(), BAR_TILES);
        // As many lines as the card covers, the bar on its own.
        let text: String = extra.iter().filter_map(|p| p["text"].as_str()).collect();
        assert_eq!(text.matches('\n').count(), TRANSFER_ROWS - 1);
        // The texts fit in the card, inside its margins (14, like Bedrock's).
        for french in [true, false] {
            for (key, font) in [
                ("devhub.transfer.title", Font::Heading),
                ("devhub.transfer.text", Font::Sans),
            ] {
                let w = font.width(text_of(key, french));
                assert!(w <= TRANSFER_W - 28.0, "{key} {w}");
            }
        }
        assert_eq!(BAR_TILES as f32 * 8.0, TRANSFER_W - 28.0);
        // The bar goes from one end to the other and back.
        assert_eq!(bar_at(0), 0.0);
        assert!((bar_at(BAR_FRAMES / 2) - (TRANSFER_W - 28.0 - BAR_W)).abs() < 0.01);
        assert!(bar_at(BAR_FRAMES - 1) < 2.0);
        // Before 1.21.9: the still bar.
        assert!(transfer(&r, false).to_string().contains(BAR_STILL));
    }

    #[test]
    fn labels_start_where_the_game_puts_them() {
        // Whole pixels: half the button rounded down, less half the label rounded up then
        // down.
        assert_eq!(label_start(117.0, 0.0), 58.0);
        assert_eq!(label_start(190.0, 0.0), 95.0);
        assert_eq!(label_start(117.0, 84.25), 58.0 - 42.0);
        assert_eq!(label_start(117.0, 85.0), 58.0 - 42.0);
        // The wheel fades in on its own: the button and the card do not change.
        let r = refusal();
        let busy = dialog(&r, Status::NotYet, true);
        for k in 1..=WHEEL_IN {
            let step = dialog(&r, Status::Appearing(k), true);
            let name = format!("{WHEEL_SPRITE}_in{k}");
            assert!(step.to_string().contains(&name));
            assert_eq!(
                step.to_string().replace(&name, WHEEL_SPRITE),
                busy.to_string()
            );
        }
        let names: Vec<String> = files().unwrap().into_iter().map(|f| f.0).collect();
        assert!(
            names.contains(&"assets/devhub/textures/gui/sprites/wheel_in1.png.mcmeta".to_string())
        );
    }
}
