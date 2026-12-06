//! QR codes of the access link, drawn where the refused app shows text: blocks of a terminal,
//! coloured squares of Minecraft's disconnect screen, and a 64×64 PNG for its server list.

use qrcode::{Color, EcLevel, QrCode};

/// Modules of a QR code with its light margin (`quiet` modules on each side).
pub struct Qr {
    pub width: usize,
    dark: Vec<bool>,
}

impl Qr {
    pub fn new(text: &str, quiet: usize) -> Option<Qr> {
        // Medium correction, unless the lowest one makes a smaller code (fewer lines in
        // Minecraft, where each row of modules is a line of text).
        let m = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).ok();
        let l = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::L).ok();
        let code = match (m, l) {
            (Some(m), Some(l)) if l.width() < m.width() => l,
            (Some(m), _) => m,
            (None, l) => l?,
        };
        let w = code.width();
        let colors = code.to_colors();
        let width = w + 2 * quiet;
        let mut dark = vec![false; width * width];
        for y in 0..w {
            for x in 0..w {
                dark[(y + quiet) * width + x + quiet] = colors[y * w + x] == Color::Dark;
            }
        }
        Some(Qr { width, dark })
    }
    pub fn dark(&self, x: usize, y: usize) -> bool {
        x < self.width && y < self.width && self.dark[y * self.width + x]
    }

    /// Two rows per line with half blocks, light modules drawn (a terminal's background is
    /// usually dark; phones read the inverted code too).
    pub fn terminal(&self) -> String {
        let mut out = String::new();
        for y in (0..self.width).step_by(2) {
            for x in 0..self.width {
                let (top, bottom) = (!self.dark(x, y), y + 1 < self.width && !self.dark(x, y + 1));
                out.push(match (top, bottom) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                });
            }
            out.push_str("\r\n");
        }
        out
    }

    /// Two rows per character with the glyphs of the Bedrock gate's font pack
    /// (`bedrock-gate/main.go`, `fontPack`): U+E900 + 2 × top dark + bottom dark, each half
    /// black or white, so the code doesn't depend on the screen's colours.
    pub fn glyphs(&self) -> String {
        let mut out = String::new();
        for y in (0..self.width).step_by(2) {
            if y > 0 {
                out.push('\n');
            }
            for x in 0..self.width {
                let top = self.dark(x, y) as u32;
                let bottom = (y + 1 < self.width && self.dark(x, y + 1)) as u32;
                out.push(char::from_u32(0xE900 + 2 * top + bottom).unwrap());
            }
        }
        out
    }

    /// RGBA PNG, `module` pixels per module, light margin included (the Bedrock gate's
    /// card, `/a/<code>/b/qr.png`: drawn without smoothing by the game). RGBA, not greyscale:
    /// the game shows a greyscale image from a link as a blank white square (seen in game).
    pub fn png_modules(&self, module: usize) -> Vec<u8> {
        let size = self.width * module;
        let mut px = Vec::with_capacity(size * size * 4);
        for y in 0..size {
            for x in 0..size {
                let v = if self.dark(x / module, y / module) {
                    0
                } else {
                    255
                };
                px.extend_from_slice(&[v, v, v, 255]);
            }
        }
        rgba_png(size as u32, size as u32, &px)
    }

    /// 64×64 greyscale PNG (Minecraft's server icon), modules as large as fit, centred.
    pub fn png64(&self) -> Vec<u8> {
        const SIZE: usize = 64;
        let scale = (SIZE / self.width).max(1);
        let off = SIZE.saturating_sub(self.width * scale) / 2;
        let mut raw = Vec::with_capacity(SIZE * (SIZE + 1));
        for y in 0..SIZE {
            raw.push(0); // filter: none
            for x in 0..SIZE {
                let (mx, my) = ((x.wrapping_sub(off)) / scale, (y.wrapping_sub(off)) / scale);
                let inside = x >= off && y >= off;
                raw.push(if inside && self.dark(mx, my) { 0 } else { 255 });
            }
        }
        png(SIZE as u32, SIZE as u32, &raw)
    }
}

