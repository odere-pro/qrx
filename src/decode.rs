use image::GrayImage;
use zxingcpp::{BarcodeFormat, ImageFormat, ImageView};

pub trait QrDecoder {
    fn decode(&self, image: &GrayImage) -> Vec<Vec<u8>>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ZxingDecoder;

impl QrDecoder for ZxingDecoder {
    fn decode(&self, image: &GrayImage) -> Vec<Vec<u8>> {
        if image.width() == 0 || image.height() == 0 {
            return Vec::new();
        }
        let Ok(view) = ImageView::from_slice(image.as_raw(), image.width(), image.height(), ImageFormat::Lum) else {
            return Vec::new();
        };
        let reader = zxingcpp::read().formats([BarcodeFormat::QRCode]).try_invert(false).try_rotate(false);
        match reader.from(view) {
            Ok(codes) => codes.iter().filter(|c| c.is_valid()).map(|c| c.bytes()).collect(),
            Err(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{QUIET, capacity, encode_qr, to_image};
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
    fn blank_and_empty_images_give_nothing() {
        assert!(ZxingDecoder.decode(&GrayImage::from_pixel(200, 200, Luma([255]))).is_empty());
        assert!(ZxingDecoder.decode(&GrayImage::from_pixel(200, 200, Luma([0]))).is_empty());
        assert!(ZxingDecoder.decode(&GrayImage::new(0, 0)).is_empty());
    }
}
