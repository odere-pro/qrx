use image::{GrayImage, Rgb, Rgb32FImage, RgbImage, imageops};
use zxingcpp::{BarcodeFormat, ImageFormat, ImageView};

use crate::decode::{QrDecoder, Reading, ZxingDecoder};

pub type Colour = [f32; 3];
pub type Place = (u32, u32, u32, u32);

const GAMMA: f32 = 2.2;
const GREY_SHARES: [f32; 4] = [0.0, 0.25, 0.5, 0.75];
const ROUNDS: usize = 6;
const SURE: f32 = 0.3;
const SAMPLES: usize = 24_000;
const ENDS: usize = 50;
const RAREST: usize = 400;
const FLAT: f32 = 0.02;
const LUMA: Colour = [0.299, 0.587, 0.114];
const SOFT: f32 = 2.0;
const EDGE: u32 = 8;
const STRIPS: usize = 8;
pub const DETAIL: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub black: Colour,
    pub primaries: [Colour; 3],
    pub miss: f32,
    unmix: [Colour; 3],
}

fn light() -> [f32; 256] {
    std::array::from_fn(|level| (level as f32 / 255.0).powf(GAMMA))
}

fn minus(from: Colour, other: Colour) -> Colour {
    [from[0] - other[0], from[1] - other[1], from[2] - other[2]]
}

fn dot(one: Colour, other: Colour) -> f32 {
    one[0] * other[0] + one[1] * other[1] + one[2] * other[2]
}

fn cross(one: Colour, other: Colour) -> Colour {
    [one[1] * other[2] - one[2] * other[1], one[2] * other[0] - one[0] * other[2], one[0] * other[1] - one[1] * other[0]]
}

fn solve(mut rows: [[f64; 7]; 4]) -> Option<[[f64; 3]; 4]> {
    for at in 0..4 {
        let pivot = (at..4).max_by(|one, other| rows[*one][at].abs().total_cmp(&rows[*other][at].abs()))?;
        rows.swap(at, pivot);
        if rows[at][at].abs() < 1e-9 {
            return None;
        }
        for other in 0..4 {
            if other != at {
                let factor = rows[other][at] / rows[at][at];
                let from = rows[at];
                rows[other].iter_mut().zip(from).for_each(|(value, part)| *value -= factor * part);
            }
        }
    }
    Some(std::array::from_fn(|at| std::array::from_fn(|channel| rows[at][4 + channel] / rows[at][at])))
}

impl Palette {
    pub fn of(black: Colour, primaries: [Colour; 3]) -> Option<Self> {
        let rows = [cross(primaries[1], primaries[2]), cross(primaries[2], primaries[0]), cross(primaries[0], primaries[1])];
        let volume = dot(primaries[0], rows[0]);
        let lengths: f32 = primaries.iter().map(|primary| dot(*primary, *primary).sqrt()).product();
        (volume.abs() > FLAT * lengths && lengths > 0.0).then(|| Palette { black, primaries, miss: 0.0, unmix: rows.map(|row| row.map(|part| part / volume)) })
    }

    pub fn fit(seen: impl Iterator<Item = (Colour, [bool; 3])>) -> Option<Self> {
        let (mut rows, mut counts) = ([[0f64; 7]; 4], [0usize; 8]);
        for (colour, lit) in seen {
            let known = [1.0, f64::from(u8::from(lit[0])), f64::from(u8::from(lit[1])), f64::from(u8::from(lit[2]))];
            counts[usize::from(lit[0]) * 4 + usize::from(lit[1]) * 2 + usize::from(lit[2])] += 1;
            for (row, weight) in rows.iter_mut().zip(known) {
                for (value, part) in row.iter_mut().zip(known.into_iter().chain(colour.map(f64::from))) {
                    *value += weight * part;
                }
            }
        }
        let all: usize = counts.iter().sum();
        if counts.iter().any(|count| *count * RAREST < all || *count == 0) {
            return None;
        }
        let found = solve(rows)?.map(|row| row.map(|part| part as f32));
        Palette::of(found[0], [found[1], found[2], found[3]])
    }

    pub fn from_patches(patches: &[[u8; 3]; 8]) -> Option<Self> {
        let light = light();
        Palette::fit((0..8).map(|at| (patches[at].map(|level| light[usize::from(level)]), [at & 4 != 0, at & 2 != 0, at & 1 != 0])))
    }

