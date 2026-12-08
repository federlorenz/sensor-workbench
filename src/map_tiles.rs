//! Map backgrounds fetched from a web map tile server: the tiles covering
//! the map's area, downloaded once when asked, stitched and kept in the view
//! like any background image.
//!
//! OpenStreetMap's tile servers are run by volunteers, and their usage
//! policy allows light use by applications that identify themselves and
//! credit the map, not bulk or offline downloading. So a fetch is only ever
//! a person's click, for the area on screen, of a few dozen tiles at most,
//! one at a time, with the app named in each request; nothing is prefetched
//! or kept beyond the stitched image.
use crate::map_background::MapBackground;
use anyhow::{bail, ensure, Context, Result};
use image::RgbaImage;
use std::{
    io::Read,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// The furthest north and south Web Mercator tiles reach.
const MAX_LATITUDE: f64 = 85.051_128_779_806_59;
/// Web Mercator's half width, in metres.
const HALF_WORLD: f64 = 20_037_508.342_789_244;
/// The largest tile a server may send, in bytes.
const MAX_TILE_BYTES: u64 = 4 << 20;

/// Where tiles come from, and how the map must credit them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileSource {
    /// The tiles' address, with `{z}`, `{x}` and `{y}` for the zoom level
    /// and the tile's column and row.
    pub url: String,
    /// The credit the source's terms ask for, drawn on the map.
    pub credit: String,
    pub max_zoom: u8,
    /// The most tiles one fetch may download.
    pub max_tiles: usize,
}

impl TileSource {
    /// OpenStreetMap's standard map, within its tile usage policy.
    pub fn openstreetmap() -> Self {
        Self {
            url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png".into(),
            credit: "© OpenStreetMap contributors".into(),
            max_zoom: 19,
            max_tiles: 36,
        }
    }

    /// A tile address typed by the person: a commercial service with their
    /// own key, or their institution's tile server.
    pub fn custom(url: &str, credit: &str) -> Result<Self> {
        let url = url.trim();
        ensure!(
            url.starts_with("https://") || url.starts_with("http://"),
            "The tile address must start with https:// or http://"
        );
        for part in ["{z}", "{x}", "{y}"] {
            ensure!(
                url.contains(part),
                "The tile address needs {{z}}, {{x}} and {{y}} where the zoom level, column and \
                 row go, as in https://example.org/tiles/{{z}}/{{x}}/{{y}}.png"
            );
        }
        Ok(Self {
            url: url.into(),
            credit: credit.trim().into(),
            max_zoom: 19,
            max_tiles: 64,
        })
    }

    /// The server's name, to say where the map's area is sent.
    pub fn host(&self) -> &str {
        let rest = self
            .url
            .split_once("://")
            .map_or(self.url.as_str(), |(_, rest)| rest);
        rest.split(['/', '?']).next().unwrap_or(rest)
    }

    fn tile_url(&self, zoom: u8, x: u32, y: u32) -> String {
        self.url
            .replace("{z}", &zoom.to_string())
            .replace("{x}", &x.to_string())
            .replace("{y}", &y.to_string())
    }
}

/// The tiles covering an area at one zoom level, and the area's position
/// in that level's pixels (256 to a tile).
#[derive(Clone, Debug, PartialEq)]
pub struct TilePlan {
    pub zoom: u8,
    pub columns: Range<u32>,
    pub rows: Range<u32>,
    /// West, north, east and south edges of the area, in the zoom level's
    /// pixels from the world's top left.
    pub pixels: [f64; 4],
}

impl TilePlan {
    pub fn tiles(&self) -> usize {
        self.columns.len() * self.rows.len()
    }
}

