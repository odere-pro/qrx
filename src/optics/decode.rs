use image::{GrayImage, imageops};
use qrcode::EcLevel;
use zxingcpp::{BarcodeFormat, ImageFormat, ImageView, Position};

use crate::protocol::{Frame, FrameError};
use crate::palette::{Palette, Place};
use crate::render::capacity;
use crate::source::Picture;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sight {
    #[default]
    Nothing,
    Unreadable,
    Foreign,
    OtherVersion(u8),
    Frame,
}

impl Sight {
    fn of(code: &[u8]) -> Self {
        match Frame::parse(code) {
            Ok(_) => Sight::Frame,
            Err(FrameError::UnsupportedVersion(version)) => Sight::OtherVersion(version),
            Err(FrameError::BadMagic) => Sight::Foreign,
            Err(FrameError::TooShort | FrameError::BadChecksum) => Sight::Unreadable,
        }
    }

    pub fn describe(self) -> String {
        match self {
            Sight::Nothing => "no QR code in view".to_string(),
            Sight::Unreadable => {
                "a QR code is in view but cannot be read; move closer, focus, or send with a lower --qr-version".to_string()
            }
            Sight::Foreign => "a QR code is in view, but it is not from qrx".to_string(),
            Sight::OtherVersion(version) => {
                format!("the QR code in view uses qrx frame version {version}, which this build does not understand")
            }
            Sight::Frame => "the codes in view were already read".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    pub codes: Vec<Vec<u8>>,
    pub sight: Sight,
    pub found: [u32; 4],
    pub read: [u32; 4],
    pub size: (u32, u32),
    pub millis: u32,
    pub sizes: Vec<(u32, u32)>,
    pub span: (u32, u32),
    pub in_colour: bool,
    pub boxes: Vec<Place>,
}

type Corners = [(i32, i32); 4];

const BOX_EDGE: i32 = 40;

fn corners(position: &Position) -> Corners {
    [position.top_left, position.top_right, position.bottom_right, position.bottom_left].map(|point| (point.x, point.y))
}

fn box_of(corners: &Corners, (width, height): (u32, u32)) -> Option<Place> {
    let along = |axis: fn(&(i32, i32)) -> i32, limit: u32| {
        let (first, last) = (corners.iter().map(axis).min().unwrap_or(0), corners.iter().map(axis).max().unwrap_or(0));
        let edge = (last - first) / BOX_EDGE;
        ((first - edge).clamp(0, limit as i32) as u32, (last + edge).clamp(0, limit as i32) as u32)
    };
    let ((left, right), (top, bottom)) = (along(|point| point.0, width), along(|point| point.1, height));
    (right > left && bottom > top).then_some((left, top, right, bottom))
}

fn side(corners: &Corners) -> u32 {
    let edge = |at: usize| {
        let ((x, y), (next_x, next_y)) = (corners[at], corners[(at + 1) % 4]);
        f64::from(next_x - x).hypot(f64::from(next_y - y))
    };
    ((0..4).map(edge).sum::<f64>() / 4.0).round() as u32
}

const LARGE_SQUARE: f32 = 6.0;

fn square_px(bytes: usize, side: u32) -> f32 {
    let version = (1..=40u8).find(|version| capacity(*version, EcLevel::L).is_ok_and(|fits| fits >= bytes)).unwrap_or(40);
    side as f32 / (17 + 4 * u32::from(version)) as f32
}

fn span(codes: &[Corners]) -> (u32, u32) {
    let extent = |axis: fn(&(i32, i32)) -> i32| {
        let along = codes.iter().flatten().map(axis);
        along.clone().max().zip(along.min()).map_or(0, |(last, first)| (last - first) as u32)
    };
    (extent(|point| point.0), extent(|point| point.1))
}

pub trait QrDecoder {
    fn read(&self, image: &GrayImage) -> Reading;

    fn decode(&self, image: &GrayImage) -> Vec<Vec<u8>> {
        self.read(image).codes
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ZxingDecoder;

impl QrDecoder for ZxingDecoder {
    fn read(&self, image: &GrayImage) -> Reading {
        if image.width() == 0 || image.height() == 0 {
            return Reading::default();
        }
        let Ok(view) = ImageView::from_slice(image.as_raw(), image.width(), image.height(), ImageFormat::Lum) else {
            return Reading::default();
        };
        let read = |downscale: bool| {
            let reader = zxingcpp::read()
                .formats([BarcodeFormat::QRCode])
                .try_invert(false)
                .try_rotate(false)
                .try_downscale(downscale)
                .return_errors(true);
            reader.from(&view).unwrap_or_default()
        };
        let mut found = read(false);
        let clear: Vec<_> = found.iter().filter(|code| code.is_valid()).collect();
        let is_large = |code: &&zxingcpp::Barcode| square_px(code.bytes().len(), side(&corners(&code.position()))) >= LARGE_SQUARE;
        if clear.is_empty() || (clear.len() < found.len() && clear.iter().any(is_large)) {
            found = read(true);
        }
        let valid: Vec<_> = found.iter().filter(|code| code.is_valid()).collect();
        let codes: Vec<Vec<u8>> = valid.iter().map(|code| code.bytes()).collect();
        let places: Vec<Corners> = valid.iter().map(|code| corners(&code.position())).collect();
        let sizes = codes.iter().zip(&places).map(|(code, place)| (code.len() as u32, side(place))).collect();
        let unreadable = if found.len() > codes.len() { Sight::Unreadable } else { Sight::Nothing };
        let sight = codes.iter().map(|code| Sight::of(code)).fold(unreadable, Sight::max);
        let boxes = found.iter().filter_map(|code| box_of(&corners(&code.position()), image.dimensions())).collect();
        let (found, read) = ([found.len() as u32, 0, 0, 0], [codes.len() as u32, 0, 0, 0]);
        Reading { codes, sight, found, read, size: image.dimensions(), millis: 0, sizes, span: span(&places), in_colour: false, boxes }
    }
}

const PROBE_EVERY: u32 = 8;
const COLOUR_HOLDS: u32 = 60;
const LEARN_EVERY: u32 = 30;

#[derive(Debug)]
pub struct Layers {
    since_probe: u32,
    colour_left: u32,
    palette: Option<Palette>,
    since_learnt: u32,
}

impl Default for Layers {
    fn default() -> Layers {
        Layers { since_probe: PROBE_EVERY, colour_left: 0, palette: None, since_learnt: LEARN_EVERY }
    }
}

impl Layers {
    pub fn read(&mut self, picture: &Picture) -> Reading {
        let Picture::Colour(image) = picture else { return read_picture(picture) };
        self.since_probe += 1;
        if self.colour_left == 0 && self.since_probe <= PROBE_EVERY {
            return Reading { size: image.dimensions(), ..ZxingDecoder.read(&imageops::grayscale(image)) };
        }
        let gray = imageops::grayscale(image);
        let plain = Reading { size: image.dimensions(), in_colour: true, ..ZxingDecoder.read(&gray) };
        if self.palette.is_none() || self.since_learnt >= LEARN_EVERY {
            let learnt = Some(&plain.boxes).filter(|boxes| !boxes.is_empty()).and_then(|boxes| Palette::learn(image, boxes));
            (self.palette, self.since_learnt) = (learnt.or(self.palette), 0);
        }
        self.since_learnt += 1;
        let reading = match &self.palette {
            Some(palette) => palette.read(image, plain),
            None => with_channels(image, plain),
        };
        let gives_more = reading.read[1..].iter().any(|read| *read > 0) && reading.codes.len() as u32 > reading.read[0];
        (self.since_probe, self.colour_left) = (0, if gives_more { COLOUR_HOLDS } else { self.colour_left.saturating_sub(1) });
        reading
    }
}

pub fn read_picture(picture: &Picture) -> Reading {
    let image = match picture {
        Picture::Gray(image) => return ZxingDecoder.read(image),
        Picture::Colour(image) => image,
    };
    let gray = ZxingDecoder.read(&imageops::grayscale(image));
    with_channels(image, Reading { size: image.dimensions(), in_colour: true, ..gray })
}

fn with_channels(image: &image::RgbImage, plain: Reading) -> Reading {
    let (width, height) = image.dimensions();
    let channel = |index: usize| {
        let pixels = image.as_raw().iter().skip(index).step_by(3).copied().collect();
        GrayImage::from_raw(width, height, pixels).map_or_else(Reading::default, |plane| ZxingDecoder.read(&plane))
    };
    let readings = std::thread::scope(|scope| {
        let channels = [0, 1, 2].map(|index| scope.spawn(move || channel(index)));
        channels.map(|thread| thread.join().unwrap_or_default())
    });
    let mut all = plain;
    for (layer, reading) in (1..).zip(readings) {
        (all.found[layer], all.read[layer]) = (reading.found[0], reading.read[0]);
        all.sight = all.sight.max(reading.sight);
        for code in reading.codes {
            if !all.codes.contains(&code) {
                all.codes.push(code);
            }
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::Grid;
    use crate::render::{LAYERS, QUIET, capacity, encode_qr, on_one_screen, on_one_screen_in_colour, to_image};
    use image::{Luma, Rgb, RgbImage};
    use qrcode::EcLevel;

    fn decode_one(image: &GrayImage) -> Option<Vec<u8>> {
        let mut found = ZxingDecoder.decode(image);
        (found.len() == 1).then(|| found.remove(0))
    }

    fn colour_camera(screen: &RgbImage, mix: f32, chroma_blur: f32) -> RgbImage {
        let scale = (0.9 * 1920.0 / screen.width() as f64).min(0.9 * 1080.0 / screen.height() as f64);
        let (width, height) = ((screen.width() as f64 * scale) as u32, (screen.height() as f64 * scale) as u32);
        let shown = imageops::resize(screen, width, height, imageops::FilterType::Triangle);
        let mut view = RgbImage::from_pixel(1920, 1080, Rgb([40; 3]));
        imageops::replace(&mut view, &shown, ((1920 - width) / 2).into(), ((1080 - height) / 2).into());
        let plane = |weights: [f32; 3], zero: f32| {
            GrayImage::from_fn(1920, 1080, |x, y| {
                let seen = view.get_pixel(x, y).0.map(f32::from);
                let mixed = [0, 1, 2].map(|at| (1.0 - 2.0 * mix) * seen[at] + mix * (seen[(at + 1) % 3] + seen[(at + 2) % 3]));
                Luma([(zero + mixed.iter().zip(weights).map(|(level, weight)| level * weight).sum::<f32>()).clamp(0.0, 255.0) as u8])
            })
        };
        let coarse = |plane: GrayImage| {
            let half = imageops::blur(&imageops::resize(&plane, 960, 540, imageops::FilterType::Triangle), chroma_blur);
            imageops::resize(&half, 1920, 1080, imageops::FilterType::Triangle)
        };
        let luma = imageops::blur(&plane([0.299, 0.587, 0.114], 0.0), 1.2);
        let blue = coarse(plane([-0.168_736, -0.331_264, 0.5], 128.0));
        let red = coarse(plane([0.5, -0.418_688, -0.081_312], 128.0));
        RgbImage::from_fn(1920, 1080, |x, y| {
            let level = |plane: &GrayImage| f32::from(plane.get_pixel(x, y).0[0]);
            let (luma, blue, red) = (level(&luma), level(&blue) - 128.0, level(&red) - 128.0);
            let noise = ((x * 7919 + y * 104_729) % 13) as f32 - 6.0;
            Rgb([luma + 1.402 * red + noise, luma - 0.344_136 * blue - 0.714_136 * red - noise, luma + 1.772 * blue + noise].map(|level| level.clamp(0.0, 255.0) as u8))
        })
    }

    #[test]
    fn a_full_screen_of_colour_codes_is_read_through_a_colour_camera() {
        let grid = Grid::best(240, 66, 5..=20, 16).unwrap();
        assert_eq!((grid.version, grid.codes()), (19, 2));
        let payload = |seed: usize| (0..capacity(19, EcLevel::L).unwrap()).map(|at| (at * 31 + seed * 97 + at * at % 251) as u8).collect::<Vec<u8>>();
        let data: Vec<Vec<u8>> = (0..grid.codes() * LAYERS).map(payload).collect();
        let codes: Vec<_> = data.iter().map(|data| encode_qr(data, 19, EcLevel::L).unwrap()).collect();
        let system = encode_qr(b"system", 5, EcLevel::M).unwrap();
        let screen = on_one_screen_in_colour(&codes, grid.across, &system, 6);
        let read = |picture: Picture| {
            let found = read_picture(&picture).codes;
            (data.iter().filter(|data| found.contains(data)).count(), found.contains(&b"system".to_vec()), found.len())
        };
        assert_eq!(read(Picture::Colour(screen.clone())), (6, true, 7), "each code is counted one time");
        let clean = read_picture(&Picture::Colour(screen.clone()));
        assert_eq!((clean.read, clean.size), ([3; 4], screen.dimensions()), "gray reads the green codes, and each layer its own");
        let blurred = read_picture(&Picture::Colour(colour_camera(&screen, 0.15, 2.0)));
        assert!(blurred.read[1] + blurred.read[3] < 6 && blurred.found.iter().all(|found| *found >= 1), "{blurred:?}");
        assert_eq!(read(Picture::Colour(colour_camera(&screen, 0.1, 1.0))), (6, true, 7));
        assert_eq!(read(Picture::Gray(imageops::grayscale(&screen))), (2, true, 3), "a reader without colour still gets the green layer");
        let (layers, small, _) = read(Picture::Colour(colour_camera(&screen, 0.15, 2.0)));
        assert!(layers < 6 && small, "a camera that blurs the colours loses layers, {layers} are read, but it keeps the link");
    }

    fn filled(version: u8, seed: usize) -> Vec<u8> {
        (0..capacity(version, EcLevel::L).unwrap()).map(|at| ((at + seed) * 37 % 256) as u8).collect()
    }

    fn near(seen: (u32, u32), expected: (u32, u32), pixels: u32) -> bool {
        seen.0.abs_diff(expected.0) <= pixels && seen.1.abs_diff(expected.1) <= pixels
    }

    #[test]
    fn the_side_of_a_code_is_its_modules_times_the_pixels_of_a_module() {
        let data = filled(10, 0);
        let code = encode_qr(&data, 10, EcLevel::L).unwrap();
        for px in [4u32, 7] {
            let sharp = to_image(&code, px, QUIET);
            assert_eq!(ZxingDecoder.read(&sharp).span, (57 * px, 57 * px), "the corners are the outer corners of the code at {px} px");
            for image in [imageops::blur(&sharp, 1.5), sharp] {
                let sizes = ZxingDecoder.read(&image).sizes;
                let [(bytes, side)] = sizes[..] else { panic!("one code at {px} px for each module, {sizes:?}") };
                let module = f64::from(side) / f64::from(17 + 4 * 10);
                assert_eq!(bytes as usize, data.len());
                assert!((module / f64::from(px) - 1.0).abs() < 0.04, "{module} px for each module, drawn with {px}");
            }
        }
    }

    #[test]
    fn the_sizes_and_the_span_cover_the_codes_that_are_read() {
        let data: Vec<_> = (0..3).map(|seed| encode_qr(&filled(10, seed), 10, EcLevel::L).unwrap()).collect();
        let screen = on_one_screen(&data, 2, &encode_qr(b"system", 5, EcLevel::M).unwrap(), 4);
        let margin = (4 + QUIET as u32) * 4;
        let covered = (screen.width() - 2 * margin, screen.height() - 2 * margin);
        let reading = ZxingDecoder.read(&screen);
        let lengths: Vec<u32> = reading.codes.iter().map(|code| code.len() as u32).collect();
        let mut sizes = reading.sizes.clone();
        assert_eq!((reading.codes.len(), reading.span), (4, covered));
        assert_eq!(reading.sizes.iter().map(|size| size.0).collect::<Vec<u32>>(), lengths, "the sizes keep the order of the codes");
        sizes.sort_unstable();
        assert_eq!(sizes, [(6, 37 * 4), (271, 57 * 4), (271, 57 * 4), (271, 57 * 4)]);
        for percent in [75, 130] {
            let (width, height) = (screen.width() * percent / 100, screen.height() * percent / 100);
            let camera = imageops::blur(&imageops::resize(&screen, width, height, imageops::FilterType::Triangle), 1.2);
            let seen = ZxingDecoder.read(&camera);
            let expected = (covered.0 * percent / 100, covered.1 * percent / 100);
            assert!(seen.sizes.len() == 4 && near(seen.span, expected, 2), "{percent}%: {:?} of {expected:?}, {:?}", seen.span, seen.sizes);
        }
        let mut damaged = screen.clone();
        let (left, top) = (screen.width() - margin - 57 * 4, margin);
        for y in top + 76..top + 152 {
            for x in left + 76..left + 152 {
                damaged.put_pixel(x, y, Luma([if (x / 4 * 7 + y / 4 * 3) % 5 < 2 { 0 } else { 255 }]));
            }
        }
        let partly = ZxingDecoder.read(&damaged);
        assert!(partly.found[0] > partly.read[0], "the damaged code is found and not read, {partly:?}");
        assert_eq!((partly.sizes.len(), partly.span), (3, (covered.0 - 65 * 4, covered.1)), "a code that is not read has no size");
        let empty = ZxingDecoder.read(&GrayImage::from_pixel(300, 200, Luma([20])));
        assert_eq!((empty.sizes, empty.span), (Vec::new(), (0, 0)));
    }

    #[test]
    fn a_colour_picture_takes_the_sizes_and_the_span_from_its_gray_version() {
        let data: Vec<_> = (0..2 * LAYERS).map(|seed| encode_qr(&filled(10, seed)[seed..], 10, EcLevel::L).unwrap()).collect();
        let screen = on_one_screen_in_colour(&data, 2, &encode_qr(b"system", 5, EcLevel::M).unwrap(), 4);
        let margin = (4 + QUIET as u32) * 4;
        let merged = read_picture(&Picture::Colour(screen.clone()));
        let gray = ZxingDecoder.read(&imageops::grayscale(&screen));
        assert_eq!((merged.codes.len(), merged.read), (7, [3; 4]));
        assert_eq!(merged.sizes.len() as u32, merged.read[0]);
        assert_eq!((&merged.sizes, merged.span), (&gray.sizes, gray.span));
        let mut sizes = merged.sizes.clone();
        sizes.sort_unstable();
        assert_eq!(sizes, [(6, 37 * 4), (267, 57 * 4), (270, 57 * 4)], "gray reads the green codes, which hold 270 and 267 bytes");
        assert_eq!(merged.span, (screen.width() - 2 * margin, screen.height() - 2 * margin));
        let plain = read_picture(&Picture::Gray(imageops::grayscale(&screen)));
        assert_eq!((plain.sizes, plain.span), (gray.sizes, gray.span));
    }

    fn noisy(image: &GrayImage, most: i32) -> GrayImage {
        let mut state = 12345u32;
        let mut noisy = image.clone();
        for pixel in noisy.pixels_mut() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let jitter = ((state >> 16) % (2 * most as u32 + 1)) as i32 - most;
            pixel.0[0] = (i32::from(pixel.0[0]) + jitter).clamp(0, 255) as u8;
        }
        noisy
    }

    #[test]
    fn large_squares_with_noise_are_still_read() {
        let data: Vec<u8> = (0..60u32).map(|i| (i * 37) as u8).collect();
        for (version, px) in [(5u8, 16u32), (5, 40), (10, 16)] {
            let image = noisy(&to_image(&encode_qr(&data, version, EcLevel::L).unwrap(), px, QUIET), 60);
            assert_eq!(decode_one(&image), Some(data.clone()), "version {version} with squares of {px} pixels");
        }
    }

    #[test]
    fn the_width_of_a_square_comes_from_the_bytes_and_the_side() {
        assert_eq!(square_px(capacity(11, EcLevel::L).unwrap(), 61 * 4), 4.0);
        assert_eq!(square_px(43, 37 * 16), 16.0 * 37.0 / 29.0, "a code at level M looks one or two versions smaller: the squares look larger");
        assert!(square_px(capacity(11, EcLevel::L).unwrap(), 232) < LARGE_SQUARE && square_px(capacity(5, EcLevel::L).unwrap(), 37 * 6) >= LARGE_SQUARE);
    }

    fn through_a_camera_that_mixes_colours(screen: &image::RgbImage, leak: f32) -> image::RgbImage {
        let light = |level: u8| (f32::from(level) / 255.0).powf(2.2);
        image::RgbImage::from_fn(screen.width(), screen.height(), |x, y| {
            let shown = screen.get_pixel(x, y).0.map(light);
            let all: f32 = shown.iter().sum();
            image::Rgb(shown.map(|own| {
                let seen = 0.05 + 0.9 * ((1.0 - leak) * own + leak / 2.0 * (all - own));
                (seen.powf(1.0 / 2.2) * 255.0).round() as u8
            }))
        })
    }

    #[test]
    fn colour_codes_are_read_through_a_camera_that_mixes_the_colours() {
        let bytes = |length: usize, seed: usize| (0..length).map(|i| (((i + seed) * 157) >> 3) as u8).collect::<Vec<u8>>();
        let small = encode_qr(&bytes(40, 900), 5, EcLevel::M).unwrap();
        let data: Vec<Vec<u8>> = (0..2 * LAYERS).map(|code| bytes(200, code)).collect();
        let codes: Vec<_> = data.iter().map(|bytes| encode_qr(bytes, 10, EcLevel::L).unwrap()).collect();
        let screen = on_one_screen_in_colour(&codes, 2, &small, 4);
        let seen = Picture::Colour(through_a_camera_that_mixes_colours(&screen, 0.5));
        let raw = read_picture(&seen);
        assert!(raw.codes.len() < 1 + data.len(), "the plain channels lose codes: {} of {}", raw.codes.len(), 1 + data.len());
        let mut watch = Layers::default();
        let learnt = watch.read(&seen);
        assert!(data.iter().all(|bytes| learnt.codes.contains(bytes)), "{} of {} codes", learnt.codes.len(), 1 + data.len());
        assert!(learnt.read[1..].iter().all(|read| *read == 3), "each layer gives its 2 codes and the small code: {:?}", learnt.read);
        assert!((0..3).all(|_| watch.read(&seen).codes.len() == 1 + data.len()), "the next pictures use the colours that are known");

        let plain = Picture::Colour(image::DynamicImage::ImageLuma8(on_one_screen(&codes[..2], 2, &small, 4)).to_rgb8());
        let mut watch = Layers::default();
        let reading = watch.read(&plain);
        assert_eq!(reading.read, [3, 3, 3, 3], "black and white: no colours to learn, so the plain channels are read");
        let (width, height) = reading.size;
        assert_eq!(reading.boxes.len(), 3, "one box for each code that the gray picture gives");
        assert!(reading.boxes.iter().all(|place| place.0 < place.2 && place.1 < place.3 && place.2 <= width && place.3 <= height), "{:?}", reading.boxes);
    }

    #[test]
    fn the_colour_channels_are_read_only_while_they_give_more_codes() {
        let bytes = |length: usize, seed: usize| (0..length).map(|i| (((i + seed) * 157) >> 3) as u8).collect::<Vec<u8>>();
        let small = encode_qr(&bytes(40, 900), 5, EcLevel::M).unwrap();
        let layers: Vec<_> = (0..LAYERS).map(|layer| encode_qr(&bytes(200, layer), 10, EcLevel::L).unwrap()).collect();
        let in_colour = Picture::Colour(on_one_screen_in_colour(&layers, 1, &small, 4));
        let plain = Picture::Colour(image::DynamicImage::ImageLuma8(on_one_screen(&layers[..1], 1, &small, 4)).to_rgb8());

        let mut watch = Layers::default();
        let first = watch.read(&plain);
        assert!(first.in_colour && first.codes.len() == 2, "the first picture is read in every channel");
        let next: Vec<bool> = (0..PROBE_EVERY + 1).map(|_| watch.read(&plain).in_colour).collect();
        assert_eq!(next.iter().filter(|in_colour| **in_colour).count(), 1, "black and white: one picture in {PROBE_EVERY} is read in every channel");
        assert!(next[..PROBE_EVERY as usize].iter().all(|in_colour| !in_colour) && next[PROBE_EVERY as usize]);
        let gray_only = watch.read(&plain);
        assert_eq!((gray_only.codes.len(), gray_only.read, gray_only.size), (2, [2, 0, 0, 0], first.size));

        let mut watch = Layers::default();
        let reading = watch.read(&in_colour);
        assert_eq!((reading.codes.len(), reading.in_colour), (4, true), "three layers and the small code");
        assert!((0..20).all(|_| watch.read(&in_colour).codes.len() == 4), "colour is read in each picture while it gives codes");
        let after: Vec<bool> = (0..COLOUR_HOLDS + 2).map(|_| watch.read(&plain).in_colour).collect();
        assert!(after[..COLOUR_HOLDS as usize].iter().all(|in_colour| *in_colour), "the channels are still read for {COLOUR_HOLDS} pictures");
        assert!(!after[COLOUR_HOLDS as usize + 1], "then only the gray picture is read");
    }

    #[test]
    fn every_byte_value_survives() {
        let data: Vec<u8> = (0..=255u8).collect();
        let qr = encode_qr(&data, 12, EcLevel::L).unwrap();
        let image = to_image(&qr, 4, QUIET);
        assert_eq!(decode_one(&image).expect("decodes"), data);
    }

    #[test]
    fn both_codes_are_read_if_the_line_spacing_stretches_them() {
        let bytes = |length: usize, seed: usize| (0..length).map(|i| (((i + seed) * 157) >> 3) as u8).collect::<Vec<u8>>();
        let large = bytes(capacity(10, EcLevel::L).unwrap(), 1);
        let small = bytes(capacity(5, EcLevel::M).unwrap(), 900);
        let codes = [encode_qr(&large, 10, EcLevel::L).unwrap(), encode_qr(&small, 5, EcLevel::M).unwrap()];
        let screen = on_one_screen(&codes[..1], 1, &codes[1], 4);
        for percent in [100, 125, 145, 160] {
            let high = screen.height() * percent / 100;
            let stretched = imageops::resize(&screen, screen.width(), high, imageops::FilterType::Triangle);
            let found = ZxingDecoder.decode(&imageops::blur(&stretched, 1.2));
            assert!(found.contains(&large) && found.contains(&small), "{percent}%: {} codes", found.len());
        }
    }

    #[test]
    fn versions_and_scales() {
        for version in [1u8, 10, 20, 40] {
            let cap = capacity(version, EcLevel::L).unwrap();
            let data: Vec<u8> = (0..cap).map(|i| [0x00, 0xFF, b'7', 0x80, 0x1B][i % 5] ^ (i / 5) as u8).collect();
            let qr = encode_qr(&data, version, EcLevel::L).unwrap();
            for px in [2u32, 3, 4, 8] {
                let image = to_image(&qr, px, QUIET);
                assert_eq!(
                    decode_one(&image).as_deref(),
                    Some(&data[..]),
                    "version {version} at {px} px per module"
                );
            }
        }
    }

    #[test]
    fn all_error_correction_levels() {
        for ec in [EcLevel::L, EcLevel::M, EcLevel::Q, EcLevel::H] {
            let cap = capacity(15, ec).unwrap();
            let data: Vec<u8> = (0..cap).map(|i| (i * 131 % 256) as u8).collect();
            let image = to_image(&encode_qr(&data, 15, ec).unwrap(), 4, QUIET);
            assert_eq!(decode_one(&image).as_deref(), Some(&data[..]), "level {ec:?}");
        }
    }

    #[test]
    fn code_on_a_dark_screen_background() {
        let data: Vec<u8> = (0..500).map(|i| (i * 7 % 256) as u8).collect();
        let code = to_image(&encode_qr(&data, 15, EcLevel::L).unwrap(), 5, QUIET);
        let mut scene = GrayImage::from_pixel(code.width() + 240, code.height() + 160, Luma([24]));
        imageops::overlay(&mut scene, &code, 150, 60);
        assert_eq!(decode_one(&scene).expect("decodes"), data);
    }

    #[test]
    fn tells_what_is_in_view() {
        let sight = |data: &[u8]| ZxingDecoder.read(&to_image(&encode_qr(data, 10, EcLevel::L).unwrap(), 4, QUIET)).sight;
        let frame = Frame { transfer_id: 1, oti: [0; 12], packet: vec![5; 40] }.encode();
        let mut newer = frame.clone();
        newer[0] += 1;
        assert_eq!(sight(&frame), Sight::Frame);
        assert_eq!(sight(&newer), Sight::OtherVersion(2));
        assert_eq!(sight(b"https://example.com/menu"), Sight::Foreign);
        assert_eq!(ZxingDecoder.read(&GrayImage::from_pixel(200, 200, Luma([200]))), Reading { size: (200, 200), ..Reading::default() });
    }

    #[test]
    fn a_code_that_cannot_be_read_is_noticed() {
        let data: Vec<u8> = (0..200).map(|i| (i * 11 % 256) as u8).collect();
        let mut image = to_image(&encode_qr(&data, 10, EcLevel::L).unwrap(), 6, QUIET);
        let (width, height) = image.dimensions();
        for y in height / 3..height * 2 / 3 {
            for x in width / 3..width * 2 / 3 {
                image.put_pixel(x, y, Luma([if (x / 6 * 7 + y / 6 * 3) % 5 < 2 { 0 } else { 255 }]));
            }
        }
        let reading = ZxingDecoder.read(&image);
        assert_eq!((reading.codes.len(), reading.sight), (0, Sight::Unreadable));
    }

    #[test]
    fn blank_and_empty_images_give_nothing() {
        assert!(ZxingDecoder.decode(&GrayImage::from_pixel(200, 200, Luma([255]))).is_empty());
        assert!(ZxingDecoder.decode(&GrayImage::from_pixel(200, 200, Luma([0]))).is_empty());
        assert!(ZxingDecoder.decode(&GrayImage::new(0, 0)).is_empty());
    }
}
