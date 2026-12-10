//! Map backgrounds: a georeferenced image (an exported basemap, an aerial
//! photo, a site plan) drawn beneath a map's overlays and readings.
//!
//! The image is placed by its bounds in longitude and latitude, read from a
//! GeoTIFF's tags or a world file beside a PNG, JPEG or TIFF, or typed. Its
//! pixels are kept in the view, as a PNG, so that a saved view draws the
//! same after the file moves, like a joined table.
use anyhow::{bail, ensure, Context, Result};
use base64::Engine;
use image::{imageops::FilterType, DynamicImage, ImageReader, RgbaImage};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// The longest side an image keeps; larger images are scaled down.
pub const MAX_SIDE: u32 = 4096;
/// Images wider or taller than this are refused before they are decoded.
const MAX_DECODED_SIDE: u32 = 30_000;
/// Web Mercator's sphere radius, in metres, and the latitude where its
/// square world ends.
const MERCATOR_RADIUS: f64 = 6_378_137.0;
const MERCATOR_LIMIT: f64 = 20_037_508.342_789_244;

/// An image placed on the map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MapBackground {
    /// The file it was read from, for the record.
    pub file: String,
    /// West, south, east and north edges, in degrees.
    pub bounds: [f64; 4],
    /// How strongly it shows, in percent.
    pub opacity: u32,
    /// Fit the map to the image as well as to the readings.
    #[serde(default)]
    pub fit: bool,
    /// The credit the image's source asks for, drawn on the map, such as
    /// "© OpenStreetMap contributors".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub credit: String,
    pub image: Arc<BackgroundImage>,
}

// Bounds are checked finite where they are set.
impl Eq for MapBackground {}

/// An image's pixels, kept as PNG and decoded once when first drawn.
#[derive(Debug, Default)]
pub struct BackgroundImage {
    png: Vec<u8>,
    decoded: OnceLock<Option<Arc<RgbaImage>>>,
}

impl PartialEq for BackgroundImage {
    fn eq(&self, other: &Self) -> bool {
        self.png == other.png
    }
}

impl Serialize for BackgroundImage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(&self.png))
    }
}

impl schemars::JsonSchema for BackgroundImage {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "BackgroundImage".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "description": "A PNG image, base64-encoded."
        })
    }
}

impl<'de> Deserialize<'de> for BackgroundImage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let png = base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            png,
            decoded: OnceLock::new(),
        })
    }
}

impl BackgroundImage {
    fn new(image: &RgbaImage) -> Result<Self> {
        let mut png = Vec::new();
        DynamicImage::ImageRgba8(image.clone())
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .context("Could not keep the image")?;
        Ok(Self {
            png,
            decoded: OnceLock::from(Some(Arc::new(image.clone()))),
        })
    }

    /// The image's pixels, or None if what was kept cannot be read.
    pub fn pixels(&self) -> Option<Arc<RgbaImage>> {
        self.decoded
            .get_or_init(|| {
                image::load_from_memory_with_format(&self.png, image::ImageFormat::Png)
                    .ok()
                    .map(|image| Arc::new(image.into_rgba8()))
            })
            .clone()
    }

    /// The size of what the view keeps, in bytes.
    pub fn kept_bytes(&self) -> usize {
        self.png.len()
    }
}

/// How a file places its image.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Placement {
    /// Each pixel spans equal degrees of longitude and latitude.
    Degrees([f64; 4]),
    /// Web Mercator metres (EPSG:3857), as web map tiles and many exports
    /// are: rows are not evenly spaced in latitude.
    Mercator([f64; 4]),
}

impl MapBackground {
    /// Reads an image and its placement: a GeoTIFF's own, or a world file's
    /// beside it. Without either, the bounds are left for typing (zero).
    pub fn read(path: &Path) -> Result<Self> {
        let reader = ImageReader::open(path)
            .with_context(|| format!("Could not read {}", path.display()))?
            .with_guessed_format()
            .with_context(|| format!("Could not read {}", path.display()))?;
        let (width, height) = reader
            .into_dimensions()
            .with_context(|| format!("{} is not a PNG, JPEG or TIFF image", path.display()))?;
        ensure!(
            width <= MAX_DECODED_SIDE && height <= MAX_DECODED_SIDE,
            "The image is {width} × {height} pixels; crop or scale it below \
             {MAX_DECODED_SIDE} pixels a side first"
        );
        let placement = placement(path, (width, height))
            .with_context(|| format!("Could not place {} on the map", path.display()))?;
        let image = ImageReader::open(path)?
            .with_guessed_format()?
            .decode()
            .with_context(|| format!("Could not read {}", path.display()))?;
        Self::from_image(path, image, placement)
    }

