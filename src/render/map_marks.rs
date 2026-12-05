//! Maps: readings at their longitude and latitude, at true proportions,
//! as points, as each source's track, or as a grid of cells.
//!
//! Positions stay in degrees, so the axes tick in degrees. The map is drawn
//! in an equirectangular projection about its middle latitude: a degree of
//! longitude is cos(latitude) as long as a degree of latitude. That is
//! accurate to well under 1% across a city or a region, the scales maps of
//! monitoring sites and personal tracks have.
use super::{
    panel_painter::PanelPainter,
    plot_text,
    styled::{draw_marker, faded, opaque},
    union, Extent, Geometry, Marks, PreparedPlot, SeriesMark, Window, XAxis,
};
use crate::{
    line_plot::{MapPoint, SeriesData},
    map_overlay::{MapOverlay, Position},
    plot_view::{BarStatistic, MapMarks as Mode, PlotComponents},
    records,
    render::plot_marks::bar_value,
};
use anyhow::{anyhow, ensure, Context, Result};
use plotters::{
    prelude::*,
    style::text_anchor::{HPos, Pos, VPos},
};
use std::collections::BTreeMap;

/// Metres in a degree of latitude, and of longitude at the equator.
const METRES_PER_DEGREE_LAT: f64 = 110_574.0;
const METRES_PER_DEGREE_LON: f64 = 111_320.0;
/// About this many grid cells across the map's wider side, by default.
const DEFAULT_CELLS_ACROSS: f64 = 40.0;

/// A track's line between two readings, with the mean of their values.
pub(super) type Segment = ((f64, f64), (f64, f64), f64);

/// What a map series draws, in degrees: only its mode's marks are filled.
pub(super) struct MapMarks {
    /// Points as (longitude, latitude, value), with the highest values last,
    /// so they are drawn on top; NaN values first.
    pub points: Vec<(f64, f64, f64)>,
    /// Lines between each track's consecutive readings, with the mean of
    /// their two values.
    pub segments: Vec<Segment>,
    /// Cells as (west, south, east, north) with their value.
    pub cells: Vec<([f64; 4], f64)>,
}

fn readings(line: &super::PreparedSeries) -> &[MapPoint] {
    match &line.data {
        SeriesData::Map(points) => points,
        _ => &[],
    }
}

/// How much shorter a degree of longitude is than one of latitude, at the
/// middle of `latitudes`.
pub(super) fn longitude_scale((south, north): (f64, f64)) -> f64 {
    ((south + north) / 2.0).to_radians().cos().max(0.01)
}

/// The ranges widened, about their middles, so that the map keeps its true
/// proportions in a box of `pixels` (width, height).
pub(super) fn proportioned(
    (x, y): ((f64, f64), (f64, f64)),
    pixels: (i32, i32),
) -> ((f64, f64), (f64, f64)) {
    let (width, height) = (f64::from(pixels.0.max(1)), f64::from(pixels.1.max(1)));
    let scale = longitude_scale(y);
    // Ground distance per pixel along each axis, in degrees of latitude.
    let across = (x.1 - x.0) * scale / width;
    let up = (y.1 - y.0) / height;
    let widen = |(low, high): (f64, f64), factor: f64| {
        let middle = (low + high) / 2.0;
        let half = (high - low) / 2.0 * factor;
        (middle - half, middle + half)
    };
    if across > up && up > 0.0 {
        (x, widen(y, across / up))
    } else if up > across && across > 0.0 {
        (widen(x, up / across), y)
    } else {
        (x, y)
    }
}

/// The ground distance across `longitudes` at the middle of `latitudes`, in
/// metres.
pub(super) fn metres_across(longitudes: (f64, f64), latitudes: (f64, f64)) -> f64 {
    (longitudes.1 - longitudes.0) * METRES_PER_DEGREE_LON * longitude_scale(latitudes)
}

/// A round length no longer than `metres`: 1, 2 or 5 times a power of ten.
pub(super) fn round_length(metres: f64) -> f64 {
    if metres.is_nan() || metres <= 0.0 {
        return 0.0;
    }
    let power = 10f64.powf(metres.log10().floor());
    [5.0, 2.0, 1.0]
        .into_iter()
        .map(|step| step * power)
        .find(|length| *length <= metres)
        .unwrap_or(power)
}