/// An RGBA PNG of `w` × `h` pixels (4 bytes each, row after row).
pub(crate) fn rgba_png(w: u32, h: u32, px: &[u8]) -> Vec<u8> {
    let row = w as usize * 4;
    let mut raw = Vec::with_capacity((row + 1) * h as usize);
    for r in px.chunks(row) {
        raw.push(0); // filter: none
        raw.extend_from_slice(r);
    }
    png_of(w, h, 6, &raw)
}

/// A PNG of one colour `rgb` with opacity `alpha` (a byte a pixel, row after row): a
/// palette of that colour at the 256 opacities, a quarter of the RGBA's size.
pub(crate) fn tinted_png(w: u32, h: u32, rgb: [u8; 3], alpha: &[u8]) -> Vec<u8> {
    let row = w as usize;
    let mut raw = Vec::with_capacity((row + 1) * h as usize);
    for r in alpha.chunks(row) {
        raw.push(0); // filter: none
        raw.extend_from_slice(r);
    }
    let palette: Vec<u8> = (0..256).flat_map(|_| rgb).collect();
    let opacity: Vec<u8> = (0..=255).collect();
    png_with(w, h, 3, &raw, &[(b"PLTE", &palette), (b"tRNS", &opacity)])
}

/// A greyscale 8-bit PNG of already filtered rows.
fn png(w: u32, h: u32, raw: &[u8]) -> Vec<u8> {
    png_of(w, h, 0, raw)
}

/// A PNG of already filtered rows (`color`: 0 greyscale, 6 RGBA, 8 bits), deflated.
fn png_of(w: u32, h: u32, color: u8, raw: &[u8]) -> Vec<u8> {
    png_with(w, h, color, raw, &[])
}

/// The same, with chunks before the pixels (`extra`: a palette and its opacities).
fn png_with(w: u32, h: u32, color: u8, raw: &[u8], extra: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, color, 0, 0, 0]); // depth 8, colour type, deflate, no filter method, no interlace
    chunk(&mut out, b"IHDR", &ihdr);
    for (kind, data) in extra {
        chunk(&mut out, kind, data);
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut z, raw).expect("in memory");
    let z = z.finish().expect("in memory");
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend(crc32(&out[start..]).to_be_bytes());
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_link_fits_a_small_code() {
        let q = Qr::new("HTTPS://DEV.EXAMPLE.COM/A/K7F3QZ2M", 2).unwrap();
        // Version 2 or 3 (25 or 29 modules) plus the margin: big enough modules in 64 px.
        assert!(q.width <= 33, "{}", q.width);
        assert!(
            !q.dark(0, 0) && q.dark(2, 2),
            "light margin, then the finder pattern"
        );
    }

    #[test]
    fn the_png_is_well_formed() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        let p = Qr::new("HTTPS://DEV.EXAMPLE.COM/A/K7F3QZ2M", 2)
            .unwrap()
            .png64();
        assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&p[12..16], b"IHDR");
        assert_eq!(&p[p.len() - 8..p.len() - 4], b"IEND");
    }

    #[test]
    fn the_glyph_code_packs_two_rows_per_character() {
        let q = Qr::new("DEV.EXAMPLE.COM/A/K7F3QZ", 2).unwrap();
        let g = q.glyphs();
        assert_eq!(g.lines().count(), q.width.div_ceil(2));
        assert!(g.lines().all(|l| l.chars().count() == q.width));
        assert!(g
            .chars()
            .all(|c| c == '\n' || ('\u{E900}'..='\u{E903}').contains(&c)));
        // The quiet zone is light: the first line starts with light/light.
        assert!(g.starts_with('\u{E900}'));
        // Top-left finder pattern: its first two rows (2 and 3, dark at x = 2) make line 1.
        let first: Vec<char> = g.lines().nth(1).unwrap().chars().collect();
        assert_eq!(first[2], '\u{E903}');
    }

    #[test]
    fn the_terminal_code_packs_two_rows_per_line() {
        let q = Qr::new("HTTPS://DEV.EXAMPLE.COM/A/K7F3QZ2M", 2).unwrap();
        let t = q.terminal();
        assert_eq!(t.lines().count(), q.width.div_ceil(2));
        assert!(t.lines().all(|l| l.chars().count() == q.width));
    }
}