    fn from_image(path: &Path, image: DynamicImage, placement: Option<Placement>) -> Result<Self> {
        let mut pixels = image.into_rgba8();
        let (width, height) = pixels.dimensions();
        if width.max(height) > MAX_SIDE {
            let scale = f64::from(MAX_SIDE) / f64::from(width.max(height));
            pixels = image::imageops::resize(
                &pixels,
                ((f64::from(width) * scale).round() as u32).max(1),
                ((f64::from(height) * scale).round() as u32).max(1),
                FilterType::Triangle,
            );
        }
        let bounds = match placement {
            None => [0.0; 4],
            Some(Placement::Degrees(bounds)) => bounds,
            Some(Placement::Mercator(metres)) => {
                let (unprojected, bounds) = from_mercator(&pixels, metres);
                pixels = unprojected;
                bounds
            }
        };
        Ok(Self {
            file: path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into(),
            ),
            bounds,
            opacity: 100,
            fit: false,
            credit: String::new(),
            image: Arc::new(BackgroundImage::new(&pixels)?),
        })
    }

    /// An image in Web Mercator with its edges in metres (west, south,
    /// east, north), such as stitched web map tiles, named `label` and
    /// credited with `credit`.
    pub fn from_web_mercator(
        label: &str,
        image: RgbaImage,
        edges: [f64; 4],
        credit: &str,
    ) -> Result<Self> {
        let placement = mercator(edges)?;
        let mut background = Self::from_image(
            Path::new(label),
            DynamicImage::ImageRgba8(image),
            Some(placement),
        )?;
        background.credit = credit.to_owned();
        Ok(background)
    }

    /// Whether the bounds place the image: finite, in range and the right
    /// way round.
    pub fn placed(&self) -> bool {
        let [west, south, east, north] = self.bounds;
        self.bounds.iter().all(|edge| edge.is_finite())
            && (-180.0..=180.0).contains(&west)
            && (-180.0..=180.0).contains(&east)
            && (-90.0..=90.0).contains(&south)
            && (-90.0..=90.0).contains(&north)
            && west < east
            && south < north
    }
}

/// Where a file's image goes: from GeoTIFF tags, else a world file.
fn placement(path: &Path, size: (u32, u32)) -> Result<Option<Placement>> {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(extension.as_str(), "tif" | "tiff") {
        if let Some(placement) = geotiff(path, size)? {
            return Ok(Some(placement));
        }
    }
    let Some(world) = world_file(path, &extension) else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(&world)
        .with_context(|| format!("Could not read {}", world.display()))?;
    let values: Vec<f64> = text
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()
        .filter(|values: &Vec<f64>| values.len() == 6)
        .with_context(|| format!("{} is not a world file of six numbers", world.display()))?;
    let [a, d, b, e, c, f] = values[..] else {
        unreachable!()
    };
    ensure!(
        d == 0.0 && b == 0.0,
        "The image is rotated in {}; export it north up",
        world.display()
    );
    // C and F are the centre of the top-left pixel; A and E a pixel's size.
    let west = c - a / 2.0;
    let north = f - e / 2.0;
    let edges = [
        west,
        north + e * f64::from(size.1),
        west + a * f64::from(size.0),
        north,
    ];
    let system = std::fs::read_to_string(path.with_extension("prj")).ok();
    classify(edges, system.as_deref()).map(Some)
}

/// The world file beside an image: `.pgw` for `.png`, `.jgw` for `.jpg`,
/// `.tfw` for `.tif`, the extension with a `w` added, or `.wld`.
fn world_file(path: &Path, extension: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    let mut chars = extension.chars();
    if let (Some(first), Some(last)) = (chars.next(), extension.chars().last()) {
        candidates.push(format!("{first}{last}w"));
    }
    candidates.push(format!("{extension}w"));
    candidates.push("wld".to_owned());
    candidates.into_iter().find_map(|candidate| {
        [candidate.clone(), candidate.to_ascii_uppercase()]
            .into_iter()
            .map(|extension| path.with_extension(extension))
            .find(|world| world.is_file())
    })
}

