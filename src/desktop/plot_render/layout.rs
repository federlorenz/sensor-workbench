//! Where a plot's parts go on its canvas: the legend beside the charts, and
//! the range a heatmap's colours span.
use anyhow::{anyhow, Result};
use sensor_workbench::plot_view::{LegendPosition, PlotComponents};

/// How a legend beside the charts shares the canvas with them, in pixels.
pub(super) struct LegendSpace {
    /// Where the charts start, and the room they keep.
    pub chart_offset: (i32, i32),
    pub chart_size: (i32, i32),
    /// The legend's rectangle: left, top, width and height.
    pub legend: (i32, i32, i32, i32),
}

/// The room a legend of size `(w, h)` at `position` takes from a canvas of
/// `width` by `height`. A legend sits `edge` in from the canvas edge. The
/// charts keep a wider margin at the top and right, for the tick labels
/// that overhang there, so a legend on the left or below adds its own gap.
pub(super) fn beside_legend(
    (w, h): (i32, i32),
    position: LegendPosition,
    (width, height): (i32, i32),
    gap: i32,
    edge: i32,
) -> LegendSpace {
    use LegendPosition::*;
    let mut chart_offset = (0, 0);
    let mut chart_size = (width, height);
    let reserved = match position {
        Left | Right => {
            let x = if position == Left {
                chart_offset.0 = edge + w + edge;
                chart_size.0 -= edge + w + edge;
                edge
            } else {
                chart_size.0 -= w + edge;
                chart_size.0
            };
            (x, gap, w, height - 2 * gap)
        }
        position => {
            let y = if matches!(position, Top | TopLeft | TopRight) {
                chart_offset.1 = edge + h;
                chart_size.1 -= edge + h;
                edge
            } else {
                chart_size.1 -= h + 2 * edge;
                chart_size.1 + edge
            };
            (gap, y, width - 2 * gap, h)
        }
    };
    LegendSpace {
        chart_offset,
        chart_size,
        legend: reserved,
    }
}

/// The values a heatmap's colours span: its cells' range, within the
/// colour limits the settings give. `None` for a plot without cells.
pub(super) fn color_range(
    cell_range: Option<(f64, f64)>,
    components: &PlotComponents,
) -> Result<Option<(f64, f64)>> {
    Ok(match (cell_range, components.color_limits()) {
        (Some((low, high)), Ok((typed_low, typed_high))) => {
            let (low, high) = (typed_low.unwrap_or(low), typed_high.unwrap_or(high));
            anyhow::ensure!(
                low < high || (typed_low.is_none() && typed_high.is_none()),
                "The colour limits leave no range: set the other limit too. Change it under \
                 Components."
            );
            // Cells of one value take the middle of the scale.
            Some(if low == high {
                (low - 0.5, high + 0.5)
            } else {
                (low, high)
            })
        }
        (Some(_), Err(error)) => return Err(anyhow!("{error}. Change it under Components.")),
        (None, _) => None,
    })
}
