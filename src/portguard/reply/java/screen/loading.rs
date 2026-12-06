//! The game's « Chargement du terrain » screen, once the player goes on to the server: the
//! transfer card again (choice of Mathéo), so the transfer screen and the game's own loading
//! look like one screen. The pack stays loaded on the server, and that screen writes one
//! text, `multiplayer.downloadingTerrain`, centred, in the game's own font
//! (`minecraft:default`): the pack's language files give it characters of its own that the
//! pack adds to that font (pictures, and the pack's spaces), which draw the card, the logo,
//! the title and the text. A bitmap glyph cannot rise above the line by more than its own
//! height (the game refuses an ascent over the height), so every picture goes down to the
//! line, transparent below what it shows, and the line is under the card's text: the game's
//! own progress bar, drawn under its text, falls where the card's bar is. The game's bar
//! cannot be restyled (drawn by the game, not a picture of the pack), so the card has no bar
//! of its own here. Also shown by the game when a player changes dimension (portals).

use super::{
    glyph, pad, rgb, space_provider, Canvas, Font, DIM, MAX_TEX, OVERSAMPLE, TEXT, TRANSFER_L,
    TRANSFER_R, TRANSFER_W,
};
use crate::portguard::qr::tinted_png;
use ab_glyph::{Font as _, FontRef, PxScale};
use serde_json::json;
#[cfg(test)]
use serde_json::Value;

/// The game's key for that screen's text.
pub const KEY: &str = "multiplayer.downloadingTerrain";

/// The line, in the transfer card's coordinates (the top of its first text row is 0): just
/// under its text, so that the game's bar, under its text, is where the card's bar was.
const LINE: f32 = 77.0;
/// The card's rows (the transfer screen's): the logo on row 2, the title on row 5, the text
/// on row 7; a row's text sits on its pixel 7.
const TITLE_BASE: f32 = 5.0 * 9.0 + 7.0;
const TEXT_BASE: f32 = 7.0 * 9.0 + 7.0;
const LOGO_TOP: f32 = 2.0 * 9.0 + 7.0 - 16.0;
const LOGO_SIZE: f32 = 18.0;

const CARD_L: char = '\u{E040}';
const CARD_R: char = '\u{E041}';
const LOGO_TALL: char = '\u{E042}';
/// The texts' pieces: French from U+E050, English from U+E070 (a picture is at most
/// `MAX_TEX` texture pixels wide, so a text is cut into pieces side by side).
const FRENCH: u32 = 0xE050;
const ENGLISH: u32 = 0xE070;

/// One of the pictures of this screen: its character, file, size on screen (GUI pixels)
/// and PNG.
pub struct Picture {
    pub c: char,
    pub file: String,
    pub w: f32,
    pub h: f32,
    pub png: Vec<u8>,
}

/// The two texts of the card in a language, as pictures cut in pieces.
fn texts(french: bool) -> Vec<Vec<Picture>> {
    let base = if french { FRENCH } else { ENGLISH };
    let lang = if french { "fr" } else { "en" };
    let mut next = base;
    let mut out = vec![];
    for (i, (key, font, color, baseline)) in [
        ("devhub.transfer.title", Font::Heading, TEXT, TITLE_BASE),
        ("devhub.transfer.text", Font::Sans, DIM, TEXT_BASE),
    ]
    .into_iter()
    .enumerate()
    {
        let (px, w, h) = text_picture(super::text_of(key, french), font, baseline);
        let mut pieces = vec![];
        let mut x = 0;
        while x < w {
            let pw = (w - x).min(MAX_TEX as usize);
            debug_assert_eq!(pw % OVERSAMPLE as usize, 0);
            let mut piece = vec![0u8; pw * h];
            for y in 0..h {
                piece[y * pw..(y + 1) * pw].copy_from_slice(&px[y * w + x..y * w + x + pw]);
            }
            // The game moves on by a picture's last column that shows (not its width):
            // that column is never fully transparent.
            piece[pw - 1] = piece[pw - 1].max(1);
            pieces.push(Picture {
                c: char::from_u32(next).unwrap(),
                file: format!("load_{lang}{i}_{}", pieces.len()),
                w: pw as f32 / OVERSAMPLE,
                h: h as f32 / OVERSAMPLE,
                png: tinted_png(pw as u32, h as u32, rgb(color), &piece),
            });
            next += 1;
            x += pw;
        }
        out.push(pieces);
    }
    out
}