/// Whether edges are degrees or Web Mercator metres, by a `.prj` file's
/// coordinate system where there is one, else by their size.
fn classify(edges: [f64; 4], system: Option<&str>) -> Result<Placement> {
    let [west, south, east, north] = edges;
    ensure!(
        edges.iter().all(|edge| edge.is_finite()) && west < east && south < north,
        "The image's placement has no area"
    );
    let degrees = (-180.0..=180.0).contains(&west)
        && (-180.0..=180.0).contains(&east)
        && (-90.0..=90.0).contains(&south)
        && (-90.0..=90.0).contains(&north);
    if let Some(system) = system {
        let upper = system.to_ascii_uppercase();
        if upper.contains("PROJCS") || upper.contains("PROJCRS") {
            ensure!(
                upper.contains("MERCATOR")
                    && (upper.contains("3857")
                        || upper.contains("PSEUDO")
                        || upper.contains("WEB")),
                "The image is in a projected coordinate system other than Web Mercator; \
                 export it in WGS 84 (EPSG:4326) or Web Mercator (EPSG:3857)"
            );
            return mercator(edges);
        }
        ensure!(
            degrees,
            "The image's placement is not in longitude and latitude"
        );
        return Ok(Placement::Degrees(edges));
    }
    if degrees {
        return Ok(Placement::Degrees(edges));
    }
    mercator(edges)
}

fn mercator(edges: [f64; 4]) -> Result<Placement> {
    ensure!(
        edges
            .iter()
            .all(|edge| edge.abs() <= MERCATOR_LIMIT * 1.0001),
        "The image's placement is neither longitude and latitude nor Web Mercator \
         metres; export it in WGS 84 (EPSG:4326) or Web Mercator (EPSG:3857)"
    );
    Ok(Placement::Mercator(edges))
}

/// A GeoTIFF's placement, from its tie point and pixel scale (or its
/// transformation) and its model type; None for a plain TIFF.
fn geotiff(path: &Path, (width, height): (u32, u32)) -> Result<Option<Placement>> {
    use tiff::{decoder::Decoder, tags::Tag};
    let file = std::io::BufReader::new(
        std::fs::File::open(path).with_context(|| format!("Could not read {}", path.display()))?,
    );
    let mut decoder = Decoder::new(file).context("Could not read the TIFF's tags")?;
    let mut floats = |tag| -> Result<Option<Vec<f64>>> {
        Ok(match decoder.find_tag(tag)? {
            Some(value) => Some(value.into_f64_vec()?),
            None => None,
        })
    };
    let scale = floats(Tag::ModelPixelScaleTag)?;
    let tie = floats(Tag::ModelTiepointTag)?;
    let transform = floats(Tag::ModelTransformationTag)?;
    let keys: Vec<u16> = match decoder.find_tag(Tag::GeoKeyDirectoryTag)? {
        Some(value) => value.into_u16_vec()?,
        None => Vec::new(),
    };
    // The top-left corner and a pixel's size; Y grows downwards.
    let (left, top, step_x, step_y) = match (scale, tie, transform) {
        (Some(scale), Some(tie), _) if scale.len() >= 2 && tie.len() >= 6 => (
            tie[3] - tie[0] * scale[0],
            tie[4] + tie[1] * scale[1],
            scale[0],
            -scale[1],
        ),
        (_, _, Some(matrix)) if matrix.len() >= 8 => {
            ensure!(
                matrix[1] == 0.0 && matrix[4] == 0.0,
                "The GeoTIFF is rotated; export it north up"
            );
            (matrix[3], matrix[7], matrix[0], matrix[5])
        }
        _ => return Ok(None),
    };
    // GeoKeys: the model type, the raster type, and the coordinate system.
    let key = |id: u16| {
        keys.get(4..)
            .unwrap_or_default()
            .chunks(4)
            .find(|entry| entry.len() == 4 && entry[0] == id && entry[1] == 0)
            .map(|entry| entry[3])
    };
    // Point rasters tie the centre of a pixel, not its corner.
    let (left, top) = if key(1025) == Some(2) {
        (left - step_x / 2.0, top - step_y / 2.0)
    } else {
        (left, top)
    };
    let edges = [
        left,
        top + step_y * f64::from(height),
        left + step_x * f64::from(width),
        top,
    ];
    let edges = [
        edges[0].min(edges[2]),
        edges[1].min(edges[3]),
        edges[0].max(edges[2]),
        edges[1].max(edges[3]),
    ];
    match (key(1024), key(3072)) {
        // Projected: Web Mercator only.
        (Some(1), Some(3857 | 3785)) => mercator(edges).map(Some),
        (Some(1), code) => bail!(
            "The GeoTIFF is in a projected coordinate system ({}), not longitude and \
             latitude or Web Mercator; export it in WGS 84 (EPSG:4326) or Web Mercator \
             (EPSG:3857)",
            code.map_or_else(|| "user-defined".to_owned(), |code| format!("EPSG:{code}"))
        ),
        (Some(2), _) => classify(edges, Some("GEOGCS")).map(Some),
        _ => classify(edges, None).map(Some),
    }
}