/// `500 m`, `2 km`, `1.5 km`.
pub(super) fn length_label(metres: f64) -> String {
    if metres >= 1000.0 {
        let km = metres / 1000.0;
        if km.fract() == 0.0 {
            format!("{km} km")
        } else {
            format!("{km:.1} km")
        }
    } else {
        format!("{metres} m")
    }
}

/// A map's marks, with each series' extent, and the range of the colour
/// values when a colour column is set.
pub(super) fn geometry(plot: &PreparedPlot, components: &PlotComponents) -> Result<Geometry> {
    let series = &plot.series;
    let colored = !plot.general.color.is_empty();
    let lon = union(
        series
            .iter()
            .flat_map(|line| readings(line).iter().map(|point| (point.lon, point.lon))),
    );
    let lat = union(
        series
            .iter()
            .flat_map(|line| readings(line).iter().map(|point| (point.lat, point.lat))),
    );
    ensure!(
        lon.0 <= lon.1,
        "No readings with usable coordinates to map: check the longitude and latitude columns, \
         and leave out readings without a GPS fix"
    );
    let grid = (components.map_marks == Mode::Grid)
        .then(|| grid_size(components, lon, lat))
        .transpose()?;
    let mut marks = Vec::with_capacity(series.len());
    let mut extents = Vec::with_capacity(series.len());
    let mut range = (f64::INFINITY, f64::NEG_INFINITY);
    let mut include = |value: f64| {
        if value.is_finite() {
            range = (range.0.min(value), range.1.max(value));
        }
    };
    for line in series {
        records::check_cancelled()?;
        let points = readings(line);
        let x = union(points.iter().map(|point| (point.lon, point.lon)));
        let y = union(points.iter().map(|point| (point.lat, point.lat)));
        let mut drawn = MapMarks {
            points: Vec::new(),
            segments: Vec::new(),
            cells: Vec::new(),
        };
        match components.map_marks {
            Mode::Points => {
                drawn.points = points
                    .iter()
                    .map(|point| (point.lon, point.lat, point.value))
                    .collect();
                // Highest values on top; readings without a value beneath.
                drawn
                    .points
                    .sort_by(|a, b| match (a.2.is_nan(), b.2.is_nan()) {
                        (true, true) => std::cmp::Ordering::Equal,
                        (true, false) => std::cmp::Ordering::Less,
                        (false, true) => std::cmp::Ordering::Greater,
                        _ => a.2.total_cmp(&b.2),
                    });
                for point in &drawn.points {
                    include(point.2);
                }
            }
            Mode::Tracks => {
                drawn.segments = segments(points);
                for segment in &drawn.segments {
                    include(segment.2);
                }
            }
            Mode::Grid => {
                let (west, south, width, height) = grid.context("The grid has no size")?;
                drawn.cells = cells(points, (west, south, width, height), colored, components);
                for cell in &drawn.cells {
                    include(cell.1);
                }
            }
        }
        extents.push(fitted((x, y), &components.map_overlays));
        marks.push(Marks::Map(drawn));
    }
    let coloured = colored || components.map_marks == Mode::Grid;
    Ok(Geometry {
        cell_range: (coloured && range.0 <= range.1).then_some(range),
        ..Geometry::plain(XAxis::Numeric, marks, extents, false)
    })
}

/// A series' extent, grown to take in the overlays the map fits to.
fn fitted((x, y): Extent, overlays: &[MapOverlay]) -> Extent {
    overlays
        .iter()
        .filter(|overlay| overlay.fit)
        .filter_map(|overlay| overlay.shapes.bounds())
        .fold((x, y), |(x, y), [west, south, east, north]| {
            (
                (x.0.min(west), x.1.max(east)),
                (y.0.min(south), y.1.max(north)),
            )
        })
}

