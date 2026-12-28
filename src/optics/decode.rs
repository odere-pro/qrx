use image::GrayImage;
use zxingcpp::{BarcodeFormat, ImageFormat, ImageView};

use crate::protocol::{Frame, FrameError};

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
        let reader = zxingcpp::read()
            .formats([BarcodeFormat::QRCode])
            .try_invert(false)
            .try_rotate(false)
            .return_errors(true);
        let found = reader.from(view).unwrap_or_default();
        let codes: Vec<Vec<u8>> = found.iter().filter(|code| code.is_valid()).map(|code| code.bytes()).collect();
        let unreadable = if found.len() > codes.len() { Sight::Unreadable } else { Sight::Nothing };
        let sight = codes.iter().map(|code| Sight::of(code)).fold(unreadable, Sight::max);
        Reading { codes, sight }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{QUIET, capacity, encode_qr, side_by_side, to_image};
    use image::{Luma, imageops};
    use qrcode::EcLevel;

    fn decode_one(image: &GrayImage) -> Option<Vec<u8>> {
        let mut found = ZxingDecoder.decode(image);
        (found.len() == 1).then(|| found.remove(0))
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
        let screen = side_by_side(Some(&codes[0]), &codes[1], 4);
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
        assert_eq!(ZxingDecoder.read(&GrayImage::from_pixel(200, 200, Luma([200]))), Reading::default());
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
