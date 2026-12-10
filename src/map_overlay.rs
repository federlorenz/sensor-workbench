//! Map overlays: boundaries, roads and sites from a GeoJSON file, drawn
//! beneath a map's readings.
//!
//! An overlay's shapes are kept in the view itself, like a joined table, so
//! a saved view draws the same on any computer and after the file moves.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, sync::Arc};

/// The most vertices an overlay keeps: past this, simplify the file first.
pub const MAX_VERTICES: usize = 250_000;

/// A longitude and latitude, in degrees.
pub type Position = [f64; 2];

/// A GeoJSON file's shapes, with how to draw them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MapOverlay {
    /// The file it was read from, for the record.
    pub file: String,
    /// The colour of its lines, outlines and points.
    pub color: [u8; 3],
    /// Fill polygons, translucently, as well as outlining them.
    #[serde(default)]
    pub fill: bool,
    /// The property that labels points; empty for none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub labels: String,
    /// Fit the map to this overlay as well as to the readings.
    #[serde(default)]
    pub fit: bool,
    pub shapes: Arc<OverlayShapes>,
}

// Shapes hold no NaN: reading a file refuses them.
impl Eq for MapOverlay {}

/// What an overlay draws, in degrees.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct OverlayShapes {
    /// Polygons, each an outer ring and any holes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub polygons: Vec<Vec<Vec<Position>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<Vec<Position>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<OverlayPoint>,
}

/// A point with its text properties, any of which can label it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct OverlayPoint {
    pub at: Position,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub properties: BTreeMap<String, String>,
}

impl OverlayShapes {
    /// The shapes' west, south, east and north bounds.
    pub fn bounds(&self) -> Option<[f64; 4]> {
        let mut bounds = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let positions = self
            .polygons
            .iter()
            .flatten()
            .flatten()
            .chain(self.lines.iter().flatten())
            .chain(self.points.iter().map(|point| &point.at));
        for &[lon, lat] in positions {
            bounds = [
                bounds[0].min(lon),
                bounds[1].min(lat),
                bounds[2].max(lon),
                bounds[3].max(lat),
            ];
        }
        (bounds[0] <= bounds[2]).then_some(bounds)
    }

    /// The names of the points' properties, for choosing labels.
    pub fn point_properties(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .points
            .iter()
            .flat_map(|point| point.properties.keys().cloned())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn vertices(&self) -> usize {
        self.polygons.iter().flatten().map(Vec::len).sum::<usize>()
            + self.lines.iter().map(Vec::len).sum::<usize>()
            + self.points.len()
    }
}

impl MapOverlay {
    /// Reads a GeoJSON file, with a grey outline and points labelled by
    /// their name where they have one.
    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Could not read {}", path.display()))?;
        let shapes = parse(&text).with_context(|| format!("Could not read {}", path.display()))?;
        let labels = shapes
            .point_properties()
            .into_iter()
            .find(|name| name.eq_ignore_ascii_case("name"))
            .unwrap_or_default();
        Ok(Self {
            file: path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into(),
            ),
            color: [90, 90, 90],
            fill: false,
            labels,
            fit: false,
            shapes: Arc::new(shapes),
        })
    }
}

/// The shapes of a GeoJSON document: a feature collection, a feature or a
/// bare geometry.
pub fn parse(text: &str) -> Result<OverlayShapes> {
    let document: Value = serde_json::from_str(text).context("This is not a JSON file")?;
    check_crs(&document)?;
    let mut shapes = OverlayShapes::default();
    add_object(&mut shapes, &document, &BTreeMap::new())?;
    ensure!(
        shapes.vertices() > 0,
        "The file has no shapes: GeoJSON points, lines or polygons were expected"
    );
    ensure!(
        shapes.vertices() <= MAX_VERTICES,
        "The file has {} vertices, more than the {MAX_VERTICES} a map overlay keeps; \
         simplify it first, for example with mapshaper",
        shapes.vertices()
    );
    Ok(shapes)
}

/// GeoJSON is in longitude and latitude (WGS 84). Older files can name
/// another coordinate system, which a map cannot draw.
fn check_crs(document: &Value) -> Result<()> {
    let Some(name) = document
        .pointer("/crs/properties/name")
        .and_then(Value::as_str)
    else {
        return Ok(());
    };
    let geographic = [
        "CRS84",
        "EPSG::4326",
        "EPSG:4326",
        "EPSG::4269",
        "EPSG:4269",
    ];
    ensure!(
        geographic.iter().any(|known| name.ends_with(known)),
        "The file's coordinates are in {name}, not longitude and latitude; \
         reproject it to WGS 84 (EPSG:4326), for example with QGIS or ogr2ogr"
    );
    Ok(())
}

