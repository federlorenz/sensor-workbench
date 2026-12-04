//! Reference renders: test plots compared with the pictures kept in
//! `tests/renders`, so a change that alters how a plot looks fails the tests.
//!
//! - `RENDERS_WRITE=1 cargo test` writes the pictures again, for a change
//!   meant to alter how plots look; review them before committing.
//! - A picture that differs is written to `target/render-diffs` for review.
//! - `REVIEW_OUT=DIR` also writes every picture to DIR.
use anyhow::{bail, ensure, Context, Result};
use eframe::egui;
use std::path::{Path, PathBuf};

/// Where the reference pictures are kept.
fn reference_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/renders")
}

/// Where pictures that differ from their reference are written.
fn diff_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("target/render-diffs")
}

/// A decoded picture, as 8-bit RGB.
struct Picture {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Picture {
    fn from_image(image: &egui::ColorImage) -> Self {
        let [width, height] = image.size;
        Self {
            width,
            height,
            rgb: image
                .pixels
                .iter()
                .flat_map(|p| [p.r(), p.g(), p.b()])
                .collect(),
        }
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info()?;
        let mut buffer = vec![0; reader.output_buffer_size().context("PNG too large")?];
        let info = reader.next_frame(&mut buffer)?;
        ensure!(
            info.bit_depth == png::BitDepth::Eight,
            "Only 8-bit PNGs are compared"
        );
        let samples = &buffer[..info.buffer_size()];
        let rgb = match info.color_type {
            png::ColorType::Rgb => samples.to_vec(),
            png::ColorType::Rgba => samples
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect(),
            other => bail!("Unexpected PNG colour type {other:?}"),
        };
        Ok(Self {
            width: info.width as usize,
            height: info.height as usize,
            rgb,
        })
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&self.rgb)?;
        Ok(bytes)
    }
}

/// Compares a rendered picture with the reference named `name` (a `.png`).
pub(super) fn check_image(name: &str, image: &egui::ColorImage) -> Result<()> {
    let picture = Picture::from_image(image);
    check(name, &picture.encode()?, |reference| {
        compare_pictures(&picture, &Picture::decode(reference)?)
    })
}

/// Compares an exported PNG file with the reference named `name`.
pub(super) fn check_png_file(name: &str, path: &Path) -> Result<()> {
    let bytes = std::fs::read(path)?;
    let picture = Picture::decode(&bytes)?;
    check(name, &bytes, |reference| {
        compare_pictures(&picture, &Picture::decode(reference)?)
    })
}

/// Compares an exported SVG file with the reference named `name`.
pub(super) fn check_svg_file(name: &str, path: &Path) -> Result<()> {
    let bytes = std::fs::read(path)?;
    check(name, &bytes, |reference| {
        Ok((reference != bytes.as_slice()).then(|| "its SVG text differs".to_owned()))
    })
}

/// Writes `bytes` where asked, then compares them with the reference with
/// `differs`, which says how they differ, if they do.
fn check(
    name: &str,
    bytes: &[u8],
    differs: impl FnOnce(&[u8]) -> Result<Option<String>>,
) -> Result<()> {
    if let Some(out) = std::env::var_os("REVIEW_OUT") {
        let out = PathBuf::from(out);
        std::fs::create_dir_all(&out)?;
        std::fs::write(out.join(name), bytes)?;
    }
    let reference = reference_dir().join(name);
    if std::env::var_os("RENDERS_WRITE").is_some() {
        std::fs::create_dir_all(reference_dir())?;
        std::fs::write(&reference, bytes)?;
        return Ok(());
    }
    let Ok(expected) = std::fs::read(&reference) else {
        bail!(
            "No reference render tests/renders/{name}: run the tests with RENDERS_WRITE=1 \
             to write it, and review it"
        );
    };
    if let Some(difference) = differs(&expected)? {
        std::fs::create_dir_all(diff_dir())?;
        std::fs::write(diff_dir().join(name), bytes)?;
        bail!(
            "{name} no longer matches tests/renders/{name}: {difference}. The new render is \
             in target/render-diffs/{name}; if the change is meant, run the tests with \
             RENDERS_WRITE=1 and review the pictures"
        );
    }
    Ok(())
}

fn compare_pictures(actual: &Picture, expected: &Picture) -> Result<Option<String>> {
    if (actual.width, actual.height) != (expected.width, expected.height) {
        return Ok(Some(format!(
            "it is {}×{} pixels, not {}×{}",
            actual.width, actual.height, expected.width, expected.height
        )));
    }
    let (mut pixels, mut largest) = (0usize, 0u8);
    let (actual, expected) = (
        actual.rgb.as_chunks::<3>().0,
        expected.rgb.as_chunks::<3>().0,
    );
    for (a, e) in actual.iter().zip(expected) {
        let difference = a
            .iter()
            .zip(e)
            .map(|(a, e)| a.abs_diff(*e))
            .max()
            .unwrap_or(0);
        if difference > 0 {
            pixels += 1;
            largest = largest.max(difference);
        }
    }
    Ok((pixels > 0)
        .then(|| format!("{pixels} pixels differ, by up to {largest} of 255 in a colour channel")))
}
