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

impl Qr {
    /// The code as an RGBA PNG, `scale` pixels per module, black on white (a glyph of the
    /// Java font pack, `reply::java`).
    pub fn png_rgba(&self, scale: usize) -> Vec<u8> {
        let size = self.width * scale;
        let mut raw = Vec::with_capacity(size * (size * 4 + 1));
        for y in 0..size {
            raw.push(0); // filter: none
            for x in 0..size {
                let v = if self.dark(x / scale, y / scale) {
                    0
                } else {
                    255
                };
                raw.extend([v, v, v, 255]);
            }
        }
        png_of(size as u32, size as u32, 6, &raw)
    }
}

/// A greyscale 8-bit PNG of already filtered rows, stored without compression (a few KB).
fn png(w: u32, h: u32, raw: &[u8]) -> Vec<u8> {
    png_of(w, h, 0, raw)
}

/// A PNG of already filtered rows (`color`: 0 greyscale, 6 RGBA, 8 bits), stored.
fn png_of(w: u32, h: u32, color: u8, raw: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, color, 0, 0, 0]); // depth 8, colour type, deflate, no filter method, no interlace
    chunk(&mut out, b"IHDR", &ihdr);
    // zlib: header, stored deflate blocks (at most 65535 bytes each), Adler-32.
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65535).collect();
    for (i, b) in blocks.iter().enumerate() {
        z.push((i + 1 == blocks.len()) as u8);
        let n = b.len() as u16;
        z.extend(n.to_le_bytes());
        z.extend((!n).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in raw {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend(((b << 16) | a).to_be_bytes());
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
