use super::styled::{draw_marker, Stroke, Swatch};
use crate::plot_view::{BarStyle, LegendPosition, MapMarks, PlotComponents, PlotLegend, PlotType};
use anyhow::{anyhow, Result};
use plotters::{
    coord::Shift,
    prelude::*,
    style::text_anchor::{HPos, Pos, VPos},
};

/// How a legend box and its text look.
#[derive(Clone, Copy)]
pub struct LegendLook {
    pub fill: RGBAColor,
    pub border: Stroke,
    pub text: RGBAColor,
    pub pixel_scale: f64,
}

/// How a legend entry shows its series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegendKey {
    /// A short line, for line plots.
    Line,
    /// A marker, for scatter plots.
    Marker,
    /// A filled patch, for boxes, bars and histograms.
    Patch,
}

impl LegendKey {
    /// How a plot of `plot_type` shows its series in the legend.
    pub fn for_plot(plot_type: PlotType, components: &PlotComponents) -> Self {
        match plot_type {
            PlotType::Line => Self::Line,
            PlotType::Bar if components.bar_style == BarStyle::Points => Self::Marker,
            PlotType::Histogram if components.histogram_view.is_curve() => Self::Line,
            PlotType::Scatter => Self::Marker,
            PlotType::Paired | PlotType::Events => Self::Line,
            PlotType::Map if components.map_marks == MapMarks::Tracks => Self::Line,
            PlotType::Map => Self::Marker,
            PlotType::Box | PlotType::Bar | PlotType::Histogram | PlotType::Heatmap => Self::Patch,
        }
    }
}

pub struct LegendLayout {
    widths: Vec<i32>,
    /// Each row's height: a label of several lines makes its row taller.
    heights: Vec<i32>,
    labels: Vec<String>,
    overflow: Option<String>,
    padding: i32,
    row: i32,
    key: i32,
    spacing: i32,
    line_width: i32,
}

impl LegendLayout {
    pub fn new(
        labels: impl ExactSizeIterator<Item = String>,
        settings: &PlotLegend,
        font: &FontDesc<'_>,
        (width, height): (i32, i32),
        (pixel_scale, text_size): (f64, u32),
        all_entries: bool,
        key_length: Option<u32>,
    ) -> Result<Option<Self>> {
        let len = labels.len();
        if !settings.show || len == 0 {
            return Ok(None);
        }
        let px = |pixels: u32| (f64::from(pixels) * pixel_scale).round() as i32;
        // Sizes in ems of the legend text, close to Matplotlib's legend but a
        // little tighter: 0.4 em inside the frame, 0.4 em between rows, a line
        // sample of 1.5 em then 0.5 em before the label, and 1.2 em between
        // columns.
        let em = |ems: f64| (f64::from(text_size) * ems * pixel_scale).round() as i32;
        let padding = em(0.4).max(1);
        let row = em(1.4);
        let line_width = key_length.map_or_else(|| em(1.5), px);
        let key = line_width + em(0.5);
        let spacing = em(1.2);
        let max_columns =
            ((width - 2 * padding + spacing) / (key + px(30) + spacing)).max(1) as usize;
        let row_limit = ((height - 2 * padding) / row).max(1) as usize;
        let mut columns = (settings.columns as usize).min(len).max(1).min(max_columns);
        if all_entries {
            columns = columns.max(len.div_ceil(row_limit));
            anyhow::ensure!(
                columns <= max_columns && height >= row + 2 * padding
                    && width >= key + 2 * padding,
                "Increase the canvas size or reduce legend text size to fit all panel legend entries"
            );
        }
        let slots = row_limit * columns;
        let omitted = if len > slots { len - slots + 1 } else { 0 };
        let text_width =
            (width - 2 * padding - spacing * (columns as i32 - 1)) / columns as i32 - key;
        let mut widths = vec![0; columns];
        let mut visible = Vec::new();
        let width_of = |label: &str| super::plot_text::measure(font, label).map(|size| size.0);
        // Each line of a label is cut to fit on its own.
        let fit_label = |label: String, limit: i32| -> Result<String> {
            Ok(label
                .split('\n')
                .map(|line| fit_text(font, line.to_owned(), limit))
                .collect::<Result<Vec<_>>>()?
                .join("\n"))
        };
        for (index, label) in labels.take(len - omitted).enumerate() {
            let label = fit_label(label, text_width)?;
            let col = index % columns;
            widths[col] = widths[col].max(width_of(&label)? + key);
            visible.push(label);
        }
        let overflow = if omitted > 0 {
            let label = fit_label(format!("+{omitted} more"), text_width + key)?;
            let col = visible.len() % columns;
            widths[col] = widths[col].max(width_of(&label)?);
            Some(label)
        } else {
            None
        };
        let rows = (visible.len() + usize::from(overflow.is_some())).div_ceil(columns);
        let step = super::plot_text::line_step(font);
        let heights = (0..rows)
            .map(|row_index| {
                let lines = visible
                    .iter()
                    .skip(row_index * columns)
                    .take(columns)
                    .map(|label| label.split('\n').count() as i32)
                    .max()
                    .unwrap_or(1);
                row + (lines - 1) * step
            })
            .collect();
        Ok(Some(Self {
            widths,
            heights,
            labels: visible,
            overflow,
            padding,
            row,
            key,
            spacing,
            line_width,
        }))
    }