fn add_object(
    shapes: &mut OverlayShapes,
    object: &Value,
    properties: &BTreeMap<String, String>,
) -> Result<()> {
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .context("A GeoJSON object has no type")?;
    let coordinates = || {
        object
            .get("coordinates")
            .with_context(|| format!("A {kind} has no coordinates"))
    };
    match kind {
        "FeatureCollection" => {
            for feature in object
                .get("features")
                .and_then(Value::as_array)
                .context("A FeatureCollection has no features")?
            {
                add_object(shapes, feature, properties)?;
            }
        }
        "Feature" => {
            let properties = text_properties(object.get("properties"));
            // A feature without a geometry has nothing to draw.
            if let Some(geometry) = object
                .get("geometry")
                .filter(|geometry| !geometry.is_null())
            {
                add_object(shapes, geometry, &properties)?;
            }
        }
        "GeometryCollection" => {
            for geometry in object
                .get("geometries")
                .and_then(Value::as_array)
                .context("A GeometryCollection has no geometries")?
            {
                add_object(shapes, geometry, properties)?;
            }
        }
        "Point" => shapes.points.push(OverlayPoint {
            at: position(coordinates()?)?,
            properties: properties.clone(),
        }),
        "MultiPoint" => {
            for at in array(coordinates()?)? {
                shapes.points.push(OverlayPoint {
                    at: position(at)?,
                    properties: properties.clone(),
                });
            }
        }
        "LineString" => shapes.lines.push(line(coordinates()?)?),
        "MultiLineString" => {
            for part in array(coordinates()?)? {
                shapes.lines.push(line(part)?);
            }
        }
        "Polygon" => shapes.polygons.push(polygon(coordinates()?)?),
        "MultiPolygon" => {
            for part in array(coordinates()?)? {
                shapes.polygons.push(polygon(part)?);
            }
        }
        other => bail!("{other} is not a GeoJSON type"),
    }
    Ok(())
}

/// A feature's properties as text: strings as they are, numbers and
/// booleans written out.
fn text_properties(properties: Option<&Value>) -> BTreeMap<String, String> {
    let Some(Value::Object(properties)) = properties else {
        return BTreeMap::new();
    };
    properties
        .iter()
        .filter_map(|(name, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => return None,
            };
            Some((name.clone(), text))
        })
        .collect()
}

fn array(value: &Value) -> Result<&Vec<Value>> {
    value
        .as_array()
        .context("GeoJSON coordinates must be arrays")
}

/// A position, rounded to a millionth of a degree (about 10 cm), which
/// keeps saved views small.
fn position(value: &Value) -> Result<Position> {
    let values = array(value)?;
    let number = |index: usize| {
        values
            .get(index)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .context("A GeoJSON position needs a longitude and a latitude")
    };
    let (lon, lat) = (number(0)?, number(1)?);
    ensure!(
        (-180.0..=180.0).contains(&lon) && (-90.0..=90.0).contains(&lat),
        "A position ({lon}, {lat}) is not a longitude and latitude in degrees; \
         reproject the file to WGS 84 (EPSG:4326), for example with QGIS or ogr2ogr"
    );
    let round = |degrees: f64| (degrees * 1e6).round() / 1e6;
    Ok([round(lon), round(lat)])
}

fn line(value: &Value) -> Result<Vec<Position>> {
    array(value)?.iter().map(position).collect()
}

/// A polygon's rings, wound as GeoJSON asks, which older files do not
/// always follow: the outer ring counter-clockwise, holes clockwise. Then
/// holes stay open under either fill rule, in PNG and SVG alike.
fn polygon(value: &Value) -> Result<Vec<Vec<Position>>> {
    let mut rings: Vec<Vec<Position>> = array(value)?.iter().map(line).collect::<Result<_>>()?;
    for (index, ring) in rings.iter_mut().enumerate() {
        let counter_clockwise = signed_area(ring) > 0.0;
        if counter_clockwise != (index == 0) {
            ring.reverse();
        }
    }
    Ok(rings)
}

