use anyhow::{Context, Result, bail};
use image::{GrayImage, Luma, imageops};
use qrcode::bits::Bits;
use qrcode::{Color, EcLevel, QrCode, Version};
use std::fs;
use std::path::Path;

pub const QUIET: usize = 2;
const DARK_SCREEN: u8 = 20;

const SGR_ON: &str = "\x1b[38;5;16;48;5;231m";
const SGR_OFF: &str = "\x1b[0m";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    pub size: usize,
    pub dark: Vec<bool>,
}

impl QrMatrix {
    fn padded(&self, x: usize, y: usize, quiet: usize) -> bool {
        if x < quiet || y < quiet {
            return false;
        }
        let (x, y) = (x - quiet, y - quiet);
        x < self.size && y < self.size && self.dark[y * self.size + x]
    }

    pub fn padded_size(&self, quiet: usize) -> usize {
        self.size + 2 * quiet
    }
}

pub fn modules(version: u8) -> usize {
    17 + 4 * version as usize
}

pub fn capacity(version: u8, ec: EcLevel) -> Result<usize> {
    if !(1..=40).contains(&version) {
        bail!("QR version must be 1..40, got {version}");
    }
    let max_bits = Bits::new(Version::Normal(version as i16)).max_len(ec).context("unsupported QR version")?;
    let length_bits = if version <= 9 { 8 } else { 16 };
    Ok(max_bits.saturating_sub(4 + length_bits) / 8)
}

pub fn encode_qr(data: &[u8], version: u8, ec: EcLevel) -> Result<QrMatrix> {
    let mut bits = Bits::new(Version::Normal(version as i16));
    bits.push_byte_data(data).context("frame does not fit this QR version")?;
    bits.push_terminator(ec).context("frame does not fit this QR version")?;
    let code = QrCode::with_bits(bits, ec).context("QR encoding failed")?;
    let size = code.width();
    let dark = code.into_colors().into_iter().map(|c| c == Color::Dark).collect();
    Ok(QrMatrix { size, dark })
}

pub fn terminal_rows(version: u8, quiet: usize) -> usize {
    (modules(version) + 2 * quiet).div_ceil(2)
}

pub fn terminal_cols(version: u8, quiet: usize) -> usize {
    modules(version) + 2 * quiet
}

pub fn pick_version(cols: usize, rows: usize, reserved_rows: usize, quiet: usize, max: u8) -> Option<u8> {
    let usable_rows = rows.checked_sub(reserved_rows)?;
    (1..=max.min(40))
        .rev()
        .find(|&v| terminal_cols(v, quiet) <= cols && terminal_rows(v, quiet) <= usable_rows)
}

pub fn ansi_lines(qr: &QrMatrix, quiet: usize) -> Vec<String> {
    let dim = qr.padded_size(quiet);
    let mut lines = Vec::with_capacity(dim.div_ceil(2));
    for row in (0..dim).step_by(2) {
        let mut line = String::with_capacity(dim * 3 + SGR_ON.len() + SGR_OFF.len());
        line.push_str(SGR_ON);
        for x in 0..dim {
            let upper = qr.padded(x, row, quiet);
            let lower = row + 1 < dim && qr.padded(x, row + 1, quiet);
            line.push(match (upper, lower) {
                (false, false) => ' ',
                (true, false) => '\u{2580}',
                (false, true) => '\u{2584}',
                (true, true) => '\u{2588}',
            });
        }
        line.push_str(SGR_OFF);
        lines.push(line);
    }
    lines
}

pub fn parse_ansi_lines(lines: &[String]) -> Result<Vec<Vec<bool>>> {
    let mut grid = Vec::with_capacity(lines.len() * 2);
    for line in lines {
        let mut upper = Vec::new();
        let mut lower = Vec::new();
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' => {
                    for e in chars.by_ref() {
                        if e.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                ' ' => {
                    upper.push(false);
                    lower.push(false);
                }
                '\u{2580}' => {
                    upper.push(true);
                    lower.push(false);
                }
                '\u{2584}' => {
                    upper.push(false);
                    lower.push(true);
                }
                '\u{2588}' => {
                    upper.push(true);
                    lower.push(true);
                }
                other => bail!("unexpected character {other:?} in rendered frame"),
            }
        }
        grid.push(upper);
        grid.push(lower);
    }
    Ok(grid)
}

pub fn to_image(qr: &QrMatrix, px: u32, quiet: usize) -> GrayImage {
    let dim = qr.padded_size(quiet) as u32;
    let px = px.max(1);
    GrayImage::from_fn(dim * px, dim * px, |x, y| {
        let dark = qr.padded((x / px) as usize, (y / px) as usize, quiet);
        Luma([if dark { 0 } else { 255 }])
    })
}

pub fn side_by_side(left: Option<&QrMatrix>, right: &QrMatrix, px: u32) -> GrayImage {
    let parts: Vec<GrayImage> = left.into_iter().chain([right]).map(|qr| to_image(qr, px, QUIET)).collect();
    let border = 4 * px;
    let width = parts.iter().map(|part| part.width() + border).sum::<u32>() + border;
    let height = parts.iter().map(GrayImage::height).max().unwrap_or(0) + 2 * border;
    let mut screen = GrayImage::from_pixel(width, height, Luma([DARK_SCREEN]));
    let mut x = border;
    for part in &parts {
        imageops::replace(&mut screen, part, x.into(), border.into());
        x += part.width() + border;
    }
    screen
}