/// An image in Web Mercator, resampled so that its rows are evenly spaced
/// in latitude, with its bounds in degrees.
fn from_mercator(
    pixels: &RgbaImage,
    [west, south, east, north]: [f64; 4],
) -> (RgbaImage, [f64; 4]) {
    let latitude = |y: f64| (y / MERCATOR_RADIUS).sinh().atan().to_degrees();
    let longitude = |x: f64| (x / MERCATOR_RADIUS).to_degrees();
    let bounds = [
        longitude(west),
        latitude(south),
        longitude(east),
        latitude(north),
    ];
    let (width, height) = pixels.dimensions();
    let mut out = RgbaImage::new(width, height);
    for row in 0..height {
        let lat = bounds[3] - (f64::from(row) + 0.5) / f64::from(height) * (bounds[3] - bounds[1]);
        let y = MERCATOR_RADIUS
            * (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
                .tan()
                .ln();
        // The source row, between rows' centres.
        let source = ((north - y) / (north - south) * f64::from(height) - 0.5)
            .clamp(0.0, f64::from(height - 1));
        let (above, share) = (source.floor() as u32, source.fract());
        let below = (above + 1).min(height - 1);
        for column in 0..width {
            let (a, b) = (
                pixels.get_pixel(column, above).0,
                pixels.get_pixel(column, below).0,
            );
            let mixed = std::array::from_fn(|channel| {
                (f64::from(a[channel]) * (1.0 - share) + f64::from(b[channel]) * share).round()
                    as u8
            });
            out.put_pixel(column, row, image::Rgba(mixed));
        }
    }
    (out, bounds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            if (x / 4 + y / 4) % 2 == 0 {
                image::Rgba([200, 30, 30, 255])
            } else {
                image::Rgba([30, 30, 200, 255])
            }
        })
    }

    #[test]
    fn world_files_place_images_in_degrees() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("plan.png");
        checker(40, 20).save(&path)?;
        // 0.001° pixels; the top-left pixel's centre at -0.1995, 51.5195.
        std::fs::write(
            temp.path().join("plan.pgw"),
            "0.001\n0\n0\n-0.001\n-0.1995\n51.5195\n",
        )?;
        let background = MapBackground::read(&path)?;
        let expected = [-0.2, 51.5, -0.16, 51.52];
        for (edge, expected) in background.bounds.iter().zip(expected) {
            assert!((edge - expected).abs() < 1e-9, "{:?}", background.bounds);
        }
        assert!(background.placed());
        assert_eq!(background.file, "plan.png");
        assert_eq!(background.image.pixels().unwrap().dimensions(), (40, 20));
        // Saved and read back, as in a saved view: the same pixels.
        let json = serde_json::to_string(&background)?;
        let back: MapBackground = serde_json::from_str(&json)?;
        assert_eq!(back, background);
        assert_eq!(*back.image.pixels().unwrap(), checker(40, 20));
        Ok(())
    }

    #[test]
    fn images_without_placement_wait_for_typed_bounds() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("photo.jpg");
        DynamicImage::ImageRgba8(checker(16, 16))
            .into_rgb8()
            .save(&path)?;
        let background = MapBackground::read(&path)?;
        assert_eq!(background.bounds, [0.0; 4]);
        assert!(!background.placed());
        Ok(())
    }

    #[test]
    fn large_images_are_scaled_down() -> Result<()> {
        let background = MapBackground::from_image(
            Path::new("big.png"),
            DynamicImage::ImageRgba8(checker(MAX_SIDE * 2, 100)),
            Some(Placement::Degrees([0.0, 0.0, 1.0, 1.0])),
        )?;
        assert_eq!(
            background.image.pixels().unwrap().dimensions(),
            (MAX_SIDE, 50)
        );
        Ok(())
    }

    #[test]
    fn mercator_images_are_resampled_to_even_latitudes() -> Result<()> {
        // Web Mercator from the equator to about 60°N: a row's latitude
        // spacing narrows towards the pole, so the band at 45° to 60° fills
        // fewer rows once unprojected than in Mercator.
        let to_y = |lat: f64| {
            MERCATOR_RADIUS
                * (std::f64::consts::FRAC_PI_4 + f64::to_radians(lat) / 2.0)
                    .tan()
                    .ln()
        };
        let (south, north) = (0.0, to_y(60.0));
        let height = 300;
        // Red above 45°N, blue below, in Mercator rows.
        let split = ((north - to_y(45.0)) / (north - south) * f64::from(height)).round() as u32;
        let image = RgbaImage::from_fn(10, height, |_, y| {
            if y < split {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        });
        let (unprojected, bounds) = from_mercator(&image, [0.0, south, 1_000_000.0, north]);
        assert!((bounds[3] - 60.0).abs() < 1e-9 && bounds[1].abs() < 1e-9);
        assert!((bounds[2] - 8.983_152_841).abs() < 1e-6, "{bounds:?}");
        let red = (0..height)
            .filter(|&y| unprojected.get_pixel(0, y).0[0] > 127)
            .count() as f64;
        // 15° of 60° is a quarter of the rows.
        assert!((red / f64::from(height) - 0.25).abs() < 0.01, "{red}");
        // In Mercator it filled a third: ln tan 67.5° / ln tan 75°.
        assert!((f64::from(split) / f64::from(height) - 0.331).abs() < 0.01);
        Ok(())
    }

    #[test]
    fn placements_are_classified_or_refused() {
        // Degrees, or Web Mercator by size when there is no .prj.
        assert!(matches!(
            classify([-1.0, 50.0, 1.0, 52.0], None),
            Ok(Placement::Degrees(_))
        ));
        assert!(matches!(
            classify([-20_000.0, 6_700_000.0, 10_000.0, 6_720_000.0], None),
            Ok(Placement::Mercator(_))
        ));
        // A .prj naming a national grid is refused.
        let grid = r#"PROJCS["OSGB 1936 / British National Grid",GEOGCS["OSGB 1936"],PROJECTION["Transverse_Mercator"]]"#;
        let refused = classify([500_000.0, 170_000.0, 540_000.0, 200_000.0], Some(grid));
        assert!(format!("{:#}", refused.unwrap_err()).contains("Web Mercator"));
        let web =
            r#"PROJCS["WGS 84 / Pseudo-Mercator",GEOGCS["WGS 84"],PROJECTION["Mercator_1SP"]]"#;
        assert!(matches!(
            classify([-20_000.0, 6_700_000.0, 10_000.0, 6_720_000.0], Some(web)),
            Ok(Placement::Mercator(_))
        ));
        // Metres too large for either.
        assert!(classify([0.0, 0.0, 9e7, 9e7], None).is_err());
        assert!(classify([1.0, 0.0, 0.0, 1.0], None).is_err());
    }

    #[test]
    fn geotiffs_carry_their_own_placement() -> Result<()> {
        use tiff::{
            encoder::{colortype::RGB8, TiffEncoder},
            tags::Tag,
        };
        let temp = tempfile::tempdir()?;
        let write = |name: &str, model: u16, system: (u16, u16)| -> Result<PathBuf> {
            let path = temp.path().join(name);
            let mut encoder = TiffEncoder::new(std::fs::File::create(&path)?)?;
            let mut image = encoder.new_image::<RGB8>(20, 10)?;
            let encoder = image.encoder();
            encoder.write_tag(Tag::ModelPixelScaleTag, &[0.01_f64, 0.01, 0.0][..])?;
            encoder.write_tag(
                Tag::ModelTiepointTag,
                &[0.0_f64, 0.0, 0.0, 36.7, -1.2, 0.0][..],
            )?;
            // Version 1.1.0, three keys: model type, raster type (area),
            // and the coordinate system.
            encoder.write_tag(
                Tag::GeoKeyDirectoryTag,
                &[
                    1_u16, 1, 0, 3, 1024, 0, 1, model, 1025, 0, 1, 1, system.0, 0, 1, system.1,
                ][..],
            )?;
            image.write_data(&vec![120_u8; 20 * 10 * 3])?;
            Ok(path)
        };
        let geographic = MapBackground::read(&write("nairobi.tif", 2, (2048, 4326))?)?;
        let expected = [36.7, -1.3, 36.9, -1.2];
        for (edge, expected) in geographic.bounds.iter().zip(expected) {
            assert!((edge - expected).abs() < 1e-9, "{:?}", geographic.bounds);
        }
        // A UTM GeoTIFF is refused, naming its system.
        let utm = MapBackground::read(&write("utm.tif", 1, (3072, 32737))?);
        assert!(format!("{:#}", utm.unwrap_err()).contains("EPSG:32737"));
        Ok(())
    }
}
