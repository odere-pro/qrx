use anyhow::{Context, Result, bail};
use image::imageops::{self, FilterType};
use image::{GrayImage, Luma};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{RngExt, SeedableRng};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

const SURROUND: u8 = 28;

#[derive(Debug, Clone, PartialEq)]
pub struct SimOpts {
    pub drop: f64,
    pub dup: f64,
    pub shuffle: bool,
    pub blur: f32,
    pub noise: f64,
    pub scale: f32,
    pub rotate: f32,
    pub seed: u64,
}

impl Default for SimOpts {
    fn default() -> Self {
        SimOpts { drop: 0.0, dup: 0.0, shuffle: false, blur: 0.0, noise: 0.0, scale: 1.0, rotate: 0.0, seed: 1 }
    }
}

impl SimOpts {
    pub fn profile(name: &str) -> Result<Self> {
        Ok(match name {
            "clean" => SimOpts::default(),
            "lossy" => SimOpts { drop: 0.3, dup: 0.1, shuffle: true, ..SimOpts::default() },
            "camera" => {
                SimOpts { drop: 0.15, scale: 0.6, blur: 0.8, noise: 0.05, rotate: 2.0, ..SimOpts::default() }
            }
            other => bail!("unknown profile {other:?}; use clean, lossy or camera"),
        })
    }

    pub fn validate(&self) -> Result<()> {
        if !(0.0..1.0).contains(&self.drop) {
            bail!("--drop must be in 0..1");
        }
        if !(0.0..=1.0).contains(&self.dup) {
            bail!("--dup must be in 0..=1");
        }
        if !(0.0..=1.0).contains(&self.noise) {
            bail!("--noise must be in 0..=1");
        }
        if !(self.scale > 0.0 && self.scale <= 8.0) {
            bail!("--scale must be in 0..=8");
        }
        if self.blur < 0.0 {
            bail!("--blur must not be negative");
        }
        Ok(())
    }

