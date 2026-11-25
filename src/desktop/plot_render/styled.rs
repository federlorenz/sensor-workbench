//! Drawing with a plot's style: its fonts, colours, line widths and dashes,
//! each falling back to the automatic look when the style leaves it unset.
use crate::desktop::plot_fonts;
use anyhow::{anyhow, Result};
use plotters::{coord::Shift, prelude::*};
use sensor_workbench::{
    plot_style::{Color as StyleColor, Dash, LineLook, Marker, PointLook, TextLook},
    plot_view::PlotFont,
};

/// A resolved line: what a style's settings, or the automatic look, give.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::desktop) struct Stroke {
    pub color: RGBAColor,
    /// In reference pixels.
    pub width: f64,
    pub dash: Dash,
}

impl Stroke {
    pub fn new(color: RGBAColor, width: f64) -> Self {
        Self {
            color,
            width,
            dash: Dash::Solid,
        }
    }

    /// The first setting of each kind among `looks`, most particular first,
    /// or this stroke's.
    pub fn styled(self, looks: &[&LineLook]) -> Self {
        Self {
            color: looks
                .iter()
                .find_map(|look| look.color)
                .map_or(self.color, rgba),
            width: looks
                .iter()
                .find_map(|look| look.width)
                .map_or(self.width, |width| width.pixels()),
            dash: looks.iter().find_map(|look| look.dash).unwrap_or(self.dash),
        }
    }

    /// The width in backend pixels, at least one.
    pub fn pixels(&self, pixel_scale: f64) -> u32 {
        (self.width * pixel_scale).round().max(1.0) as u32
    }

    pub fn shape(&self, pixel_scale: f64) -> ShapeStyle {
        self.color.stroke_width(self.pixels(pixel_scale))
    }

    /// Draw a line through `points` in this stroke.
    pub fn draw<DB: DrawingBackend>(
        &self,
        area: &DrawingArea<DB, Shift>,
        points: &[(i32, i32)],
        pixel_scale: f64,
    ) -> Result<()> {
        draw_polyline(area, points, self.shape(pixel_scale), self.dash)
    }

    /// Draw the outline of the box from `start` to `end` in this stroke.
    pub fn draw_box<DB: DrawingBackend>(
        &self,
        area: &DrawingArea<DB, Shift>,
        (start, end): ((i32, i32), (i32, i32)),
        pixel_scale: f64,
    ) -> Result<()> {
        if self.dash == Dash::Solid {
            return area
                .draw(&Rectangle::new([start, end], self.shape(pixel_scale)))
                .map_err(|error| anyhow!("{error}"));
        }
        self.draw(
            area,
            &[start, (end.0, start.1), end, (start.0, end.1), start],
            pixel_scale,
        )
    }
}

/// How a legend entry shows its series: its colour, its line's width and
/// dash, its marker, and the outline of a filled patch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::desktop) struct Swatch {
    pub color: RGBAColor,
    /// In reference pixels.
    pub width: f64,
    pub dash: Dash,
    pub marker: Marker,
    pub outline: Option<Stroke>,
}

/// Draw a marker of `radius` centred on `point`. The shapes other than the
/// circle are sized to look about as heavy as it.
pub(in crate::desktop) fn draw_marker<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    (x, y): (i32, i32),
    radius: i32,
    marker: Marker,
    color: RGBAColor,
) -> Result<()> {
    let r = f64::from(radius);
    let at = |scale: f64| (r * scale).round() as i32;
    let fill = color.filled();
    match marker {
        Marker::Circle => area.draw(&Circle::new((x, y), radius, fill)),
        Marker::Square => {
            // The square of the circle's area.
            let half = at(0.886);
            area.draw(&Rectangle::new(
                [(x - half, y - half), (x + half, y + half)],
                fill,
            ))
        }
        Marker::Triangle => {
            let corner = |degrees: f64| {
                let angle = degrees.to_radians();
                (
                    x + (1.3 * r * angle.cos()).round() as i32,
                    y + (1.3 * r * angle.sin()).round() as i32,
                )
            };
            area.draw(&Polygon::new(
                vec![corner(-90.0), corner(30.0), corner(150.0)],
                fill,
            ))
        }
        Marker::Diamond => {
            let reach = at(1.25);
            area.draw(&Polygon::new(
                vec![
                    (x, y - reach),
                    (x + reach, y),
                    (x, y + reach),
                    (x - reach, y),
                ],
                fill,
            ))
        }
        Marker::Cross | Marker::Plus => {
            let stroke = color.stroke_width((r / 2.5).round().max(1.0) as u32);
            let (a, b) = if marker == Marker::Plus {
                let reach = at(1.1);
                (
                    [(x - reach, y), (x + reach, y)],
                    [(x, y - reach), (x, y + reach)],
                )
            } else {
                let reach = at(0.8);
                (
                    [(x - reach, y - reach), (x + reach, y + reach)],
                    [(x - reach, y + reach), (x + reach, y - reach)],
                )
            };
            area.draw(&PathElement::new(a, stroke))
                .and_then(|()| area.draw(&PathElement::new(b, stroke)))
        }
    }
    .map_err(|error| anyhow!("{error}"))
}

