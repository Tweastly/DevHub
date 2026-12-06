//! The gate's full-screen menu for a refused Java player, like the Bedrock gate's: the
//! dialog of the configuration phase (no world: the whole screen is DevHub's), in two
//! columns, with the texts on the left and the QR code on a card on the right.
//!
//! Laid out like the Bedrock gate's: logo, title and intro, the link in a box as wide as
//! the column, three numbered steps, then the two buttons side by side (pictures in the
//! text, clickable: `click_event` custom `devhub:open` / `devhub:close`), the QR card as
//! tall as the column on the right, and « Protégé par DevHub » centred at the bottom. The
//! dialog has no button of its own (`server_links` without links nor exit button): a
//! dialog button, even drawn clear, stays a button you can click (seen in 26.3).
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
use crate::portguard::qr::{rgba_png, Qr};
use serde_json::{json, Value};
use std::sync::LazyLock;

/// Width of the left column, the gap, the card (GUI pixels), and of every row.
const L: f32 = 236.0;
const G: f32 = 20.0;
const CARD: f32 = 164.0;
const W: f32 = L + G + CARD;
/// The two buttons under the steps: each half the column, a gap of `BUTTON_GAP` between.
const BUTTON: f32 = (L - BUTTON_GAP) / 2.0;
const BUTTON_GAP: f32 = 8.0;
/// Rows of the menu's body (9 pixels each): it fits a 1080p screen at interface scale 4
/// (270 high, the dialog's header and footer take 33 each), without scrolling.
const ROWS: usize = 22;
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
const DARK: &str = "#1A1A1A";
const BUSY: &str = "#AE6A44";
const WHEEL_RING: &str = "#6E4126";
const WHEEL_ARC: &str = "#2B1A10";