/// A text drawn like the game draws a TrueType font (`OVERSAMPLE` texture pixels a GUI
/// pixel, each character on a whole texture pixel, advances rounded the same way): its
/// opacity, from the top of the font down to the line, and its size.
fn text_picture(s: &str, font: Font, baseline: f32) -> (Vec<u8>, usize, usize) {
    let f = FontRef::try_from_slice(font.bytes()).expect("the pack's font");
    let em = (font.size() * OVERSAMPLE).round();
    let upem = f.units_per_em().unwrap_or(1000.0);
    let scale = PxScale::from(em * f.height_unscaled() / upem);
    let ascent = (f.ascent_unscaled() * em / upem).ceil();
    let top = baseline - (ascent / OVERSAMPLE).ceil();
    // Whole GUI pixels wide (the game rounds a picture's advance).
    let w = ((font.width(s) + 1.0).ceil() * OVERSAMPLE) as usize;
    let h = ((LINE - top) * OVERSAMPLE) as usize;
    let base_y = (baseline - top) * OVERSAMPLE;
    let mut a = vec![0u8; w * h];
    let mut pen = 0.0f32;
    for c in s.chars() {
        let id = f.glyph_id(c);
        let g = id.with_scale_and_position(scale, ab_glyph::point(pen, base_y));
        if let Some(o) = f.outline_glyph(g) {
            let b = o.px_bounds();
            o.draw(|x, y, cov| {
                let (x, y) = (b.min.x as i32 + x as i32, b.min.y as i32 + y as i32);
                if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                    let p = &mut a[y as usize * w + x as usize];
                    *p = (*p).max((cov.clamp(0.0, 1.0) * 255.0).round() as u8);
                }
            });
        }
        pen += (f.h_advance_unscaled(id) * em / upem).round();
    }
    (a, w, h)
}

/// The logo, from its row down to the line (transparent under it).
fn logo_tall() -> Picture {
    let h = LINE - LOGO_TOP;
    // Whole GUI pixels wide (the game rounds a picture's advance): 3 texture pixels each.
    let k = 3.0;
    let (tw, th) = ((LOGO_SIZE * k) as usize, (h * k) as usize);
    debug_assert!(th as f32 <= MAX_TEX);
    let mut c = Canvas::new(tw, th);
    let (lw, lh, logo) =
        decode_png(include_bytes!("../../../../../assets/minecraft/logo.png")).expect("the logo");
    let side = (LOGO_SIZE * k).round() as usize;
    // Each texture pixel: the mean of the logo's pixels under it.
    for y in 0..side.min(th) {
        for x in 0..side.min(tw) {
            let (x0, x1) = (x * lw / side, ((x + 1) * lw / side).max(x * lw / side + 1));
            let (y0, y1) = (y * lh / side, ((y + 1) * lh / side).max(y * lh / side + 1));
            let mut sum = [0f32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = &logo[(sy * lw + sx) * 4..(sy * lw + sx) * 4 + 4];
                    let a = p[3] as f32 / 255.0;
                    for i in 0..3 {
                        sum[i] += p[i] as f32 * a;
                    }
                    sum[3] += a;
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as f32;
            if sum[3] > 0.0 {
                let color = [0, 1, 2].map(|i| (sum[i] / sum[3]).round() as u8);
                c.blend(x, y, color, sum[3] / n);
            }
        }
    }
    let last = c.w - 1;
    c.px[last][3] = c.px[last][3].max(1);
    Picture {
        c: LOGO_TALL,
        file: "load_logo".into(),
        w: tw as f32 / k,
        h,
        png: c.png(),
    }
}

/// An 8-bit RGBA PNG, not interlaced (the pack's own logo): its size and pixels.
fn decode_png(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    use std::io::Read;
    let be = |o: usize| u32::from_be_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    let (w, h) = (be(16) as usize, be(20) as usize);
    if data[24] != 8 || data[25] != 6 || data[28] != 0 {
        return None;
    }
    let mut z = vec![];
    let mut at = 8;
    while at + 8 <= data.len() {
        let n = be(at) as usize;
        if &data[at + 4..at + 8] == b"IDAT" {
            z.extend_from_slice(&data[at + 8..at + 8 + n]);
        }
        at += 12 + n;
    }
    let mut raw = vec![];
    flate2::read::ZlibDecoder::new(&z[..])
        .read_to_end(&mut raw)
        .ok()?;
    let row = w * 4;
    let mut px = vec![0u8; row * h];
    for y in 0..h {
        let filter = raw[y * (row + 1)];
        for x in 0..row {
            let v = raw[y * (row + 1) + 1 + x];
            let left = if x >= 4 { px[y * row + x - 4] } else { 0 } as i32;
            let up = if y > 0 { px[(y - 1) * row + x] } else { 0 } as i32;
            let ul = if x >= 4 && y > 0 {
                px[(y - 1) * row + x - 4]
            } else {
                0
            } as i32;
            let pred = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => (left + up) / 2,
                4 => {
                    let p = left + up - ul;
                    let (pa, pb, pc) = ((p - left).abs(), (p - up).abs(), (p - ul).abs());
                    if pa <= pb && pa <= pc {
                        left
                    } else if pb <= pc {
                        up
                    } else {
                        ul
                    }
                }
                _ => return None,
            };
            px[y * row + x] = (v as i32 + pred) as u8;
        }
    }
    Some((w, h, px))
}