/// Draw a marker's outline of `radius` centred on `point`.
fn draw_marker_outline<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    (x, y): (i32, i32),
    radius: i32,
    marker: Marker,
    style: ShapeStyle,
) -> Result<()> {
    let r = f64::from(radius);
    let at = |scale: f64| (r * scale).round() as i32;
    let outline = |points: Vec<(i32, i32)>| {
        let mut closed = points.clone();
        closed.push(points[0]);
        area.draw(&PathElement::new(closed, style))
    };
    match marker {
        Marker::Circle => area.draw(&Circle::new((x, y), radius, style)),
        Marker::Square => {
            let half = at(0.886);
            outline(vec![
                (x - half, y - half),
                (x + half, y - half),
                (x + half, y + half),
                (x - half, y + half),
            ])
        }
        Marker::Triangle => {
            let corner = |degrees: f64| {
                let angle = f64::to_radians(degrees);
                (
                    x + (1.3 * r * angle.cos()).round() as i32,
                    y + (1.3 * r * angle.sin()).round() as i32,
                )
            };
            outline(vec![corner(-90.0), corner(30.0), corner(150.0)])
        }
        Marker::Diamond => {
            let reach = at(1.25);
            outline(vec![
                (x, y - reach),
                (x + reach, y),
                (x, y + reach),
                (x - reach, y),
            ])
        }
        Marker::Cross | Marker::Plus => {
            return draw_marker(area, (x, y), radius, marker, style.color);
        }
    }
    .map_err(|error| anyhow!("{error}"))
}

/// Draw a marker that is not a series' own, such as an outlier: filled, then
/// outlined in its edge colour. `automatic` is its edge colour and fill when
/// the look leaves them unset; a transparent fill leaves it hollow.
pub(in crate::desktop) fn draw_point<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    point: (i32, i32),
    look: &PointLook,
    automatic: (RGBAColor, Option<RGBAColor>),
    pixel_scale: f64,
) -> Result<()> {
    let radius = (f64::from(look.size.unwrap_or(3)) * pixel_scale)
        .round()
        .max(1.0) as i32;
    let marker = look.marker.unwrap_or_default();
    let edge = look.color.map_or(automatic.0, rgba);
    let fill = look.fill.map(rgba).or(automatic.1);
    if let Some(fill) = fill.filter(|fill| fill.3 > 0.0) {
        draw_marker(area, point, radius, marker, fill)?;
    }
    let hairline = pixel_scale.round().max(1.0) as u32;
    draw_marker_outline(area, point, radius, marker, edge.stroke_width(hairline))
}

/// Black on light colours and white on dark, for text on `color`.
pub(in crate::desktop) fn contrast(color: RGBAColor) -> RGBAColor {
    let RGBAColor(r, g, b, _) = color;
    let luminance = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
    opaque(if luminance < 128_000 { WHITE } else { BLACK })
}

/// The legend's text colour: its own or all text's, or else the one that
/// reads on its fill.
pub(in crate::desktop) fn legend_text(
    style: &sensor_workbench::plot_style::PlotStyle,
    fill: RGBAColor,
) -> RGBAColor {
    style
        .legend
        .entries
        .color
        .or(style.text.color)
        .map_or_else(|| contrast(fill), rgba)
}

pub(in crate::desktop) fn rgba(color: StyleColor) -> RGBAColor {
    let [r, g, b] = color.rgb;
    RGBAColor(r, g, b, color.opacity())
}

pub(in crate::desktop) fn opaque(color: RGBColor) -> RGBAColor {
    RGBAColor(color.0, color.1, color.2, 1.0)
}

/// A colour faded towards transparent, as Plotters' `mix` does.
pub(in crate::desktop) fn faded(color: RGBAColor, opacity: f64) -> RGBAColor {
    RGBAColor(color.0, color.1, color.2, color.3 * opacity)
}

/// Fonts and text colours: each piece of text's own settings, then those of
/// all text, then the automatic ones.
#[derive(Clone, Copy)]
pub(in crate::desktop) struct TextStyles {
    pub font: PlotFont,
    pub color: RGBAColor,
    pub pixel_scale: f64,
}