// Bitmap glyphs (in every font of the pack, before the TrueType one).
const LOGO: char = '\u{E001}';
const QR_CARD: char = '\u{E002}';
const LINK_BOX: char = '\u{E003}';
const OPEN_BUTTON: char = '\u{E004}';
const CLOSE_BUTTON: char = '\u{E005}';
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
    Some(match c {
        // Over rows 0 and 1, on row 1.
        LOGO => Glyph {
            file: "logo",
            w: 18.0,
            h: 18.0,
            ascent: 16,
        },
        // From the logo's row down to the buttons' (19): its bottom on the row's bottom.
        QR_CARD => Glyph {
            file: "card",
            w: CARD,
            h: CARD,
            ascent: CARD as i32 - 2,
        },
        // As wide as the left column, centred on the text of its row.
        LINK_BOX => Glyph {
            file: "box",
            w: L - 1.0,
            h: 19.0,
            ascent: 13,
        },
        // A whole button (20 high; its label's row starts 6 below its top).
        OPEN_BUTTON | CLOSE_BUTTON | BUSY_BUTTON => Glyph {
            file: match c {
                OPEN_BUTTON => "open",
                CLOSE_BUTTON => "close",
                _ => "busy",
            },
            w: BUTTON - 1.0,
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

/// The QR code on a white square, on a dark card.
fn card_png(qr_text: &str) -> Option<Vec<u8>> {
    let q = Qr::new(qr_text, 0)?;
    let (s, _, f) = tex_size(CARD, CARD);
    let mut c = bordered(s, s, f, 7.5, "#1B1B1B", "#2A2A2A");
    let inset = (12.0 * f).round() as usize;
    let white = s - 2 * inset;
    c.round_rect(
        inset as f32,
        inset as f32,
        white as f32,
        white as f32,
        3.0 * f,
        [255; 3],
    );
    // Modules as large as fit with a margin of two on each side, centred.
    let m = white / (q.width + 4);
    let at = inset + (white - m * q.width) / 2;
    for y in 0..q.width {
        for x in 0..q.width {
            if q.dark(x, y) {
                c.rect(at + x * m, at + y * m, m, m, [0; 3]);
            }
        }
    }
    Some(c.png())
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
pub const TEXTS: [(&str, &str, &str); 11] = [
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
    ("devhub.foot", "Protégé par DevHub", "Protected by DevHub"),
    ("devhub.open", "J'ai ouvert l'accès", "I've opened access"),
    ("devhub.close", "Fermer", "Close"),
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
        Cell {
            key: "devhub.foot",
            font: Font::Sans,
            span: (0.0, W),
            centred: true,
        },
        left("devhub.intro1", Font::Sans),
        left("devhub.intro2", Font::Sans),
        step("devhub.step1"),
        step("devhub.step2"),
        step("devhub.step3"),
        Cell {
            key: "devhub.open",
            font: Font::Sans,
            span: (0.0, BUTTON - 1.0),
            centred: true,
        },
        Cell {
            key: "devhub.close",
            font: Font::Sans,
            span: (BUTTON + BUTTON_GAP, L - 1.0),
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
    /// The wheel, turning (an object of the interface atlas) or still (a glyph).
    fn wheel(mut self, x: f32, animated: bool) -> Row {
        if !animated {
            return self.glyph(x, WHEEL, WHEEL_W);
        }
        self.to(x);
        self.parts.push(json!({
            "type": "object", "object": "atlas",
            "atlas": "minecraft:gui", "sprite": WHEEL_SPRITE,
            "font": Font::Sans.id(), "color": "white",
        }));
        self.x = x + WHEEL_W;
        self
    }
    /// Makes the last piece clickable: the game sends `id` back (custom click).
    fn on(mut self, id: &str) -> Row {
        if let Some(p) = self.parts.last_mut() {
            p["click_event"] = json!({ "action": "custom", "id": id });
        }
        self
    }
    /// A clickable stretch of nothing, from `x` to `to`: the rows above and below a button
    /// are clickable where it covers them (a click is matched on its 9-pixel row).
    fn blank(mut self, x: f32, to: f32, id: &str) -> Row {
        self.to(x);
        self.parts
            .push(json!({ "text": pad(to - x), "font": Font::Sans.id() }));
        self.x = to;
        self.on(id)
    }
    fn then(self, f: impl FnOnce(Row) -> Row) -> Row {
        f(self)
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
/// `animated`: the game draws objects in texts (`OBJECTS`), so the wheel turns.
pub fn grid(r: &Refusal, status: Status, animated: bool) -> Value {
    let link = r.short();
    const OPEN: &str = "devhub:open";
    const CLOSE: &str = "devhub:close";
    let around = || {
        Row::new()
            .blank(0.0, BUTTON, OPEN)
            .blank(BUTTON + BUTTON_GAP, L, CLOSE)
    };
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
        Row::new()
            .glyph(0.0, LINK_BOX, L - 1.0)
            .text(LINK_PAD, link, Font::Sans, "white")
            .end(),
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
        around().end(),
        match status {
            Status::Waiting => Row::new()
                .glyph(0.0, OPEN_BUTTON, BUTTON - 1.0)
                .on(OPEN)
                .cell("devhub.open", DARK, r)
                .on(OPEN),
            Status::NotYet => Row::new().glyph(0.0, BUSY_BUTTON, BUTTON - 1.0).on(OPEN),
        }
        .glyph(BUTTON + BUTTON_GAP, CLOSE_BUTTON, BUTTON - 1.0)
        .on(CLOSE)
        .cell("devhub.close", TEXT, r)
        .on(CLOSE)
        // Last on its row, so that a width the game would give it otherwise moves nothing
        // else on the row.
        .then(|row| match status {
            Status::NotYet => row.wheel(((BUTTON - 1.0 - WHEEL_W) / 2.0).round(), animated),
            Status::Waiting => row,
        })
        .end(),
        around().glyph(L + G, QR_CARD, CARD).end(),
        Row::new().end(),
        Row::new().cell("devhub.foot", DIM, r).end(),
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

/// The menu: no title (the whole screen is the body), its buttons in the body, and no
/// button of the dialog's own: a `server_links` dialog lists the server's links (DevHub
/// sends none) and has a button at the bottom only with an `exit_action`.
pub fn dialog(r: &Refusal, status: Status, animated: bool) -> Value {
    json!({
        "type": "minecraft:server_links",
        "title": "",
        // Wider than the rows: the widget keeps a margin on each side and wraps a row
        // that reaches it (seen in 26.3); the rows stay centred.
        "body": [{ "type": "minecraft:plain_message", "width": (W as i32) + 40, "contents": grid(r, status, animated) }],
        "can_close_with_escape": false,
        "pause": false,
        // A click leaves the menu as it is (no « En attente du serveur » screen of the game,
        // seen in 26.3): DevHub answers with the next screen (busy button, transfer screen,
        // or « À bientôt ! »). Allowed because the game is not paused.
        "after_action": "none",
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
pub fn files(qr_text: &str) -> Option<Vec<(String, Vec<u8>)>> {
    let mut providers = vec![space_provider()];
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: &str, data: Vec<u8>| out.push((name.to_string(), data));
    for c in [
        LOGO,
        QR_CARD,
        LINK_BOX,
        OPEN_BUTTON,
        CLOSE_BUTTON,
        BUSY_BUTTON,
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
    add("assets/devhub/textures/font/card.png", card_png(qr_text)?);
    add(
        "assets/devhub/textures/font/box.png",
        panel_png(L - 1.0, 19.0, "#1B1B1B", "#2E2E2E"),
    );
    add(
        "assets/devhub/textures/font/open.png",
        panel_png(BUTTON - 1.0, 20.0, ORANGE, ORANGE),
    );
    add(
        "assets/devhub/textures/font/busy.png",
        panel_png(BUTTON - 1.0, 20.0, BUSY, BUSY),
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
    add(
        "assets/devhub/textures/font/close.png",
        panel_png(BUTTON - 1.0, 20.0, "#1D1D1D", "#2E2E2E"),
    );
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
            "shift": [0, 0],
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
    // The game's buttons: clear, so that the dialog's own button is just its text (the
    // footer); the menu's buttons are pictures in its body. A sprite keeps the game's size,
    // 200×20, or it is drawn in magenta and black (seen in 26.3).
    let meta = json!({ "gui": { "scaling": { "type": "nine_slice", "width": 200, "height": 20, "border": 3 } } })
        .to_string()
        .into_bytes();
    for name in ["button", "button_highlighted", "button_disabled"] {
        let base = format!("assets/minecraft/textures/gui/sprites/widget/{name}.png");
        add(&base, solid_png(200, 20, None));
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
            (CARD, CARD),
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
        let png = card_png("DEV.EXAMPLE.COM/A/K7F3QZ").unwrap();
        let side = u32::from_be_bytes(png[16..20].try_into().unwrap());
        assert!(side as f32 <= MAX_TEX && side >= 200, "{side}");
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
            for (status, animated) in [
                (Status::Waiting, true),
                (Status::NotYet, true),
                (Status::NotYet, false),
            ] {
                let g = grid(&r, status, animated);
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

    /// What a click at `x` on a row reaches, found as the game does: each character takes
    /// its width off what is left of `x`, and the one that takes it below zero is hit.
    fn hit(row: &[Value], lang: &Value, x: f32) -> Option<String> {
        let mut left = x;
        for part in row {
            if part["sprite"] == WHEEL_SPRITE {
                left -= WHEEL_W;
                if left < 0.0 {
                    return part["click_event"]["id"].as_str().map(String::from);
                }
                continue;
            }
            let font = [Font::Sans, Font::Title, Font::Mono]
                .into_iter()
                .find(|f| part["font"] == f.id())?;
            let s = match part["translate"].as_str() {
                Some(k) => lang[k].as_str().unwrap().to_string(),
                None => part["text"].as_str().unwrap().to_string(),
            };
            for c in s.chars() {
                left -= font.width(&c.to_string());
                if left < 0.0 {
                    return part["click_event"]["id"].as_str().map(String::from);
                }
            }
        }
        None
    }

    /// The buttons answer a click anywhere on them, on the three rows they cover, in both
    /// languages; the rest of the menu does not.
    #[test]
    fn the_buttons_are_clickable_where_they_are_drawn() {
        let r = refusal();
        for french in [true, false] {
            let lang: Value = serde_json::from_slice(&lang_file(french)).unwrap();
            let g = grid(&r, Status::NotYet, true);
            let mut rows: Vec<Vec<Value>> = vec![Vec::new()];
            for part in g["extra"].as_array().unwrap() {
                if part["text"] == "\n" {
                    rows.push(Vec::new());
                } else {
                    rows.last_mut().unwrap().push(part.clone());
                }
            }
            // The menu is centred: x counts from its left edge.
            for (i, row) in rows.iter().enumerate() {
                for x in (0..W as i32).map(|x| x as f32 + 0.5) {
                    let want = match (i, x) {
                        (17..=19, x) if x < BUTTON => Some("devhub:open"),
                        (17..=19, x) if (BUTTON + BUTTON_GAP..L).contains(&x) => {
                            Some("devhub:close")
                        }
                        _ => None,
                    };
                    assert_eq!(hit(row, &lang, x).as_deref(), want, "row {i}, x {x}");
                }
            }
        }
    }

    #[test]
    fn the_pack_has_its_fonts_pictures_and_texts() {
        let files = files("DEV.EXAMPLE.COM/A/K7F3QZ").unwrap();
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
        assert!(d.contains("devhub.foot") && !d.contains("exit_action"));
        assert!(!d.contains("wait_for_response"));
        assert!(d.contains("dev.example.com/a/K7F3QZ"));
    }
}