/// Twice a ring's area, positive when it runs counter-clockwise.
fn signed_area(ring: &[Position]) -> f64 {
    ring.windows(2)
        .map(|pair| pair[0][0] * pair[1][1] - pair[1][0] * pair[0][1])
        .sum::<f64>()
        + match (ring.last(), ring.first()) {
            (Some(last), Some(first)) => last[0] * first[1] - first[0] * last[1],
            _ => 0.0,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlays_read_features_of_every_geometry() -> Result<()> {
        let shapes = parse(
            r#"{
                "type": "FeatureCollection",
                "features": [
                    {"type": "Feature", "properties": {"name": "Site A", "id": 3},
                     "geometry": {"type": "Point", "coordinates": [-0.1, 51.5, 12.0]}},
                    {"type": "Feature", "properties": null,
                     "geometry": {"type": "LineString", "coordinates": [[-0.1, 51.5], [-0.2, 51.6]]}},
                    {"type": "Feature", "properties": {},
                     "geometry": {"type": "MultiPolygon", "coordinates": [
                        [[[0, 0], [1, 0], [1, 1], [0, 0]], [[0.2, 0.1], [0.5, 0.1], [0.5, 0.4], [0.2, 0.1]]],
                        [[[2, 2], [3, 2], [3, 3], [2, 2]]]
                     ]}},
                    {"type": "Feature", "properties": {}, "geometry": null},
                    {"type": "Feature", "properties": {"name": "B"},
                     "geometry": {"type": "GeometryCollection", "geometries": [
                        {"type": "MultiPoint", "coordinates": [[1.1234567891, 2]]},
                        {"type": "MultiLineString", "coordinates": [[[1, 1], [2, 2]]]}
                     ]}}
                ]
            }"#,
        )?;
        assert_eq!(shapes.points.len(), 2);
        assert_eq!(shapes.points[0].at, [-0.1, 51.5]);
        assert_eq!(shapes.points[0].properties["id"], "3");
        assert_eq!(shapes.points[1].at, [1.123457, 2.0]);
        assert_eq!(shapes.points[1].properties["name"], "B");
        assert_eq!(shapes.lines.len(), 2);
        assert_eq!(shapes.polygons.len(), 2);
        assert_eq!(shapes.polygons[0].len(), 2, "the outer ring and a hole");
        // Both written counter-clockwise; the hole is turned clockwise.
        assert!(signed_area(&shapes.polygons[0][0]) > 0.0);
        assert!(signed_area(&shapes.polygons[0][1]) < 0.0);
        assert_eq!(shapes.polygons[0][1][1], [0.5, 0.4]);
        assert_eq!(shapes.bounds(), Some([-0.2, 0.0, 3.0, 51.6]));
        assert_eq!(shapes.point_properties(), ["id", "name"]);
        // A bare geometry is a document too.
        let bare =
            parse(r#"{"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [0, 1], [0, 0]]]}"#)?;
        assert_eq!(bare.polygons.len(), 1);
        Ok(())
    }

    #[test]
    fn overlays_refuse_projected_and_empty_files() {
        // British National Grid metres, named.
        let named = parse(
            r#"{"type": "FeatureCollection",
                "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::27700"}},
                "features": []}"#,
        );
        assert!(format!("{:#}", named.unwrap_err()).contains("EPSG::27700"));
        // Or only out of range.
        let metres = parse(r#"{"type": "Point", "coordinates": [530000, 180000]}"#);
        assert!(format!("{:#}", metres.unwrap_err()).contains("reproject"));
        // CRS84, the GeoJSON default, is fine.
        assert!(parse(
            r#"{"type": "Point", "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:OGC:1.3:CRS84"}},
                "coordinates": [0, 51]}"#
        )
        .is_ok());
        assert!(parse(r#"{"type": "FeatureCollection", "features": []}"#).is_err());
        assert!(parse(r#"{"type": "Circle", "coordinates": [0, 0]}"#).is_err());
        assert!(parse("not json").is_err());
    }

    #[test]
    fn overlays_read_from_files_label_points_by_name() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("sites.geojson");
        std::fs::write(
            &path,
            r#"{"type": "Feature", "properties": {"Name": "School"},
                "geometry": {"type": "Point", "coordinates": [36.8, -1.3]}}"#,
        )?;
        let overlay = MapOverlay::read(&path)?;
        assert_eq!(overlay.file, "sites.geojson");
        assert_eq!(overlay.labels, "Name");
        // Saved and read back, as in a saved view.
        let json = serde_json::to_string(&overlay)?;
        assert_eq!(serde_json::from_str::<MapOverlay>(&json)?, overlay);
        Ok(())
    }
}