/// The part of a ring within the window (Sutherland–Hodgman), in degrees.
fn clip_ring(ring: &[Position], window: &Window) -> Vec<(f64, f64)> {
    let mut points: Vec<(f64, f64)> = ring.iter().map(|&[x, y]| (x, y)).collect();
    for (keep_low, edge, along_x) in [
        (true, window.x.0, true),
        (false, window.x.1, true),
        (true, window.y.0, false),
        (false, window.y.1, false),
    ] {
        if points.is_empty() {
            break;
        }
        let value = |point: (f64, f64)| if along_x { point.0 } else { point.1 };
        let inside = |point: (f64, f64)| {
            if keep_low {
                value(point) >= edge
            } else {
                value(point) <= edge
            }
        };
        let crossing = |a: (f64, f64), b: (f64, f64)| {
            let t = (edge - value(a)) / (value(b) - value(a));
            (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))
        };
        let mut clipped = Vec::with_capacity(points.len());
        for (index, &current) in points.iter().enumerate() {
            let previous = points[(index + points.len() - 1) % points.len()];
            match (inside(previous), inside(current)) {
                (true, true) => clipped.push(current),
                (true, false) => clipped.push(crossing(previous, current)),
                (false, true) => {
                    clipped.push(crossing(previous, current));
                    clipped.push(current);
                }
                (false, false) => {}
            }
        }
        points = clipped;
    }
    points
}

/// The grid's south-west corner and its cells' width and height, in
/// degrees, from the typed cell size in metres or about 40 cells across.
fn grid_size(
    components: &PlotComponents,
    lon: (f64, f64),
    lat: (f64, f64),
) -> Result<(f64, f64, f64, f64)> {
    let typed = components.map_cell.trim();
    let metres = if typed.is_empty() {
        let across = metres_across(lon, lat).max((lat.1 - lat.0) * METRES_PER_DEGREE_LAT);
        round_length(across / DEFAULT_CELLS_ACROSS).max(1.0)
    } else {
        typed
            .parse::<f64>()
            .ok()
            .filter(|metres| metres.is_finite() && *metres > 0.0)
            .context("Enter the grid's cell size in metres, as a number above zero")?
    };
    let height = metres / METRES_PER_DEGREE_LAT;
    let width = metres / (METRES_PER_DEGREE_LON * longitude_scale(lat));
    // At most a million cells, so a tiny size cannot exhaust memory.
    let cells = ((lon.1 - lon.0) / width + 1.0) * ((lat.1 - lat.0) / height + 1.0);
    ensure!(
        cells <= 1.0e6,
        "A grid of {metres} m cells would have {cells:.0} cells; choose larger cells"
    );
    Ok((lon.0, lat.0, width, height))
}

/// Each cell with readings, and its statistic: of the colour column's
/// values, or the number of readings without one.
fn cells(
    points: &[MapPoint],
    (west, south, width, height): (f64, f64, f64, f64),
    colored: bool,
    components: &PlotComponents,
) -> Vec<([f64; 4], f64)> {
    let mut by_cell = BTreeMap::<(i64, i64), Vec<f64>>::new();
    for point in points {
        if colored && point.value.is_nan() {
            continue;
        }
        let column = ((point.lon - west) / width).floor() as i64;
        let row = ((point.lat - south) / height).floor() as i64;
        by_cell
            .entry((column, row))
            .or_default()
            .push(if colored { point.value } else { 1.0 });
    }
    let statistic = if colored {
        components.cell_statistic
    } else {
        BarStatistic::Count
    };
    by_cell
        .into_iter()
        .filter_map(|((column, row), values)| {
            let value = bar_value(&values, statistic)?;
            let x = west + column as f64 * width;
            let y = south + row as f64 * height;
            value
                .is_finite()
                .then_some(([x, y, x + width, y + height], value))
        })
        .collect()
}

/// The lines between each track's consecutive readings in time order (in
/// table order without times), broken where a gap is more than five times
/// the track's usual (median) interval, so that a monitor switched off on
/// one street and on again on another is not joined across town.
fn segments(points: &[MapPoint]) -> Vec<Segment> {
    let mut tracks = BTreeMap::<u32, Vec<&MapPoint>>::new();
    for point in points {
        tracks.entry(point.track).or_default().push(point);
    }
    let mut segments = Vec::new();
    for track in tracks.values_mut() {
        if track.iter().all(|point| point.time.is_some()) {
            track.sort_by_key(|point| point.time);
        }
        let mut intervals: Vec<i64> = track
            .windows(2)
            .filter_map(|pair| Some(pair[1].time? - pair[0].time?))
            .filter(|&interval| interval > 0)
            .collect();
        let usual = (!intervals.is_empty()).then(|| {
            let middle = intervals.len() / 2;
            *intervals.select_nth_unstable(middle).1
        });
        for pair in track.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if let (Some(usual), Some(start), Some(end)) = (usual, a.time, b.time) {
                if end - start > 5 * usual {
                    continue;
                }
            }
            let value = match (a.value.is_nan(), b.value.is_nan()) {
                (false, false) => (a.value + b.value) / 2.0,
                (false, true) => a.value,
                (true, false) => b.value,
                (true, true) => f64::NAN,
            };
            segments.push(((a.lon, a.lat), (b.lon, b.lat), value));
        }
    }
    segments
}