/// A longitude and latitude in a zoom level's pixels, 256 to a tile.
fn world_pixel(lon: f64, lat: f64, zoom: u8) -> (f64, f64) {
    let size = 256.0 * f64::from(1_u32 << zoom);
    let lat = lat.clamp(-MAX_LATITUDE, MAX_LATITUDE).to_radians();
    let x = (lon + 180.0) / 360.0 * size;
    let y = (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0 * size;
    (x, y)
}

/// The tiles for `area` (west, south, east, north, in degrees) shown about
/// `width` pixels wide: the most detailed level whose tiles are within the
/// source's limit and do not draw the area much wider than it is shown.
pub fn plan(area: [f64; 4], width: u32, source: &TileSource) -> Result<TilePlan> {
    let [west, south, east, north] = area;
    ensure!(
        area.iter().all(|edge| edge.is_finite()) && west < east && south < north,
        "The map has no area to fetch a background for"
    );
    ensure!(
        south < MAX_LATITUDE && north > -MAX_LATITUDE,
        "Web map tiles do not reach the poles"
    );
    let width = f64::from(width.max(64));
    let mut chosen = None;
    for zoom in 0..=source.max_zoom.min(22) {
        let (left, top) = world_pixel(west.max(-180.0), north, zoom);
        let (right, bottom) = world_pixel(east.min(180.0), south, zoom);
        let last = (1_u32 << zoom) - 1;
        let tile = |pixel: f64| ((pixel / 256.0).floor().max(0.0) as u32).min(last);
        let candidate = TilePlan {
            zoom,
            columns: tile(left)..tile(right) + 1,
            rows: tile(top)..tile(bottom) + 1,
            pixels: [left, top, right, bottom],
        };
        if candidate.tiles() > source.max_tiles {
            break;
        }
        let drawn = right - left;
        chosen = Some(candidate);
        // Detailed enough: this level draws the area at least as wide as
        // it is shown.
        if drawn >= width {
            break;
        }
    }
    chosen.with_context(|| {
        format!(
            "The map's area needs more than {} tiles even at the coarsest level",
            source.max_tiles
        )
    })
}

/// Downloads the tiles for `area`, one at a time, and stitches the part
/// covering the area into a background credited as the source asks.
/// `cancelled` stops it between tiles.
pub fn fetch(
    source: &TileSource,
    area: [f64; 4],
    width: u32,
    cancelled: &AtomicBool,
) -> Result<MapBackground> {
    let plan = plan(area, width, source)?;
    let agent = ureq::Agent::config_builder()
        .user_agent(format!(
            "SensorWorkbench/{} (+https://github.com/federlorenz/sensor-workbench)",
            env!("CARGO_PKG_VERSION")
        ))
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .new_agent();
    let mut tile_size = None;
    let mut tiles = Vec::with_capacity(plan.tiles());
    for row in plan.rows.clone() {
        for column in plan.columns.clone() {
            if cancelled.load(Ordering::Relaxed) {
                bail!("Fetching the map background was cancelled");
            }
            let url = source.tile_url(plan.zoom, column, row);
            let tile = download(&agent, &url, source)?;
            // Servers send 256-pixel tiles, or 512 for sharp screens: all
            // the same size.
            let size = *tile_size.get_or_insert(tile.width());
            ensure!(
                tile.width() == size && tile.height() == size,
                "The tile server sent tiles of different sizes"
            );
            tiles.push(((column, row), tile));
        }
    }
    let size = tile_size.context("No tiles were fetched")?;
    let scale = f64::from(size) / 256.0;
    // The stitched tiles, then the part covering the area.
    let mut stitched = RgbaImage::new(
        plan.columns.len() as u32 * size,
        plan.rows.len() as u32 * size,
    );
    for ((column, row), tile) in &tiles {
        image::imageops::replace(
            &mut stitched,
            tile,
            i64::from((column - plan.columns.start) * size),
            i64::from((row - plan.rows.start) * size),
        );
    }
    let origin = (
        f64::from(plan.columns.start) * 256.0,
        f64::from(plan.rows.start) * 256.0,
    );
    let [left, top, right, bottom] = plan.pixels;
    let crop = |pixel: f64, start: f64, limit: u32| {
        (((pixel - start) * scale).round().max(0.0) as u32).min(limit)
    };
    let x0 = crop(left, origin.0, stitched.width() - 1);
    let y0 = crop(top, origin.1, stitched.height() - 1);
    let x1 = crop(right, origin.0, stitched.width()).max(x0 + 1);
    let y1 = crop(bottom, origin.1, stitched.height()).max(y0 + 1);
    let image = image::imageops::crop_imm(&stitched, x0, y0, x1 - x0, y1 - y0).to_image();
    // The crop's edges back in Web Mercator metres.
    let world = 256.0 * f64::from(1_u32 << plan.zoom) * scale;
    let metres_x = |pixel: u32| f64::from(pixel) / world * 2.0 * HALF_WORLD - HALF_WORLD;
    let metres_y = |pixel: u32| HALF_WORLD - f64::from(pixel) / world * 2.0 * HALF_WORLD;
    let (offset_x, offset_y) = (
        (origin.0 * scale).round() as u32,
        (origin.1 * scale).round() as u32,
    );
    let edges = [
        metres_x(offset_x + x0),
        metres_y(offset_y + y1),
        metres_x(offset_x + x1),
        metres_y(offset_y + y0),
    ];
    MapBackground::from_web_mercator(
        &format!("{} tiles, zoom {}", source.host(), plan.zoom),
        image,
        edges,
        &source.credit,
    )
}

fn download(agent: &ureq::Agent, url: &str, source: &TileSource) -> Result<RgbaImage> {
    let response = agent.get(url).call().map_err(|error| match error {
        ureq::Error::StatusCode(403) => anyhow::anyhow!(
            "{} refused the tiles (403): it may limit or block this use, or need a key",
            source.host()
        ),
        ureq::Error::StatusCode(code) => {
            anyhow::anyhow!("{} answered {code} for a tile", source.host())
        }
        error => anyhow::anyhow!("Could not reach {}: {error}", source.host()),
    })?;
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(MAX_TILE_BYTES)
        .read_to_end(&mut bytes)
        .with_context(|| format!("Could not read a tile from {}", source.host()))?;
    Ok(image::load_from_memory(&bytes)
        .with_context(|| format!("{} sent a tile that is not an image", source.host()))?
        .into_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
    };

    #[test]
    fn tiles_are_numbered_as_web_maps_number_them() {
        // London at zoom 10 is tile 511, 340.
        let (x, y) = world_pixel(-0.12, 51.5, 10);
        assert_eq!(((x / 256.0) as u32, (y / 256.0) as u32), (511, 340));
        // The world's centre at zoom 1 is the corner of its four tiles.
        let (x, y) = world_pixel(0.0, 0.0, 1);
        assert!((x - 256.0).abs() < 1e-9 && (y - 256.0).abs() < 1e-9);
    }

    #[test]
    fn plans_choose_detail_within_the_tile_limit() -> Result<()> {
        let source = TileSource::openstreetmap();
        // A city district shown 800 pixels wide: detailed enough to draw it
        // at least that wide, within the limit.
        let district = [-0.15, 51.49, -0.09, 51.52];
        let chosen = plan(district, 800, &source)?;
        assert!(chosen.tiles() <= source.max_tiles);
        let drawn = chosen.pixels[2] - chosen.pixels[0];
        assert!(
            (800.0..1600.0).contains(&drawn),
            "{drawn} at zoom {}",
            chosen.zoom
        );
        // A country at the same width needs a coarser level.
        let country = plan([-8.0, 50.0, 2.0, 59.0], 800, &source)?;
        assert!(country.zoom < chosen.zoom);
        // A huge width is capped by the tile limit, not met.
        let capped = plan(district, 100_000, &source)?;
        assert!(capped.tiles() <= source.max_tiles);
        assert!(plan([1.0, 0.0, 0.0, 1.0], 800, &source).is_err());
        Ok(())
    }

    #[test]
    fn custom_sources_need_an_address_with_places_for_tiles() {
        assert!(TileSource::custom(
            "https://tiles.example.org/{z}/{x}/{y}.png?key=abc",
            "© Example"
        )
        .is_ok());
        assert!(TileSource::custom("tiles.example.org/{z}/{x}/{y}.png", "").is_err());
        assert!(TileSource::custom("https://tiles.example.org/{z}/{x}.png", "").is_err());
        let source =
            TileSource::custom("https://tiles.example.org:8080/a/{z}/{x}/{y}.png", "").unwrap();
        assert_eq!(source.host(), "tiles.example.org:8080");
        assert_eq!(TileSource::openstreetmap().host(), "tile.openstreetmap.org");
    }

    /// A tile server on this computer: each tile red in its west half if its
    /// column is even, else blue; it records the requests and their agents.
    fn serve_tiles() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut agent = String::new();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("user-agent:") {
                        agent = value.trim().to_owned();
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                seen.lock().unwrap().push(format!("{path} {agent}"));
                let parts: Vec<u32> = path
                    .trim_start_matches('/')
                    .trim_end_matches(".png")
                    .split('/')
                    .filter_map(|part| part.parse().ok())
                    .collect();
                let color = if parts.get(1).is_some_and(|x| x % 2 == 0) {
                    image::Rgba([220, 0, 0, 255])
                } else {
                    image::Rgba([0, 0, 220, 255])
                };
                let mut png = Vec::new();
                image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(256, 256, color))
                    .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                    .unwrap();
                let mut stream = stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    png.len()
                );
                let _ = stream.write_all(&png);
            }
        });
        (format!("http://{address}/{{z}}/{{x}}/{{y}}.png"), requests)
    }

    #[test]
    fn fetched_tiles_are_stitched_into_a_placed_credited_background() -> Result<()> {
        let (url, requests) = serve_tiles();
        let source = TileSource::custom(&url, "© Test tiles")?;
        let area = [-0.15, 51.49, -0.09, 51.52];
        let chosen = plan(area, 600, &source)?;
        let background = fetch(&source, area, 600, &AtomicBool::new(false))?;
        // One request per tile, each naming the app.
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), chosen.tiles());
        assert!(requests
            .iter()
            .all(|request| request.contains("sensorworkbench/")));
        // Placed over the area asked for, to within a pixel or so.
        assert!(background.placed());
        let span = area[2] - area[0];
        for (edge, asked) in background.bounds.iter().zip(area) {
            assert!(
                (edge - asked).abs() < span / 100.0,
                "{:?}",
                background.bounds
            );
        }
        assert_eq!(background.credit, "© Test tiles");
        assert!(background.file.contains("zoom"));
        // The tiles' colours stay in their columns: the west edge's colour
        // is that of the first column's tile.
        let pixels = background.image.pixels().unwrap();
        let west = pixels.get_pixel(0, pixels.height() / 2).0;
        let first_even = chosen.columns.start % 2 == 0;
        assert_eq!(west[0] > west[2], first_even);
        // Cancelled before the first tile, nothing is fetched.
        assert!(fetch(&source, area, 600, &AtomicBool::new(true)).is_err());
        Ok(())
    }
}