    pub fn learn(picture: &RgbImage, places: &[Place]) -> Option<Self> {
        let seen = samples(picture, places);
        let ends = seen.len() / ENDS;
        if ends == 0 {
            return None;
        }
        let mut order: Vec<&Colour> = seen.iter().collect();
        order.sort_by(|one, other| one.iter().sum::<f32>().total_cmp(&other.iter().sum::<f32>()));
        let mean = |part: &[&Colour]| [0, 1, 2].map(|channel| part.iter().map(|colour| colour[channel]).sum::<f32>() / part.len() as f32);
        let (black, white) = (mean(&order[..ends]), mean(&order[order.len() - ends..]));
        let range = minus(white, black);
        let from = |grey: f32| {
            let primary = |layer: usize| std::array::from_fn(|channel| range[channel] * (grey / 3.0 + if channel == layer { 1.0 - grey } else { 0.0 }));
            let mut palette = Palette::of(black, [0, 1, 2].map(primary))?;
            for _ in 0..ROUNDS {
                palette = Palette::fit(seen.iter().filter_map(|colour| Some((*colour, palette.sure(*colour)?))))?;
            }
            Some(Palette { miss: palette.error(&seen) / dot(range, range), ..palette })
        };
        GREY_SHARES.into_iter().filter_map(from).min_by(|one, other| one.miss.total_cmp(&other.miss))
    }

    pub fn shares(&self, colour: Colour) -> Colour {
        let above = minus(colour, self.black);
        self.unmix.map(|row| dot(row, above))
    }

    fn sure(&self, colour: Colour) -> Option<[bool; 3]> {
        let shares = self.shares(colour);
        let lit = shares.map(|share| share > 0.5);
        shares.iter().zip(lit).all(|(share, lit)| (share - f32::from(u8::from(lit))).abs() < SURE).then_some(lit)
    }

    fn error(&self, seen: &[Colour]) -> f32 {
        let far = |colour: &Colour| {
            let mut left = minus(*colour, self.black);
            for (share, primary) in self.shares(*colour).into_iter().zip(self.primaries) {
                if share > 0.5 {
                    left = minus(left, primary);
                }
            }
            dot(left, left)
        };
        seen.iter().map(far).sum::<f32>() / seen.len().max(1) as f32
    }

