use anyhow::{Context, Result, bail};
use image::buffer::ConvertBuffer;
use image::{GrayImage, ImageBuffer, Luma, Pixel, Rgb, RgbImage, imageops};
use qrcode::bits::Bits;
use qrcode::{Color, EcLevel, QrCode, Version};
use std::fmt::Write;
use std::fs;
use std::path::Path;

use crate::board::Seat;
use crate::source::Picture;

pub const QUIET: usize = 2;
const DARK_SCREEN: u8 = 20;

type Tile<P> = ImageBuffer<P, Vec<u8>>;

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

pub const LAYERS: usize = 3;
const WHITE: u8 = 231;

fn cube(layers: &[QrMatrix], x: usize, y: usize, quiet: usize) -> u8 {
    let light = |layer: &QrMatrix| 5 * u8::from(y >= layer.padded_size(quiet) || !layer.padded(x, y, quiet));
    match layers {
        [red, green, blue] => 16 + 36 * light(red) + 6 * light(green) + light(blue),
        _ => WHITE,
    }
}

pub fn ansi_lines_in_colour(layers: &[QrMatrix], quiet: usize) -> Vec<String> {
    let dim = layers.first().map_or(0, |layer| layer.padded_size(quiet));
    let mut lines = Vec::with_capacity(dim.div_ceil(2));
    for row in (0..dim).step_by(2) {
        let mut line = String::with_capacity(dim * 12);
        let (mut front, mut back) = (None, None);
        for x in 0..dim {
            let (upper, lower) = (cube(layers, x, row, quiet), cube(layers, x, row + 1, quiet));
            if upper != lower && front != Some(upper) {
                let _ = write!(line, "\x1b[38;5;{upper}m");
                front = Some(upper);
            }
            if back != Some(lower) {
                let _ = write!(line, "\x1b[48;5;{lower}m");
                back = Some(lower);
            }
            line.push(if upper == lower { ' ' } else { '\u{2580}' });
        }
        line.push_str(SGR_OFF);
        lines.push(line);
    }
    lines
}

pub fn to_image_in_colour(layers: &[QrMatrix], px: u32, quiet: usize) -> RgbImage {
    let dim = layers.first().map_or(0, |layer| layer.padded_size(quiet)) as u32;
    let px = px.max(1);
    RgbImage::from_fn(dim * px, dim * px, |x, y| {
        let level = |index: usize| match layers.get(index) {
            Some(layer) if layer.padded((x / px) as usize, (y / px) as usize, quiet) => 0,
            _ => 255,
        };
        Rgb([level(0), level(1), level(2)])
    })
}

fn arrange<P>(tiles: &[Tile<P>], across: usize, seat: Seat, system: &Tile<P>, px: u32, dark: P) -> Tile<P>
where
    P: Pixel<Subpixel = u8>,
{
    let border = 4 * px;
    let (width, height) = tiles.first().map_or((0, 0), |tile| tile.dimensions());
    let (first, data_x, step_x, step_y) = match seat {
        Seat::OwnColumn => (0, border + system.width() + border, width + border, height + border),
        Seat::FirstCell => (1, border, width.max(system.width()) + border, height.max(system.height()) + border),
    };
    let cells = tiles.len() as u32 + first;
    let across = (across as u32).clamp(1, cells.max(1));
    let down = cells.div_ceil(across);
    let height = (down * step_y).max(system.height() + border) + border;
    let mut screen = ImageBuffer::from_pixel(data_x + across * step_x, height, dark);
    imageops::replace(&mut screen, system, border.into(), border.into());
    for (cell, tile) in (first..).zip(tiles) {
        imageops::replace(&mut screen, tile, (data_x + cell % across * step_x).into(), (border + cell / across * step_y).into());
    }
    screen
}

fn in_gray(data: &[QrMatrix], across: usize, seat: Seat, system: &QrMatrix, px: u32) -> GrayImage {
    let tiles: Vec<GrayImage> = data.iter().map(|qr| to_image(qr, px, QUIET)).collect();
    arrange(&tiles, across, seat, &to_image(system, px, QUIET), px, Luma([DARK_SCREEN]))
}

fn in_colour(data: &[QrMatrix], across: usize, seat: Seat, system: &QrMatrix, px: u32) -> RgbImage {
    let tiles: Vec<RgbImage> = data.chunks(LAYERS).map(|layers| to_image_in_colour(layers, px, QUIET)).collect();
    arrange(&tiles, across, seat, &to_image(system, px, QUIET).convert(), px, Rgb([DARK_SCREEN; 3]))
}

pub fn on_one_screen(data: &[QrMatrix], across: usize, system: &QrMatrix, px: u32) -> GrayImage {
    in_gray(data, across, Seat::OwnColumn, system, px)
}

pub fn on_one_screen_in_colour(data: &[QrMatrix], across: usize, system: &QrMatrix, px: u32) -> RgbImage {
    in_colour(data, across, Seat::OwnColumn, system, px)
}