    pub fn size(&self) -> (i32, i32) {
        (
            self.widths.iter().sum::<i32>()
                + self.spacing * (self.widths.len() as i32 - 1)
                + 2 * self.padding,
            self.heights.iter().sum::<i32>() + 2 * self.padding,
        )
    }

    pub fn draw<DB: DrawingBackend>(
        &self,
        area: &DrawingArea<DB, Shift>,
        (x, y): (i32, i32),
        font: &FontDesc<'_>,
        look: LegendLook,
        keys: impl Iterator<Item = (Swatch, LegendKey)>,
    ) -> Result<()> {
        let (w, h) = self.size();
        let error = |error| anyhow!("{error}");
        area.draw(&Rectangle::new(
            [(x, y), (x + w, y + h)],
            look.fill.filled(),
        ))
        .map_err(error)?;
        look.border
            .draw_box(area, ((x, y), (x + w, y + h)), look.pixel_scale)?;
        let text = TextStyle::from(font.clone())
            .color(&look.text)
            .pos(Pos::new(HPos::Left, VPos::Center));
        let columns = self.widths.len();
        let mut offsets = Vec::with_capacity(columns);
        let mut left = x + self.padding;
        for width in &self.widths {
            offsets.push(left);
            left += width + self.spacing;
        }
        // Each entry is centred in its row, its key on the middle of its text.
        let position = |index: usize| {
            let row = index / columns;
            let above: i32 = self.heights[..row].iter().sum();
            let height = self.heights.get(row).copied().unwrap_or(self.row);
            (
                offsets[index % columns],
                y + self.padding + above + height / 2,
            )
        };
        for (index, (label, (swatch, key))) in self.labels.iter().zip(keys).enumerate() {
            let (x, y) = position(index);
            let half_height = (self.row / 3).max(1);
            match key {
                LegendKey::Line => Stroke {
                    color: swatch.color,
                    width: swatch.width,
                    dash: swatch.dash,
                }
                .draw(
                    area,
                    &[(x, y), (x + self.line_width, y)],
                    look.pixel_scale,
                )?,
                LegendKey::Marker => draw_marker(
                    area,
                    (x + self.line_width / 2, y),
                    half_height.min(self.line_width / 2),
                    swatch.marker,
                    swatch.color,
                )?,
                LegendKey::Patch => {
                    let corners = ((x, y - half_height), (x + self.line_width, y + half_height));
                    area.draw(&Rectangle::new(
                        [corners.0, corners.1],
                        swatch.color.filled(),
                    ))
                    .map_err(error)?;
                    if let Some(outline) = swatch.outline {
                        outline.draw_box(area, corners, look.pixel_scale)?;
                    }
                }
            }
            super::plot_text::draw(area, label, &text, (x + self.key, y)).map_err(error)?;
        }
        if let Some(overflow) = &self.overflow {
            area.draw_text(overflow, &text, position(self.labels.len()))
                .map_err(error)?;
        }
        Ok(())
    }
}

/// Align a legend within a reserved rectangle, relative to its chart.
pub fn align(
    position: LegendPosition,
    (x, y, w, h): (i32, i32, i32, i32),
    (width, height): (i32, i32),
) -> (i32, i32) {
    use LegendPosition::*;
    let x = x + match position {
        Left | TopLeft | BottomLeft => 0,
        Right | TopRight | BottomRight => w - width,
        Top | Bottom => (w - width) / 2,
    };
    let y = y + match position {
        Top | TopLeft | TopRight => 0,
        Bottom | BottomLeft | BottomRight => h - height,
        Left | Right => (h - height) / 2,
    };
    (x, y)
}

/// The label as it is, or cut short with "…" to fit `limit` pixels, or
/// empty when even "…" does not fit.
pub fn fit_text(font: &FontDesc<'_>, label: String, limit: i32) -> Result<String> {
    let width_of = |label: &str| {
        font.box_size(label)
            .map(|(width, _)| width as i32)
            .map_err(|error| anyhow!("Could not measure text. {error:?}"))
    };
    if width_of(&label)? <= limit {
        return Ok(label);
    }
    if width_of("…")? > limit {
        return Ok(String::new());
    }
    let mut boundaries: Vec<_> = label.char_indices().map(|(index, _)| index).collect();
    boundaries.push(label.len());
    let keep = boundaries
        .partition_point(|&end| width_of(&format!("{}…", &label[..end])).is_ok_and(|w| w <= limit));
    Ok(format!("{}…", &label[..boundaries[keep.saturating_sub(1)]]))
}