    pub fn read(&self, picture: &RgbImage, plain: Reading) -> Reading {
        let mut all = plain;
        let readings = std::thread::scope(|scope| {
            let threads = [0, 1, 2].map(|layer| scope.spawn(move || ZxingDecoder.read(&self.layer(picture, layer))));
            threads.map(|thread| thread.join().unwrap_or_default())
        });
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

    pub fn layer(&self, picture: &RgbImage, layer: usize) -> GrayImage {
        let (light, row) = (light(), self.unmix[layer]);
        let share = |seen: &Rgb<u8>| dot(row, minus(seen.0.map(|level| light[usize::from(level)]), self.black));
        let levels = picture.pixels().map(|seen| (share(seen).clamp(0.0, 1.0) * 255.0).round() as u8).collect();
        GrayImage::from_raw(picture.width(), picture.height(), levels).unwrap_or_default()
    }
}

fn shared(one: usize, other: usize) -> usize {
    if other == 0 {
        return one;
    }
    shared(other, one % other)
}

fn samples(picture: &RgbImage, places: &[Place]) -> Vec<Colour> {
    let light = light();
    let whole = [(0, 0, picture.width(), picture.height())];
    let places = if places.is_empty() { &whole[..] } else { places };
    let size = |place: &Place| ((place.2 - place.0) as usize, (place.3 - place.1) as usize);
    let area: usize = places.iter().map(|place| size(place).0 * size(place).1).sum();
    let mut seen = Vec::with_capacity(SAMPLES.min(area));
    for place in places {
        let (width, inside) = (size(place).0, size(place).0 * size(place).1);
        let count = if area > SAMPLES { inside * SAMPLES / area } else { inside };
        let mut stride = (inside as f64 * 0.618_034) as usize | 1;
        while shared(stride, inside) > 1 {
            stride += 2;
        }
        seen.extend((0..count).map(|at| {
            let pixel = at * stride % inside;
            picture.get_pixel(place.0 + (pixel % width) as u32, place.1 + (pixel / width) as u32).0.map(|level| light[usize::from(level)])
        }));
    }
    seen
}

pub fn places(gray: &GrayImage) -> Vec<Place> {
    if gray.width() == 0 || gray.height() == 0 {
        return Vec::new();
    }
    let Ok(view) = ImageView::from_slice(gray.as_raw(), gray.width(), gray.height(), ImageFormat::Lum) else {
        return Vec::new();
    };
    let reader = zxingcpp::read().formats([BarcodeFormat::QRCode]).try_invert(false).try_rotate(false).return_errors(true);
    let place = |code: &zxingcpp::Barcode| {
        let position = code.position();
        let corners = [position.top_left, position.top_right, position.bottom_right, position.bottom_left];
        let along = |axis: fn(&zxingcpp::PointI) -> i32, limit: u32| {
            let (first, last) = (corners.iter().map(axis).min().unwrap_or(0), corners.iter().map(axis).max().unwrap_or(0));
            let edge = (last - first) / 40;
            ((first - edge).clamp(0, limit as i32) as u32, (last + edge).clamp(0, limit as i32) as u32)
        };
        let ((left, right), (top, bottom)) = (along(|point| point.x, gray.width()), along(|point| point.y, gray.height()));
        (left, top, right, bottom)
    };
    reader.from(view).unwrap_or_default().iter().map(place).filter(|place| place.2 > place.0 && place.3 > place.1).collect()
}

fn sharper_part(picture: &RgbImage, amount: f32, place: Place) -> RgbImage {
    let (left, top) = (place.0.saturating_sub(EDGE), place.1.saturating_sub(EDGE));
    let (right, bottom) = ((place.2 + EDGE).min(picture.width()), (place.3 + EDGE).min(picture.height()));
    let seen = imageops::crop_imm(picture, left, top, right - left, bottom - top).to_image();
    let light = seen.as_raw().iter().map(|level| f32::from(*level) / 255.0).collect();
    let soft = imageops::fast_blur(&Rgb32FImage::from_raw(right - left, bottom - top, light).unwrap_or_default(), SOFT);
    let sharp = |(seen, soft): (&Rgb<u8>, &Rgb<f32>)| {
        let fine: Colour = std::array::from_fn(|channel| f32::from(seen.0[channel]) - 255.0 * soft.0[channel]);
        let luma = dot(fine, LUMA);
        std::array::from_fn::<u8, 3, _>(|channel| (f32::from(seen.0[channel]) + amount * (fine[channel] - luma)).round().clamp(0.0, 255.0) as u8)
    };
    let levels = seen.pixels().zip(soft.pixels()).flat_map(sharp).collect();
    let all = RgbImage::from_raw(right - left, bottom - top, levels).unwrap_or_default();
    imageops::crop_imm(&all, place.0 - left, place.1 - top, place.2 - place.0, place.3 - place.1).to_image()
}

pub fn sharper(picture: &RgbImage, amount: f32) -> RgbImage {
    let (width, height) = picture.dimensions();
    let strips = std::thread::available_parallelism().map_or(4, usize::from).clamp(1, STRIPS) as u32;
    let strip = |at: u32| (0, height * at / strips, width, height * (at + 1) / strips);
    let parts = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..strips).map(|at| scope.spawn(move || sharper_part(picture, amount, strip(at)))).collect();
        threads.into_iter().map(|thread| thread.join().ok()).collect::<Vec<_>>()
    });
    let mut sharp = picture.clone();
    for (at, part) in (0..strips).zip(parts) {
        if let Some(part) = part {
            imageops::replace(&mut sharp, &part, 0, strip(at).1.into());
        }
    }
    sharp
}