pub fn one_screen(data: &[QrMatrix], layers: usize, across: usize, seat: Seat, system: &QrMatrix, px: u32) -> Picture {
    match layers {
        1 => Picture::Gray(in_gray(data, across, seat, system, px)),
        _ => Picture::Colour(in_colour(data, across, seat, system, px)),
    }
}

pub fn write_picture(picture: &Picture, file: &Path) -> Result<()> {
    let (kind, (width, height), pixels) = match picture {
        Picture::Gray(image) => ("P5", image.dimensions(), image.as_raw()),
        Picture::Colour(image) => ("P6", image.dimensions(), image.as_raw()),
    };
    let mut bytes = format!("{kind}\n{width} {height}\n255\n").into_bytes();
    bytes.extend_from_slice(pixels);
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
    fn three_codes_share_one_place_as_red_green_and_blue() {
        let layers = ["red", "green", "blue"].map(|text| encode_qr(text.as_bytes(), 2, EcLevel::L).unwrap());
        let image = to_image_in_colour(&layers, 3, QUIET);
        assert_eq!(image.dimensions(), to_image(&layers[0], 3, QUIET).dimensions());
        assert_eq!(image.get_pixel(0, 0).0, [255; 3], "the quiet zone is white");
        assert_eq!(image.get_pixel(3 * QUIET as u32, 3 * QUIET as u32).0, [0; 3], "the corner marks are black");
        for (index, layer) in layers.iter().enumerate() {
            let plane = GrayImage::from_fn(image.width(), image.height(), |x, y| Luma([image.get_pixel(x, y).0[index]]));
            assert_eq!(plane, to_image(layer, 3, QUIET));
        }
        let lines = ansi_lines_in_colour(&layers, QUIET);
        assert_eq!(lines.len(), ansi_lines(&layers[0], QUIET).len());
        let width = |line: &String| line.chars().filter(|sign| [' ', '\u{2580}'].contains(sign)).count();
        assert!(lines.iter().all(|line| width(line) == layers[0].padded_size(QUIET) && line.ends_with(SGR_OFF)));
        assert!(lines[0].starts_with("\x1b[48;5;231m ") && lines.concat().contains("\x1b[38;5;196m"), "white first, and red is used");
        assert!(ansi_lines_in_colour(&[], QUIET).is_empty());
    }

    #[test]
    fn the_picture_of_a_screen_has_the_small_code_in_its_column_or_in_the_first_cell() {
        let system = encode_qr(b"system", 5, EcLevel::M).unwrap();
        let texts: Vec<String> = (0..9).map(|index| format!("data code {index}")).collect();
        let data: Vec<QrMatrix> = texts.iter().map(|text| encode_qr(text.as_bytes(), 8, EcLevel::L).unwrap()).collect();
        let (px, border) = (4, 16);
        let (small, large) = (to_image(&system, px, QUIET), to_image(&data[0], px, QUIET));
        let step = large.width() + border;

        let Picture::Gray(screen) = one_screen(&data[..3], 1, 2, Seat::FirstCell, &system, px) else { panic!("one layer is gray") };
        assert_eq!(screen.dimensions(), (border + 2 * step, border + 2 * step));
        let part = |x: u32, y: u32, like: &GrayImage| imageops::crop_imm(&screen, x, y, like.width(), like.height()).to_image();
        assert_eq!(part(border, border, &small), small, "the small code is at the top left");
        for (code, (x, y)) in data.iter().zip([(1, 0), (0, 1), (1, 1)]) {
            assert_eq!(part(border + x * step, border + y * step, &large), to_image(code, px, QUIET), "cell {x} {y}");
        }
        assert_eq!(screen.get_pixel(border + small.width(), border).0, [DARK_SCREEN], "the rest of the first cell is dark");
        let read = |picture: &Picture| {
            let mut codes = crate::decode::read_picture(picture).codes;
            codes.sort();
            codes
        };
        let expected = |count: usize| {
            let mut codes: Vec<Vec<u8>> = texts[..count].iter().map(|text| text.as_bytes().to_vec()).chain([b"system".to_vec()]).collect();
            codes.sort();
            codes
        };
        assert_eq!(read(&Picture::Gray(screen)), expected(3));

        let in_colour = one_screen(&data, LAYERS, 2, Seat::FirstCell, &system, px);
        assert!(matches!(in_colour, Picture::Colour(_)));
        assert_eq!(in_colour.size(), (border + 2 * step, border + 2 * step), "three places of three layers, and the small code");
        assert_eq!(read(&in_colour), expected(9));

        let own_column = one_screen(&data[..3], 1, 2, Seat::OwnColumn, &system, px);
        assert_eq!(own_column, Picture::Gray(on_one_screen(&data[..3], 2, &system, px)));
        assert_eq!(own_column.size(), (border + small.width() + border + 2 * step, border + 2 * step));
        assert_eq!(read(&own_column), expected(3));
        let in_colour = one_screen(&data, LAYERS, 2, Seat::OwnColumn, &system, px);
        assert_eq!(in_colour, Picture::Colour(on_one_screen_in_colour(&data, 2, &system, px)));
    }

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