impl TextStyles {
    /// The font, at the text's size or `size`, and its colour.
    pub fn resolve(&self, look: &TextLook, size: u32) -> Result<(FontDesc<'static>, RGBAColor)> {
        let (family, style) =
            plot_fonts::render_face(look.font.unwrap_or(self.font), look.bold, look.italic)?;
        let pixels = f64::from(look.size.unwrap_or(size)) * self.pixel_scale;
        let font = (family, pixels.round(), style).into_font();
        Ok((font, look.color.map_or(self.color, rgba)))
    }

    /// The text's size in reference pixels, or `size`.
    pub fn size(look: &TextLook, size: u32) -> u32 {
        look.size.unwrap_or(size)
    }
}

/// Draw a line through `points`, solid or in a dash pattern that runs on
/// across the corners, scaled to the line's width.
pub(in crate::desktop) fn draw_polyline<DB: DrawingBackend>(
    area: &DrawingArea<DB, Shift>,
    points: &[(i32, i32)],
    style: ShapeStyle,
    dash: Dash,
) -> Result<()> {
    let draw_error = |error| anyhow!("{error}");
    let pattern = dash.pattern();
    if points.len() < 2 {
        return Ok(());
    }
    if pattern.is_empty() {
        return area
            .draw(&PathElement::new(points.to_vec(), style))
            .map_err(draw_error);
    }
    let width = f64::from(style.stroke_width.max(1));
    let lengths: Vec<f64> = pattern.iter().map(|ems| ems * width).collect();
    // Where in the pattern the next segment starts, and how far into it.
    let (mut part, mut into) = (0, 0.0);
    let mut dash_points: Vec<(i32, i32)> = Vec::new();
    for pair in points.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let (dx, dy) = (f64::from(to.0 - from.0), f64::from(to.1 - from.1));
        let length = dx.hypot(dy);
        if length == 0.0 {
            continue;
        }
        let at = |distance: f64| {
            let t = distance / length;
            (
                from.0 + (dx * t).round() as i32,
                from.1 + (dy * t).round() as i32,
            )
        };
        let mut done = 0.0;
        while done < length {
            let left = lengths[part] - into;
            let step = left.min(length - done);
            let on = part % 2 == 0;
            if on {
                if dash_points.is_empty() {
                    dash_points.push(at(done));
                }
                dash_points.push(at(done + step));
            }
            done += step;
            into += step;
            if into >= lengths[part] - 1e-9 {
                if on && dash_points.len() >= 2 {
                    area.draw(&PathElement::new(std::mem::take(&mut dash_points), style))
                        .map_err(draw_error)?;
                }
                dash_points.clear();
                part = (part + 1) % lengths.len();
                into = 0.0;
            }
        }
    }
    if dash_points.len() >= 2 {
        area.draw(&PathElement::new(dash_points, style))
            .map_err(draw_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sensor_workbench::plot_style::Width;

    #[test]
    fn strokes_take_the_most_particular_setting() {
        let automatic = Stroke::new(RGBAColor(0, 0, 0, 1.0), 1.0);
        let frame = LineLook {
            color: Some(StyleColor::opaque([200, 0, 0])),
            width: Some(Width::from_pixels(2.5)),
            dash: None,
        };
        let axis = LineLook {
            dash: Some(Dash::Dotted),
            width: Some(Width::from_pixels(0.5)),
            color: None,
        };
        let stroke = automatic.styled(&[&axis, &frame]);
        assert_eq!(stroke.color, RGBAColor(200, 0, 0, 1.0));
        assert_eq!(stroke.width, 0.5);
        assert_eq!(stroke.dash, Dash::Dotted);
        assert_eq!(stroke.pixels(2.0), 1);
        assert_eq!(automatic.styled(&[]), automatic);
    }

    #[test]
    fn dashes_run_on_across_corners() -> Result<()> {
        let mut pixels = vec![255; 60 * 60 * 3];
        {
            let area = BitMapBackend::with_buffer(&mut pixels, (60, 60)).into_drawing_area();
            draw_polyline(
                &area,
                &[(5, 5), (55, 5), (55, 55)],
                BLACK.stroke_width(1),
                Dash::Dashed,
            )?;
        }
        let dark = |x: usize, y: usize| pixels[(y * 60 + x) * 3] < 128;
        // Gaps along both legs, and dashes on both.
        let top: Vec<bool> = (5..55).map(|x| dark(x, 5)).collect();
        let side: Vec<bool> = (5..55).map(|y| dark(55, y)).collect();
        for leg in [&top, &side] {
            assert!(leg.iter().any(|on| *on) && leg.iter().any(|on| !*on));
        }
        Ok(())
    }
}