pub fn write_picture(picture: &GrayImage, file: &Path) -> Result<()> {
    let mut bytes = format!("P5\n{} {}\n255\n", picture.width(), picture.height()).into_bytes();
    bytes.extend_from_slice(picture.as_raw());
    let next = file.with_extension("next");
    fs::write(&next, bytes).and_then(|()| fs::rename(&next, file)).with_context(|| format!("cannot write {}", file.display()))
}

pub fn parse_ec(s: &str) -> Result<EcLevel, String> {
    match s.to_ascii_uppercase().as_str() {
        "L" => Ok(EcLevel::L),
        "M" => Ok(EcLevel::M),
        "Q" => Ok(EcLevel::Q),
        "H" => Ok(EcLevel::H),
        _ => Err(format!("error-correction level must be L, M, Q or H, got {s:?}")),
    }
}

pub fn ec_name(ec: EcLevel) -> &'static str {
    match ec {
        EcLevel::L => "L",
        EcLevel::M => "M",
        EcLevel::Q => "Q",
        EcLevel::H => "H",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_capacity_matches_the_standard() {
        assert_eq!(capacity(1, EcLevel::L).unwrap(), 17);
        assert_eq!(capacity(10, EcLevel::L).unwrap(), 271);
        assert_eq!(capacity(20, EcLevel::L).unwrap(), 858);
        assert_eq!(capacity(40, EcLevel::L).unwrap(), 2953);
        assert_eq!(capacity(40, EcLevel::H).unwrap(), 1273);
        assert!(capacity(0, EcLevel::L).is_err());
        assert!(capacity(41, EcLevel::L).is_err());
    }

    #[test]
    fn full_capacity_frame_encodes_and_one_more_byte_does_not() {
        for version in [4u8, 10, 20, 40] {
            let cap = capacity(version, EcLevel::L).unwrap();
            let data = vec![0xA5u8; cap];
            let qr = encode_qr(&data, version, EcLevel::L).unwrap();
            assert_eq!(qr.size, modules(version));
            assert_eq!(qr.dark.len(), qr.size * qr.size);
            assert!(encode_qr(&vec![0xA5u8; cap + 1], version, EcLevel::L).is_err());
        }
    }

    #[test]
    fn ansi_output_parses_back_to_the_matrix() {
        for version in [1u8, 7, 20] {
            let cap = capacity(version, EcLevel::L).unwrap();
            let data: Vec<u8> = (0..cap).map(|i| (i * 37 % 256) as u8).collect();
            let qr = encode_qr(&data, version, EcLevel::L).unwrap();
            let lines = ansi_lines(&qr, QUIET);
            assert_eq!(lines.len(), terminal_rows(version, QUIET));

            let grid = parse_ansi_lines(&lines).unwrap();
            let dim = qr.padded_size(QUIET);
            assert!(grid.len() >= dim);
            for (y, row) in grid.iter().enumerate() {
                assert_eq!(row.len(), terminal_cols(version, QUIET));
                for (x, &cell) in row.iter().enumerate() {
                    let expected = y < dim && qr.padded(x, y, QUIET);
                    assert_eq!(cell, expected, "version {version} module ({x},{y})");
                }
            }
        }
    }

    #[test]
    fn lines_set_and_reset_colours() {
        let qr = encode_qr(b"hello", 2, EcLevel::L).unwrap();
        for line in ansi_lines(&qr, QUIET) {
            assert!(line.starts_with(SGR_ON));
            assert!(line.ends_with(SGR_OFF));
        }
    }

    #[test]
    fn quiet_zone_is_light() {
        let qr = encode_qr(b"hello", 2, EcLevel::L).unwrap();
        let dim = qr.padded_size(QUIET);
        for i in 0..dim {
            for q in 0..QUIET {
                assert!(!qr.padded(i, q, QUIET));
                assert!(!qr.padded(q, i, QUIET));
                assert!(!qr.padded(i, dim - 1 - q, QUIET));
                assert!(!qr.padded(dim - 1 - q, i, QUIET));
            }
        }
        assert!(qr.padded(QUIET, QUIET, QUIET));
    }

    #[test]
    fn version_fits_terminal() {
        assert_eq!(pick_version(101, 52, 1, QUIET, 40), Some(20));
        assert_eq!(pick_version(100, 52, 1, QUIET, 40), Some(19));
        assert_eq!(pick_version(101, 51, 1, QUIET, 40), Some(19));
        assert_eq!(pick_version(181, 92, 1, QUIET, 40), Some(40));
        assert_eq!(pick_version(500, 500, 1, QUIET, 40), Some(40));
        assert_eq!(pick_version(500, 500, 1, QUIET, 12), Some(12));
        assert_eq!(pick_version(80, 24, 1, QUIET, 40), Some(6));
        assert_eq!(pick_version(10, 5, 1, QUIET, 40), None);
        assert_eq!(pick_version(80, 0, 1, QUIET, 40), None);
    }

    #[test]
    fn image_has_expected_size_and_colours() {
        let qr = encode_qr(b"hello", 2, EcLevel::L).unwrap();
        let img = to_image(&qr, 4, QUIET);
        let dim = (qr.padded_size(QUIET) * 4) as u32;
        assert_eq!((img.width(), img.height()), (dim, dim));
        assert_eq!(img.get_pixel(0, 0).0[0], 255);
        let finder = (QUIET * 4) as u32;
        assert_eq!(img.get_pixel(finder, finder).0[0], 0);
    }
}