    fn alters_pixels(&self) -> bool {
        self.blur > 0.0 || self.noise > 0.0 || self.scale != 1.0 || self.rotate != 0.0
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SimReport {
    pub input: usize,
    pub output: usize,
    pub dropped: usize,
    pub duplicated: usize,
}

fn sample(img: &GrayImage, x: f32, y: f32) -> f32 {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |xi: i64, yi: i64| -> f32 {
        if xi < 0 || yi < 0 || xi >= w || yi >= h { SURROUND as f32 } else { img.get_pixel(xi as u32, yi as u32).0[0] as f32 }
    };
    let (xi, yi) = (x0 as i64, y0 as i64);
    let top = at(xi, yi) * (1.0 - fx) + at(xi + 1, yi) * fx;
    let bottom = at(xi, yi + 1) * (1.0 - fx) + at(xi + 1, yi + 1) * fx;
    top * (1.0 - fy) + bottom * fy
}

fn rotate(img: &GrayImage, degrees: f32) -> GrayImage {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (cx, cy) = ((img.width() as f32 - 1.0) / 2.0, (img.height() as f32 - 1.0) / 2.0);
    GrayImage::from_fn(img.width(), img.height(), |x, y| {
        let (dx, dy) = (x as f32 - cx, y as f32 - cy);
        let value = sample(img, cos * dx + sin * dy + cx, -sin * dx + cos * dy + cy);
        Luma([value.round().clamp(0.0, 255.0) as u8])
    })
}

pub fn degrade(frame: &GrayImage, opts: &SimOpts, rng: &mut StdRng) -> GrayImage {
    if !opts.alters_pixels() {
        return frame.clone();
    }
    let margin = (frame.width().max(frame.height()) / 8).max(8);
    let mut image = GrayImage::from_pixel(frame.width() + 2 * margin, frame.height() + 2 * margin, Luma([SURROUND]));
    imageops::overlay(&mut image, frame, margin as i64, margin as i64);

    if opts.rotate != 0.0 {
        image = rotate(&image, opts.rotate);
    }
    if opts.scale != 1.0 {
        let w = ((image.width() as f32 * opts.scale).round() as u32).max(1);
        let h = ((image.height() as f32 * opts.scale).round() as u32).max(1);
        image = imageops::resize(&image, w, h, FilterType::Triangle);
    }
    if opts.blur > 0.0 {
        image = imageops::blur(&image, opts.blur);
    }
    if opts.noise > 0.0 {
        let amplitude = (opts.noise * 255.0) as f32;
        for pixel in image.pixels_mut() {
            let jitter = rng.random_range(-amplitude..=amplitude);
            pixel.0[0] = (pixel.0[0] as f32 + jitter).round().clamp(0.0, 255.0) as u8;
        }
    }
    image
}

fn frame_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("cannot list {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("png")))
        .collect();
    files.sort();
    if files.is_empty() {
        bail!("no PNG frames in {}", dir.display());
    }
    Ok(files)
}

pub fn run(input: &Path, output: &Path, opts: &SimOpts) -> Result<SimReport> {
    opts.validate()?;
    let files = frame_files(input)?;
    let mut rng = StdRng::seed_from_u64(opts.seed);

    let mut sequence: Vec<&PathBuf> = Vec::new();
    let (mut dropped, mut duplicated) = (0, 0);
    for file in &files {
        if rng.random_bool(opts.drop) {
            dropped += 1;
            continue;
        }
        sequence.push(file);
        if rng.random_bool(opts.dup) {
            duplicated += 1;
            sequence.push(file);
        }
    }
    if opts.shuffle {
        sequence.shuffle(&mut rng);
    }

    fs::create_dir_all(output).with_context(|| format!("cannot create {}", output.display()))?;
    for (index, file) in sequence.iter().enumerate() {
        let target = output.join(format!("frame-{:06}.png", index + 1));
        if opts.alters_pixels() {
            let frame = image::open(file).with_context(|| format!("cannot read {}", file.display()))?.into_luma8();
            degrade(&frame, opts, &mut rng).save(&target).with_context(|| format!("cannot write {}", target.display()))?;
        } else {
            fs::copy(file, &target).with_context(|| format!("cannot write {}", target.display()))?;
        }
    }
    Ok(SimReport { input: files.len(), output: sequence.len(), dropped, duplicated })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{QrDecoder, ZxingDecoder};
    use crate::render::{QUIET, encode_qr, to_image};
    use qrcode::EcLevel;
    use tempfile::tempdir;

    fn write_frames(dir: &Path, count: usize) {
        for i in 0..count {
            GrayImage::from_pixel(8, 8, Luma([i as u8])).save(dir.join(format!("frame-{:06}.png", i + 1))).unwrap();
        }
    }

    fn shades(dir: &Path) -> Vec<u8> {
        frame_files(dir).unwrap().iter().map(|f| image::open(f).unwrap().into_luma8().get_pixel(0, 0).0[0]).collect()
    }

    #[test]
    fn clean_profile_copies_everything_in_order() {
        let (input, output) = (tempdir().unwrap(), tempdir().unwrap());
        write_frames(input.path(), 20);
        let report = run(input.path(), output.path(), &SimOpts::profile("clean").unwrap()).unwrap();
        assert_eq!(report, SimReport { input: 20, output: 20, dropped: 0, duplicated: 0 });
        assert_eq!(shades(output.path()), (0..20).collect::<Vec<u8>>());
    }

    #[test]
    fn lossy_profile_drops_duplicates_and_shuffles() {
        let (input, output) = (tempdir().unwrap(), tempdir().unwrap());
        write_frames(input.path(), 200);
        let report = run(input.path(), output.path(), &SimOpts::profile("lossy").unwrap()).unwrap();
        assert!((40..=80).contains(&report.dropped), "dropped {}", report.dropped);
        assert!(report.duplicated > 0);
        assert_eq!(report.output, 200 - report.dropped + report.duplicated);
        let got = shades(output.path());
        assert_eq!(got.len(), report.output);
        let mut sorted = got.clone();
        sorted.sort();
        assert_ne!(got, sorted, "frames should be out of order");
    }

    #[test]
    fn same_seed_gives_same_result() {
        let input = tempdir().unwrap();
        write_frames(input.path(), 60);
        let opts = SimOpts { seed: 9, ..SimOpts::profile("lossy").unwrap() };
        let (a, b, c) = (tempdir().unwrap(), tempdir().unwrap(), tempdir().unwrap());
        run(input.path(), a.path(), &opts).unwrap();
        run(input.path(), b.path(), &opts).unwrap();
        run(input.path(), c.path(), &SimOpts { seed: 10, ..opts.clone() }).unwrap();
        assert_eq!(shades(a.path()), shades(b.path()));
        assert_ne!(shades(a.path()), shades(c.path()));
    }

    #[test]
    fn camera_profile_frame_still_decodes() {
        let data: Vec<u8> = (0..800).map(|i| (i * 11 % 256) as u8).collect();
        let frame = to_image(&encode_qr(&data, 20, EcLevel::L).unwrap(), 8, QUIET);
        let opts = SimOpts::profile("camera").unwrap();
        let mut rng = StdRng::seed_from_u64(3);
        let seen = degrade(&frame, &opts, &mut rng);
        assert!(seen.width() < frame.width(), "camera view should be smaller");
        assert_ne!(seen.get_pixel(0, 0).0[0], 255, "surround should be dark");
        assert_eq!(ZxingDecoder.decode(&seen), vec![data]);
    }

    #[test]
    fn heavy_blur_destroys_the_code() {
        let data: Vec<u8> = (0..800).map(|i| (i * 11 % 256) as u8).collect();
        let frame = to_image(&encode_qr(&data, 20, EcLevel::L).unwrap(), 4, QUIET);
        let opts = SimOpts { blur: 6.0, ..SimOpts::default() };
        let seen = degrade(&frame, &opts, &mut StdRng::seed_from_u64(3));
        assert!(ZxingDecoder.decode(&seen).is_empty());
    }

    #[test]
    fn bad_options_rejected() {
        assert!(SimOpts::profile("foggy").is_err());
        assert!(SimOpts { drop: 1.0, ..SimOpts::default() }.validate().is_err());
        assert!(SimOpts { scale: 0.0, ..SimOpts::default() }.validate().is_err());
        assert!(SimOpts { noise: 2.0, ..SimOpts::default() }.validate().is_err());
        let empty = tempdir().unwrap();
        assert!(run(empty.path(), empty.path(), &SimOpts::default()).is_err());
    }
}