/// The grey of readings with no colour value, on a map coloured by value.
const MISSING: RGBColor = RGBColor(150, 150, 150);

impl<DB: DrawingBackend> PanelPainter<'_, DB> {
    /// A map series' points, track lines or grid cells: in the colour of
    /// their value where the map is coloured by one, else in the series'.
    pub(super) fn map(&self, map: &MapMarks, mark: &SeriesMark) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            components,
            colormap,
            color_range,
            ..
        } = self;
        let draw_error = |error| anyhow!("{error}");
        let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
        let colored = |value: f64, opacity: f64| -> RGBAColor {
            match color_range {
                Some(_) if value.is_nan() => faded(opaque(MISSING), opacity * 0.6),
                Some((low, high)) => {
                    let [r, g, b] = colormap.color((value - low) / (high - low));
                    faded(opaque(RGBColor(r, g, b)), opacity)
                }
                None => mark.faded(opacity),
            }
        };
        let opacity = mark
            .opacity
            .unwrap_or(f64::from(components.marker_opacity) / 100.0);
        // One marker per screen position: the highest value's, which is
        // drawn last.
        let radius = px(mark.marker_size.unwrap_or(components.marker_size)).max(1);
        let mut seen = std::collections::HashSet::new();
        let mut shown = Vec::new();
        for (count, &(x, y, value)) in map.points.iter().enumerate().rev() {
            if count % 8192 == 0 {
                records::check_cancelled()?;
            }
            if window.contains((x, y)) && seen.insert(to_pixel(x, y)) {
                shown.push((to_pixel(x, y), value));
            }
        }
        for &(point, value) in shown.iter().rev() {
            draw_marker(area, point, radius, mark.marker, colored(value, opacity))?;
        }
        let width = (mark.width * pixel_scale).round().max(1.0) as u32;
        for (count, &(a, b, value)) in map.segments.iter().enumerate() {
            if count % 8192 == 0 {
                records::check_cancelled()?;
            }
            let Some((a, b)) = window.segment(a, b) else {
                continue;
            };
            let (a, b) = (to_pixel(a.0, a.1), to_pixel(b.0, b.1));
            if a != b {
                let color = colored(value, mark.opacity.unwrap_or(1.0));
                area.draw(&PathElement::new(vec![a, b], color.stroke_width(width)))
                    .map_err(draw_error)?;
            }
        }
        for (count, &([west, south, east, north], value)) in map.cells.iter().enumerate() {
            if count % 8192 == 0 {
                records::check_cancelled()?;
            }
            let Some([a, b]) = window.rectangle((west, north), (east, south)) else {
                continue;
            };
            let color = colored(value, mark.opacity.unwrap_or(0.85));
            area.draw(&Rectangle::new(
                [to_pixel(a.0, a.1), to_pixel(b.0, b.1)],
                color.filled(),
            ))
            .map_err(draw_error)?;
        }
        Ok(())
    }

    /// The overlays, beneath the readings: filled polygons, then outlines
    /// and lines, then points with their labels.
    pub(super) fn map_overlays(&self, overlays: &[MapOverlay]) -> Result<()> {
        let &Self {
            area,
            to_pixel,
            window,
            pixel_scale,
            value_font,
            ..
        } = self;
        let draw_error = |error| anyhow!("{error}");
        let px = |pixels: f64| (pixels * pixel_scale).round().max(1.0) as i32;
        let pixel = |(x, y): (f64, f64)| to_pixel(x, y);
        for overlay in overlays {
            records::check_cancelled()?;
            let [r, g, b] = overlay.color;
            let ink = RGBColor(r, g, b);
            let shapes = &overlay.shapes;
            if overlay.fill {
                for polygon in &shapes.polygons {
                    // The outer ring, closed, then each hole, closed, by a
                    // bridge from the ring's start and back along it: filled
                    // even-odd, the bridges cancel and the holes stay open.
                    let mut outline: Vec<(i32, i32)> = Vec::new();
                    for ring in polygon {
                        let clipped: Vec<(i32, i32)> =
                            clip_ring(ring, &window).into_iter().map(pixel).collect();
                        if clipped.len() < 3 {
                            continue;
                        }
                        let start = outline.first().copied();
                        outline.extend(&clipped);
                        outline.push(clipped[0]);
                        if let Some(start) = start {
                            outline.push(start);
                        }
                    }
                    if outline.len() >= 3 {
                        area.draw(&Polygon::new(outline, faded(opaque(ink), 0.22).filled()))
                            .map_err(draw_error)?;
                    }
                }
            }
            let rings = shapes.polygons.iter().flatten();
            let width = px(1.0) as u32;
            for (line, width) in rings
                .map(|ring| (ring, width))
                .chain(shapes.lines.iter().map(|line| (line, px(1.5) as u32)))
            {
                // Runs of visible segments, each drawn as one path.
                let mut run: Vec<(i32, i32)> = Vec::new();
                let flush = |run: &mut Vec<(i32, i32)>| {
                    let path = std::mem::take(run);
                    if path.len() >= 2 {
                        area.draw(&PathElement::new(path, ink.stroke_width(width)))
                            .map_err(draw_error)?;
                    }
                    Ok::<_, anyhow::Error>(())
                };
                for pair in line.windows(2) {
                    let (a, b) = ((pair[0][0], pair[0][1]), (pair[1][0], pair[1][1]));
                    match window.segment(a, b) {
                        Some((start, end)) => {
                            let (start, end) = (pixel(start), pixel(end));
                            if run.last() != Some(&start) {
                                flush(&mut run)?;
                                run.push(start);
                            }
                            if run.last() != Some(&end) {
                                run.push(end);
                            }
                        }
                        None => flush(&mut run)?,
                    }
                }
                flush(&mut run)?;
            }
            let radius = px(3.5);
            let text = TextStyle::from(value_font.clone())
                .color(&ink)
                .pos(Pos::new(HPos::Left, VPos::Center));
            for point in &shapes.points {
                let at = (point.at[0], point.at[1]);
                if !window.contains(at) {
                    continue;
                }
                let at = pixel(at);
                area.draw(&Circle::new(at, radius, ink.stroke_width(px(1.5) as u32)))
                    .map_err(draw_error)?;
                if let Some(label) = point.properties.get(&overlay.labels) {
                    plot_text::draw(area, label, &text, (at.0 + radius + px(3.0), at.1))
                        .map_err(draw_error)?;
                }
            }
        }
        Ok(())
    }

    /// A scale bar at the bottom left of the map, about a fifth of its
    /// width and a round length, and an arrow pointing north at the top
    /// right.
    pub(super) fn map_furniture(&self) -> Result<()> {
        let &Self {
            area,
            window,
            pixel_scale,
            foreground,
            background,
            value_font,
            x_pixels,
            y_pixels,
            ..
        } = self;
        let draw_error = |error| anyhow!("{error}");
        let px = |pixels: f64| (pixels * pixel_scale).round() as i32;
        let box_width = x_pixels.end - x_pixels.start;
        let across = metres_across(window.x, window.y);
        let length = round_length(across / 5.0);
        if box_width <= 0 || length <= 0.0 {
            return Ok(());
        }
        let bar = (length / across * f64::from(box_width)).round() as i32;
        let label = length_label(length);
        let (label_width, label_height) = plot_text::measure(value_font, &label)?;
        let inset = px(10.0);
        let thickness = px(4.0).max(2);
        let (left, bottom) = (x_pixels.start + inset, y_pixels.end - inset);
        let top = bottom - thickness - px(3.0) - label_height;
        // A pale backing keeps the bar legible over the marks.
        let halo = faded(opaque(background), 0.75);
        area.draw(&Rectangle::new(
            [
                (left - px(4.0), top - px(3.0)),
                (left + bar.max(label_width) + px(4.0), bottom + px(3.0)),
            ],
            halo.filled(),
        ))
        .map_err(draw_error)?;
        // Two halves, dark and light, as on printed maps.
        let half = bar / 2;
        let ink = opaque(foreground);
        area.draw(&Rectangle::new(
            [(left, bottom - thickness), (left + half, bottom)],
            ink.filled(),
        ))
        .map_err(draw_error)?;
        area.draw(&Rectangle::new(
            [(left, bottom - thickness), (left + bar, bottom)],
            ink.stroke_width(1),
        ))
        .map_err(draw_error)?;
        let text = TextStyle::from(value_font.clone())
            .color(&foreground)
            .pos(Pos::new(HPos::Left, VPos::Bottom));
        plot_text::draw(area, &label, &text, (left, bottom - thickness - px(3.0)))
            .map_err(draw_error)?;
        // The north arrow: a split arrowhead over an N.
        let size = px(14.0).max(6);
        let centre = x_pixels.end - inset - size / 2;
        let tip = y_pixels.start + inset;
        let base = tip + size;
        let notch = tip + size * 3 / 4;
        let (n_width, n_height) = plot_text::measure(value_font, "N")?;
        area.draw(&Rectangle::new(
            [
                (centre - size / 2 - px(3.0), tip - px(3.0)),
                (
                    centre + size / 2 + px(3.0).max(n_width / 2),
                    base + px(2.0) + n_height + px(2.0),
                ),
            ],
            halo.filled(),
        ))
        .map_err(draw_error)?;
        area.draw(&Polygon::new(
            vec![(centre, tip), (centre - size / 2, base), (centre, notch)],
            ink.filled(),
        ))
        .map_err(draw_error)?;
        area.draw(&PathElement::new(
            vec![
                (centre, tip),
                (centre + size / 2, base),
                (centre, notch),
                (centre, tip),
            ],
            ink.stroke_width(1),
        ))
        .map_err(draw_error)?;
        let text = TextStyle::from(value_font.clone())
            .color(&foreground)
            .pos(Pos::new(HPos::Center, VPos::Top));
        plot_text::draw(area, "N", &text, (centre, base + px(2.0))).map_err(draw_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(lon: f64, lat: f64, value: f64, minute: i64, track: u32) -> MapPoint {
        MapPoint {
            lon,
            lat,
            value,
            time: Some(minute * 60_000),
            track,
        }
    }

    #[test]
    fn maps_keep_true_proportions() {
        // At 60°, a degree of longitude is half a degree of latitude: 2° of
        // longitude are 1° of latitude across, so in a square box longitude
        // widens to 4° to match the 2° of latitude.
        let (x, y) = proportioned(((0.0, 2.0), (59.0, 61.0)), (100, 100));
        assert!(((x.1 - x.0) - 4.0).abs() < 1e-3, "{x:?}");
        assert_eq!(y, (59.0, 61.0));
        // Ground distance per pixel is now the same both ways.
        let across = (x.1 - x.0) * longitude_scale(y) / 100.0;
        let up = (y.1 - y.0) / 100.0;
        assert!((across - up).abs() < 1e-9);
    }

    #[test]
    fn scale_bars_have_round_lengths() {
        assert_eq!(round_length(730.0), 500.0);
        assert_eq!(round_length(2_400.0), 2_000.0);
        assert_eq!(round_length(1_000.0), 1_000.0);
        assert_eq!(round_length(0.0), 0.0);
        assert_eq!(length_label(500.0), "500 m");
        assert_eq!(length_label(2_000.0), "2 km");
        assert_eq!(length_label(1_500.0), "1.5 km");
        // A degree of longitude at the equator, and at 60°.
        assert!((metres_across((0.0, 1.0), (0.0, 0.0)) - 111_320.0).abs() < 1.0);
        assert!((metres_across((0.0, 1.0), (60.0, 60.0)) - 55_660.0).abs() < 1.0);
    }

    #[test]
    fn tracks_follow_time_and_break_at_long_gaps() {
        // One minute apart, out of order, then a 30-minute gap.
        let points = [
            point(0.002, 51.0, 3.0, 2, 0),
            point(0.000, 51.0, 1.0, 0, 0),
            point(0.001, 51.0, 2.0, 1, 0),
            point(0.010, 51.0, 9.0, 32, 0),
            point(0.011, 51.0, 9.0, 33, 0),
            // Another source is a track of its own.
            point(1.0, 52.0, 5.0, 0, 1),
            point(1.0, 52.1, f64::NAN, 1, 1),
        ];
        let found = segments(&points);
        assert_eq!(
            found,
            [
                ((0.000, 51.0), (0.001, 51.0), 1.5),
                ((0.001, 51.0), (0.002, 51.0), 2.5),
                ((0.010, 51.0), (0.011, 51.0), 9.0),
                ((1.0, 52.0), (1.0, 52.1), 5.0),
            ]
        );
    }

    #[test]
    fn grid_cells_hold_a_statistic_of_their_readings() {
        let components = PlotComponents {
            map_cell: "1000".into(),
            cell_statistic: BarStatistic::Mean,
            ..PlotComponents::default()
        };
        let lat = (51.0, 51.02);
        let lon = (0.0, 0.02);
        let size = grid_size(&components, lon, lat).unwrap();
        assert_eq!((size.0, size.1), (0.0, 51.0));
        assert!((size.3 * METRES_PER_DEGREE_LAT - 1000.0).abs() < 1e-6);
        let points = [
            point(0.0001, 51.0001, 2.0, 0, 0),
            point(0.0002, 51.0002, 4.0, 1, 0),
            point(0.0002, 51.0003, f64::NAN, 2, 0),
            point(0.0150, 51.0150, 10.0, 3, 0),
        ];
        let means = cells(&points, size, true, &components);
        assert_eq!(means.len(), 2);
        assert_eq!(means[0].1, 3.0);
        assert_eq!(means[1].1, 10.0);
        // Without a colour column, each cell counts its readings.
        let counts = cells(&points, size, false, &components);
        assert_eq!(counts[0].1, 3.0);
        // Cells too small for the map are refused.
        let tiny = PlotComponents {
            map_cell: "0.01".into(),
            ..components
        };
        assert!(grid_size(&tiny, lon, lat).is_err());
    }

    #[test]
    fn overlay_polygons_clip_to_the_map_and_can_fit_it() {
        let window = Window {
            x: (0.0, 1.0),
            y: (0.0, 1.0),
        };
        // A square over the map's right edge keeps its part inside.
        let clipped = clip_ring(
            &[
                [0.5, 0.25],
                [1.5, 0.25],
                [1.5, 0.75],
                [0.5, 0.75],
                [0.5, 0.25],
            ],
            &window,
        );
        assert!(clipped
            .iter()
            .all(|&(x, y)| (0.5..=1.0).contains(&x) && (0.25..=0.75).contains(&y)));
        assert!(clipped.contains(&(1.0, 0.25)) && clipped.contains(&(1.0, 0.75)));
        // Wholly outside, nothing.
        assert!(clip_ring(&[[2.0, 2.0], [3.0, 2.0], [3.0, 3.0]], &window).is_empty());
        // An overlay the map fits to widens the readings' extent.
        let mut overlay = crate::map_overlay::MapOverlay {
            file: "area.geojson".into(),
            color: [0, 0, 0],
            fill: false,
            labels: String::new(),
            fit: false,
            shapes: std::sync::Arc::new(
                crate::map_overlay::parse(
                    r#"{"type": "LineString", "coordinates": [[-1, 50], [2, 53]]}"#,
                )
                .unwrap(),
            ),
        };
        let readings = ((0.0, 1.0), (51.0, 52.0));
        assert_eq!(fitted(readings, std::slice::from_ref(&overlay)), readings);
        overlay.fit = true;
        assert_eq!(fitted(readings, &[overlay]), ((-1.0, 2.0), (50.0, 53.0)));
    }

    #[test]
    fn unusable_coordinates_are_left_out() {
        assert!(MapPoint::usable(-0.12, 51.5));
        assert!(!MapPoint::usable(0.0, 0.0));
        assert!(!MapPoint::usable(200.0, 10.0));
        assert!(!MapPoint::usable(10.0, -91.0));
        assert!(!MapPoint::usable(f64::NAN, 10.0));
    }
}