pub fn read_in_colour(picture: &RgbImage, detail: f32) -> Reading {
    let gray = imageops::grayscale(picture);
    let (plain, places) = (ZxingDecoder.read(&gray), places(&gray));
    let sharp = (detail > 0.0).then(|| sharper(picture, detail));
    let seen = sharp.as_ref().unwrap_or(picture);
    match Palette::learn(seen, &places).or_else(|| Palette::learn(seen, &[])) {
        Some(palette) => palette.read(seen, plain),
        None => plain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{Layers, read_picture};
    use crate::render::{LAYERS, capacity, encode_qr, on_one_screen, on_one_screen_in_colour};
    use crate::source::Picture;
    use image::buffer::ConvertBuffer;
    use image::{ImageBuffer, Luma};
    use qrcode::EcLevel;
    use rand::rngs::StdRng;
    use rand::{RngExt, SeedableRng};
    use std::sync::Mutex;

    const DRAWN: u32 = 8;
    const VERSION: u8 = 19;
    const PLACES: usize = 2;
    const PATCH: u32 = 5;
    const UNEVEN: [Colour; 3] = [[1.0, 0.35, 0.05], [0.15, 1.0, 0.3], [0.05, 0.25, 1.0]];

    type Plane = ImageBuffer<Luma<f32>, Vec<f32>>;
    type Screen = (RgbImage, Vec<Vec<u8>>);
    type Reader = fn(&RgbImage, f32) -> Reading;

    #[derive(Debug, Clone, Copy)]
    struct Camera {
        square: f32,
        mix: [Colour; 3],
        white: Colour,
        black: f32,
        screen_gamma: f32,
        camera_gamma: f32,
        blur: f32,
        half_colour: bool,
        noise: f32,
        seed: u64,
    }

    fn even(leak: f32) -> [Colour; 3] {
        [0, 1, 2].map(|channel| std::array::from_fn(|primary| if primary == channel { 1.0 } else { leak }))
    }

    impl Camera {
        fn warm(square: f32, leak: f32, half_colour: bool) -> Self {
            Camera { square, mix: even(leak), white: [1.0, 0.9, 0.7], black: 0.03, screen_gamma: 2.2, camera_gamma: 2.2, blur: 1.0, half_colour, noise: 0.008, seed: 0 }
        }

        fn see(&self, screen: &RgbImage) -> RgbImage {
            let lit = Rgb32FImage::from_fn(screen.width(), screen.height(), |x, y| {
                let shown = screen.get_pixel(x, y).0;
                Rgb(std::array::from_fn(|channel| self.black + (1.0 - self.black) * self.white[channel] * (f32::from(shown[channel]) / 255.0).powf(self.screen_gamma)))
            });
            let scale = self.square / DRAWN as f32;
            let (width, height) = ((screen.width() as f32 * scale).round() as u32, (screen.height() as f32 * scale).round() as u32);
            let sharp = imageops::resize(&lit, width, height, imageops::FilterType::Triangle);
            let soft = if self.blur > 0.0 { imageops::blur(&sharp, self.blur) } else { sharp };
            let stored = Rgb32FImage::from_fn(width, height, |x, y| {
                let light = soft.get_pixel(x, y).0;
                Rgb(self.mix.map(|row| (dot(row, light) / row.iter().sum::<f32>()).clamp(0.0, 1.0).powf(1.0 / self.camera_gamma)))
            });
            let plane = |weights: Colour, zero: f32| Plane::from_fn(width, height, |x, y| Luma([zero + dot(stored.get_pixel(x, y).0, weights)]));
            let coarse = |plane: Plane| {
                if !self.half_colour {
                    return plane;
                }
                let half = imageops::resize(&plane, width.div_ceil(2), height.div_ceil(2), imageops::FilterType::Triangle);
                imageops::resize(&half, width, height, imageops::FilterType::Triangle)
            };
            let luma = plane(LUMA, 0.0);
            let blue = coarse(plane([-0.168_736, -0.331_264, 0.5], 0.5));
            let red = coarse(plane([0.5, -0.418_688, -0.081_312], 0.5));
            let mut random = StdRng::seed_from_u64(self.seed);
            RgbImage::from_fn(width, height, |x, y| {
                let level = |plane: &Plane| plane.get_pixel(x, y).0[0];
                let (luma, blue, red) = (level(&luma), level(&blue) - 0.5, level(&red) - 0.5);
                Rgb([luma + 1.402 * red, luma - 0.344_136 * blue - 0.714_136 * red, luma + 1.772 * blue].map(|level| {
                    let noise = (random.random::<f32>() + random.random::<f32>() + random.random::<f32>() - 1.5) * 2.0 * self.noise;
                    ((level + noise) * 255.0).round().clamp(0.0, 255.0) as u8
                }))
            })
        }
    }

    fn payloads(count: usize, seed: u64) -> Vec<Vec<u8>> {
        let mut random = StdRng::seed_from_u64(seed);
        let length = capacity(VERSION, EcLevel::L).unwrap();
        (0..count).map(|_| (0..length).map(|_| random.random::<u8>()).collect()).collect()
    }

    fn patch_corner(at: u32) -> (u32, u32) {
        ((4 + at % 4 * PATCH) * DRAWN, (4 + 41 + 2 + at / 4 * PATCH) * DRAWN)
    }

    fn screen_in_colour(seed: u64) -> Screen {
        let data = payloads(PLACES * LAYERS, seed);
        let codes: Vec<_> = data.iter().map(|data| encode_qr(data, VERSION, EcLevel::L).unwrap()).collect();
        let mut screen = on_one_screen_in_colour(&codes, PLACES, &encode_qr(b"system", 5, EcLevel::M).unwrap(), DRAWN);
        for at in 0..8u32 {
            let (colour, (left, top)) = (Rgb([at & 4, at & 2, at & 1].map(|lit| if lit == 0 { 0 } else { 255 })), patch_corner(at));
            (0..PATCH * DRAWN).flat_map(|y| (0..PATCH * DRAWN).map(move |x| (x, y))).for_each(|(x, y)| screen.put_pixel(left + x, top + y, colour));
        }
        (screen, data)
    }

    fn screen_in_black(seed: u64) -> Screen {
        let data = payloads(PLACES, seed);
        let codes: Vec<_> = data.iter().map(|data| encode_qr(data, VERSION, EcLevel::L).unwrap()).collect();
        (on_one_screen(&codes, PLACES, &encode_qr(b"system", 5, EcLevel::M).unwrap(), DRAWN).convert(), data)
    }

    fn patches_seen(seen: &RgbImage, square: f32) -> [[u8; 3]; 8] {
        std::array::from_fn(|at| {
            let ((left, top), side) = (patch_corner(at as u32), PATCH * DRAWN);
            let to = |drawn: u32| (drawn as f32 * square / DRAWN as f32).round() as u32;
            let inside: Vec<[u8; 3]> = (to(top + side / 4)..to(top + side * 3 / 4)).flat_map(|y| (to(left + side / 4)..to(left + side * 3 / 4)).map(move |x| seen.get_pixel(x, y).0)).collect();
            [0, 1, 2].map(|channel| (inside.iter().map(|colour| f32::from(colour[channel])).sum::<f32>() / inside.len() as f32).round() as u8)
        })
    }

    fn held(reading: &Reading, data: &[Vec<u8>]) -> [usize; 3] {
        let mut layers = [0; 3];
        for (at, data) in data.iter().enumerate() {
            layers[at % LAYERS] += usize::from(reading.codes.contains(data));
        }
        layers
    }

    fn fixed_channels(seen: &RgbImage, _: f32) -> Reading {
        read_picture(&Picture::Colour(seen.clone()))
    }

    fn learnt(seen: &RgbImage, _: f32) -> Reading {
        read_in_colour(seen, 0.0)
    }

    fn learnt_and_sharper(seen: &RgbImage, _: f32) -> Reading {
        read_in_colour(seen, DETAIL)
    }

    fn from_patches(seen: &RgbImage, square: f32) -> Reading {
        let plain = ZxingDecoder.read(&imageops::grayscale(seen));
        Palette::from_patches(&patches_seen(seen, square)).map_or(plain.clone(), |palette| palette.read(seen, plain))
    }

    fn in_black(seen: &RgbImage, _: f32) -> Reading {
        ZxingDecoder.read(&imageops::grayscale(seen))
    }

    #[test]
    fn the_reader_that_learns_the_colours_reads_what_the_fixed_channels_lose() {
        let (screen, data) = screen_in_colour(0);
        let seen = Camera::warm(5.0, 0.3, true).see(&screen);
        let old = read_picture(&Picture::Colour(seen.clone()));
        assert_eq!(held(&old, &data), [0, 0, 0], "a fixed threshold for each channel loses each layer at a leak of 30 %");
        assert!(old.codes.contains(&b"system".to_vec()) && old.found.iter().all(|found| *found >= 1), "the codes are in view, {old:?}");
        let new = read_in_colour(&seen, 0.0);
        assert_eq!((held(&new, &data), new.read), ([PLACES; 3], [1, 3, 3, 3]), "each layer of each place, and the small code in each layer");
        assert_eq!((new.codes.len(), &new.sizes, new.span), (7, &old.sizes, old.span), "each code one time, the sizes of the gray picture");
        let uneven = Camera { mix: UNEVEN, white: [0.75, 0.9, 1.0], black: 0.15, camera_gamma: 1.8, ..Camera::warm(4.0, 0.0, true) }.see(&screen);
        assert!(held(&read_picture(&Picture::Colour(uneven.clone())), &data).iter().sum::<usize>() < 3 * PLACES);
        assert_eq!(held(&read_in_colour(&uneven, 0.0), &data), [PLACES; 3], "an uneven mix, a cool white, a gray black and another gamma");
    }

    #[test]
    fn the_learnt_colours_are_the_colours_of_the_camera() {
        let (screen, _) = screen_in_colour(1);
        let seen = Camera::warm(8.0, 0.3, false).see(&screen);
        let palette = Palette::learn(&seen, &places(&imageops::grayscale(&seen))).expect("a colour code is in view");
        for (layer, primary) in palette.primaries.iter().enumerate() {
            for other in [(layer + 1) % 3, (layer + 2) % 3] {
                let leak = primary[other] / primary[layer];
                assert!((leak - 0.3).abs() < 0.04, "layer {layer} leaks {leak} into channel {other}");
            }
        }
        let warm = palette.primaries[2][2] / palette.primaries[0][0];
        assert!((warm - 0.7).abs() < 0.05 && palette.miss < 0.05, "blue is {warm} of red on a warm screen, {palette:?}");
        assert!(palette.black.iter().all(|level| (0.01..0.1).contains(level)), "the black of the screen is above zero");
    }

    #[test]
    fn eight_patches_give_the_palette_of_a_known_mix() {
        let (black, primaries) = ([0.05, 0.04, 0.06], [[0.5, 0.2, 0.1], [0.15, 0.45, 0.2], [0.05, 0.1, 0.3]]);
        let colour = |at: usize| {
            let mut light = black;
            for (layer, primary) in primaries.iter().enumerate() {
                if at & (4 >> layer) != 0 {
                    light = std::array::from_fn(|channel| light[channel] + primary[channel]);
                }
            }
            light
        };
        let patches: [[u8; 3]; 8] = std::array::from_fn(|at| colour(at).map(|light: f32| (light.powf(1.0 / GAMMA) * 255.0).round() as u8));
        let palette = Palette::from_patches(&patches).expect("eight colours that span a box");
        for at in 0..8 {
            let shares = palette.shares(colour(at));
            let lit = [at & 4, at & 2, at & 1].map(|lit| if lit == 0 { 0.0 } else { 1.0 });
            assert!(shares.iter().zip(lit).all(|(share, lit)| (share - lit).abs() < 0.03), "patch {at}: {shares:?}");
        }
        let gray: [[u8; 3]; 8] = std::array::from_fn(|at| [(at * 36) as u8; 3]);
        assert_eq!(Palette::from_patches(&gray), None, "gray patches span no box");
    }

    #[test]
    fn a_black_and_white_picture_has_no_palette() {
        let (screen, data) = screen_in_black(2);
        let seen = Camera::warm(4.0, 0.3, true).see(&screen);
        let gray = imageops::grayscale(&seen);
        assert_eq!(places(&gray).len(), 1 + PLACES);
        assert_eq!(Palette::learn(&seen, &places(&gray)), None);
        let reading = read_in_colour(&seen, DETAIL);
        assert_eq!((held(&reading, &data), reading.read), ([1, 1, 0], [3, 0, 0, 0]), "only the gray picture is read");
        assert_eq!(reading, ZxingDecoder.read(&gray));
        assert_eq!(Palette::learn(&RgbImage::new(0, 0), &[]), None);
        assert!(places(&GrayImage::new(0, 0)).is_empty());
    }

    #[test]
    fn sharper_colour_reads_the_blue_layer_at_a_small_square() {
        let (screen, data) = screen_in_colour(3);
        let seen = Camera::warm(3.5, 0.0, true).see(&screen);
        assert_eq!(held(&read_in_colour(&seen, 0.0), &data), [PLACES, PLACES, 0], "a camera with half the colour detail blurs the blue layer");
        assert_eq!(held(&read_in_colour(&seen, DETAIL), &data), [PLACES; 3]);
        let (screen, data) = screen_in_colour(0);
        let unseen = Camera::warm(3.5, 0.3, false).see(&screen);
        assert_eq!(places(&imageops::grayscale(&unseen)).len(), 1, "the gray picture shows the small code only");
        assert_eq!(held(&read_in_colour(&unseen, 0.0), &data), [PLACES; 3], "the whole picture then gives the colours");
        let flat = RgbImage::from_pixel(40, 30, Rgb([200, 90, 30]));
        assert_eq!(sharper(&flat, DETAIL), flat, "a flat colour stays as it is");
        let (strips, whole) = (sharper(&seen, DETAIL), sharper_part(&seen, DETAIL, (0, 0, seen.width(), seen.height())));
        let apart = strips.as_raw().iter().zip(whole.as_raw()).map(|(one, other)| one.abs_diff(*other)).max();
        assert!(strips != seen && apart <= Some(1), "the strips leave no seam, {apart:?}");
    }

    #[test]
    fn the_app_keeps_its_colours_while_the_gray_picture_shows_no_colour_code() {
        let (screen, data) = screen_in_colour(0);
        let seen = Picture::Colour(Camera::warm(5.0, 0.3, false).see(&screen));
        let unseen = Picture::Colour(Camera::warm(3.5, 0.3, false).see(&screen));
        let mut layers = Layers::default();
        assert_eq!(held(&layers.read(&seen), &data), [PLACES; 3], "the colours are learnt from the first picture");
        let later: Vec<usize> = (0..40).map(|_| held(&layers.read(&unseen), &data).iter().sum()).collect();
        assert_eq!(later, [3 * PLACES; 40], "a picture that gives no new colours is read with the colours of before");
    }

    fn each<T: Send, R: Send>(jobs: Vec<T>, work: impl Fn(T) -> R + Sync) -> Vec<R> {
        let (queue, done) = (Mutex::new(jobs.into_iter().enumerate()), Mutex::new(Vec::new()));
        std::thread::scope(|scope| {
            for _ in 0..std::thread::available_parallelism().map_or(4, usize::from) {
                scope.spawn(|| {
                    loop {
                        let Some((at, job)) = queue.lock().unwrap().next() else { break };
                        let result = work(job);
                        done.lock().unwrap().push((at, result));
                    }
                });
            }
        });
        let mut done = done.into_inner().unwrap();
        done.sort_by_key(|(at, _)| *at);
        done.into_iter().map(|(_, result)| result).collect()
    }

    fn percent(cameras: &[Camera], screens: &[Screen], read: Reader) -> Vec<[usize; 3]> {
        let jobs: Vec<(usize, usize)> = (0..cameras.len()).flat_map(|at| (0..screens.len()).map(move |seed| (at, seed))).collect();
        let results = each(jobs.clone(), |(at, seed)| {
            let (screen, data) = &screens[seed];
            held(&read(&Camera { seed: seed as u64, ..cameras[at] }.see(screen), cameras[at].square), data)
        });
        let mut sums = vec![[0; 3]; cameras.len()];
        for ((at, _), result) in jobs.into_iter().zip(results) {
            (0..3).for_each(|layer| sums[at][layer] += result[layer]);
        }
        let of = screens.len() * PLACES;
        sums.into_iter().map(|sum| sum.map(|read| (read * 100 + of / 2) / of)).collect()
    }

    #[test]
    #[ignore = "prints the tables of the model, 1 to 2 minutes: cargo test --lib palette::tests::measure -- --ignored --nocapture"]
    fn measure() {
        const TRIALS: u64 = 4;
        let squares = [3.0, 3.5, 4.0, 5.0, 6.0, 8.0];
        let leaks = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5];
        let colour: Vec<Screen> = (0..TRIALS).map(screen_in_colour).collect();
        let readers: [(&str, Reader); 4] = [("fixed channels", fixed_channels), ("learnt", learnt), ("learnt and sharper", learnt_and_sharper), ("patches", from_patches)];
        let all = |sum: &[usize; 3]| (sum.iter().sum::<usize>() + 1) / 3;
        let mut best = Vec::new();
        for half_colour in [false, true] {
            let cameras: Vec<Camera> = leaks.iter().flat_map(|leak| squares.map(|square| Camera::warm(square, *leak, half_colour))).collect();
            for (name, read) in readers {
                let read = percent(&cameras, &colour, read);
                println!("\n{name}, half colour detail {half_colour}: percent of the red, green and blue codes that are read");
                println!("leak | {}", squares.map(|square| format!("{square} px")).join(" | "));
                for (leak, row) in leaks.iter().zip(read.chunks(squares.len())) {
                    println!("{leak} | {}", row.iter().map(|sum| format!("{} {} {} = {}", sum[0], sum[1], sum[2], all(sum))).collect::<Vec<_>>().join(" | "));
                }
                best.push((name, half_colour, (0..squares.len()).map(|at| read.chunks(squares.len()).map(|row| all(&row[at])).min().unwrap_or(0)).collect::<Vec<_>>()));
            }
        }
        let base = Camera::warm(4.0, 0.3, true);
        let hard = [
            ("camera gamma 1.6", Camera { camera_gamma: 1.6, ..base }),
            ("camera gamma 2.8", Camera { camera_gamma: 2.8, ..base }),
            ("screen gamma 1.8", Camera { screen_gamma: 1.8, ..base }),
            ("black 0.2", Camera { black: 0.2, ..base }),
            ("white 1.0 0.8 0.5", Camera { white: [1.0, 0.8, 0.5], ..base }),
            ("white 0.75 0.9 1.0", Camera { white: [0.75, 0.9, 1.0], ..base }),
            ("white 0.4 0.36 0.28", Camera { white: [0.4, 0.36, 0.28], ..base }),
            ("uneven mix", Camera { mix: UNEVEN, ..base }),
            ("blur 1.3", Camera { blur: 1.3, ..base }),
            ("noise 0.02", Camera { noise: 0.02, ..base }),
            ("noise 0.02 at 5 px", Camera { noise: 0.02, square: 5.0, ..base }),
            ("noise 0.04 at 6 px", Camera { noise: 0.04, square: 6.0, ..base }),
        ];
        let cameras = hard.map(|named| named.1);
        println!("\n4 px, leak 0.3, half colour detail, one setting changed: percent for {}", readers.map(|reader| reader.0).join(" | "));
        let read = readers.map(|reader| percent(&cameras, &colour, reader.1));
        for (at, (name, _)) in hard.iter().enumerate() {
            println!("{name} | {}", read.iter().map(|read| format!("{} {} {} = {}", read[at][0], read[at][1], read[at][2], all(&read[at]))).collect::<Vec<_>>().join(" | "));
        }
        let narrow = [2.5, 2.75, 3.0, 3.5, 4.0];
        let black: Vec<Screen> = (0..TRIALS).map(screen_in_black).collect();
        let plain = percent(&narrow.map(|square| Camera::warm(square, 0.3, true)), &black, in_black);
        let plain: Vec<usize> = plain.iter().map(|sum| sum[0] + sum[1]).collect();
        println!("\nblack and white, percent read at {narrow:?} px: {plain:?}");
        let least = narrow.iter().zip(&plain).find(|(_, read)| **read == 100).map_or(3.0, |(square, _)| *square);
        println!("\nbytes for each camera pixel, black and white at {least} px = 1.00, worst leak of 0 to 0.5");
        println!("reader, half colour detail | {}", squares.map(|square| format!("{square} px")).join(" | "));
        for (name, half_colour, read) in best {
            let gain = |(square, read): (&f32, &usize)| format!("{:.2}", 3.0 * *read as f32 / 100.0 * (least / square).powi(2));
            println!("{name}, {half_colour} | {}", squares.iter().zip(&read).map(gain).collect::<Vec<_>>().join(" | "));
        }
        let (screen, _) = &colour[0];
        let mut view = RgbImage::from_pixel(1920, 1080, Rgb([40; 3]));
        imageops::replace(&mut view, &base.see(screen), 200, 100);
        let gray = imageops::grayscale(&view);
        let best = |work: &dyn Fn()| {
            let time = || {
                let clock = std::time::Instant::now();
                work();
                clock.elapsed()
            };
            (0..15).map(|_| time()).min().unwrap_or_default()
        };
        let places = places(&gray);
        let palette = Palette::learn(&view, &places).unwrap();
        let (layer, sharp) = (palette.layer(&view, 0), sharper(&view, DETAIL));
        let raw = GrayImage::from_fn(1920, 1080, |x, y| Luma([view.get_pixel(x, y).0[0]]));
        let steps: [(&str, &dyn Fn()); 10] = [
            ("gray picture", &|| drop(imageops::grayscale(&view))),
            ("zxing on the gray picture", &|| drop(ZxingDecoder.read(&gray))),
            ("zxing on a raw channel", &|| drop(ZxingDecoder.read(&raw))),
            ("zxing on a learnt layer", &|| drop(ZxingDecoder.read(&layer))),
            ("places", &|| drop(super::places(&gray))),
            ("learn", &|| {
                std::hint::black_box(Palette::learn(&view, &places));
            }),
            ("one layer", &|| drop(palette.layer(&view, 0))),
            ("sharper", &|| drop(sharper(&view, DETAIL))),
            ("read_in_colour", &|| drop(read_in_colour(&view, 0.0))),
            ("read_picture of today", &|| drop(read_picture(&Picture::Colour(view.clone())))),
        ];
        println!("\n1920x1080, best of 15 runs in ms:");
        steps.iter().for_each(|(name, work)| println!("{name} | {:.1}", best(*work).as_secs_f64() * 1000.0));
        assert_eq!((layer.dimensions(), sharp.dimensions()), ((1920, 1080), (1920, 1080)));
    }
}