/// The text that the game's screen shows: the card, the logo, the title and the text, each
/// centred on the screen's middle (the game centres the whole, as wide as nothing).
pub fn line(french: bool) -> String {
    let half = TRANSFER_W / 2.0;
    let mut s = format!(
        "{}{CARD_L}{}{CARD_R}{}",
        pad(-half),
        pad(-1.0),
        pad(-(half + 1.0))
    );
    s += &format!(
        "{}{LOGO_TALL}{}",
        pad(-LOGO_SIZE / 2.0),
        pad(-(LOGO_SIZE / 2.0 + 1.0))
    );
    for pieces in texts(french) {
        let w: f32 = pieces.iter().map(|p| p.w).sum();
        s += &pad(-w / 2.0);
        for p in &pieces {
            s.push(p.c);
            s += &pad(-1.0);
        }
        s += &pad(-w / 2.0);
    }
    s
}

/// The pictures and the game's font with them (`assets/minecraft/font/default.json`: the
/// game adds the providers of every pack, so the game's own characters stay).
pub fn files() -> Vec<(String, Vec<u8>)> {
    let mut providers = vec![space_provider()];
    let mut out = vec![];
    let card = glyph(TRANSFER_L).expect("the card");
    for (c, file) in [(CARD_L, "transfer_l"), (CARD_R, "transfer_r")] {
        providers.push(json!({
            "type": "bitmap",
            "file": format!("devhub:font/{file}.png"),
            "height": card.h as i32,
            "ascent": (LINE - super::TRANSFER_TOP) as i32,
            "chars": [c.to_string()],
        }));
    }
    debug_assert_eq!(glyph(TRANSFER_R).map(|g| g.h), Some(card.h));
    let mut pictures = vec![logo_tall()];
    for french in [true, false] {
        pictures.extend(texts(french).into_iter().flatten());
    }
    for p in pictures {
        providers.push(json!({
            "type": "bitmap",
            "file": format!("devhub:font/{}.png", p.file),
            "height": p.h as i32,
            "ascent": p.h as i32,
            "chars": [p.c.to_string()],
        }));
        out.push((format!("assets/devhub/textures/font/{}.png", p.file), p.png));
    }
    out.push((
        "assets/minecraft/font/default.json".into(),
        json!({ "providers": providers }).to_string().into_bytes(),
    ));
    out
}

/// The providers of the game's font, for the tests.
#[cfg(test)]
pub fn font() -> Value {
    let f = files();
    let (_, json) = f.iter().find(|(n, _)| n.ends_with("default.json")).unwrap();
    serde_json::from_slice(json).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The game centres the text by its width: nothing, so each piece is centred itself;
    /// every picture fits a glyph page and rises no more than its height (the game refuses
    /// the font otherwise), down to the line.
    #[test]
    fn the_loading_screen_draws_the_transfer_card() {
        let font = font();
        let providers = font["providers"].as_array().unwrap();
        for p in providers.iter().filter(|p| p["type"] == "bitmap") {
            assert!(p["ascent"].as_i64() <= p["height"].as_i64(), "{p}");
        }
        for french in [true, false] {
            let line = line(french);
            let mut widths: Vec<(char, f32)> =
                vec![(CARD_L, TRANSFER_W / 2.0), (CARD_R, TRANSFER_W / 2.0)];
            widths.push((LOGO_TALL, logo_tall().w));
            widths.extend(texts(french).into_iter().flatten().map(|p| (p.c, p.w)));
            let width: f32 = line
                .chars()
                .map(|c| match super::super::space(c) {
                    Some(w) => w,
                    None => widths.iter().find(|w| w.0 == c).expect("a picture").1 + 1.0,
                })
                .sum();
            assert!(width.abs() < 0.01, "{width} {line:?}");
            for c in line.chars().filter(|c| super::super::space(*c).is_none()) {
                assert!(
                    providers
                        .iter()
                        .any(|p| p["chars"][0].as_str() == Some(&c.to_string())),
                    "{c:?} has a picture"
                );
            }
            let pieces: Vec<Picture> = texts(french).into_iter().flatten().collect();
            assert!(pieces.len() >= 4);
            for p in pieces {
                assert!(p.w * OVERSAMPLE <= MAX_TEX && p.h * OVERSAMPLE <= MAX_TEX);
            }
        }
        let logo = logo_tall();
        assert_eq!(logo.h, LINE - LOGO_TOP);
        let lang: Value = serde_json::from_slice(&super::super::lang_file(true)).unwrap();
        assert_eq!(lang[KEY].as_str(), Some(line(true).as_str()));
    }

    #[test]
    fn the_logo_is_read_from_its_png() {
        let (w, h, px) =
            decode_png(include_bytes!("../../../../../assets/minecraft/logo.png")).unwrap();
        assert_eq!((w, h), (128, 128));
        assert!(px.chunks(4).any(|p| p[3] == 255));
    }
}
