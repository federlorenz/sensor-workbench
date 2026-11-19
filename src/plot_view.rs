use crate::dataset::FieldKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotType {
    #[default]
    Line,
    Box,
    Scatter,
    Histogram,
    Bar,
}

impl PlotType {
    pub const ALL: [Self; 5] = [
        Self::Line,
        Self::Box,
        Self::Scatter,
        Self::Histogram,
        Self::Bar,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Line => "Line",
            Self::Box => "Box",
            Self::Scatter => "Scatter",
            Self::Histogram => "Histogram",
            Self::Bar => "Bar",
        }
    }

    pub fn allows_x(self, kind: FieldKind) -> bool {
        match self {
            Self::Line => kind == FieldKind::Timestamp,
            Self::Scatter => numerical(kind),
            Self::Box | Self::Bar => kind == FieldKind::Text,
            Self::Histogram => false,
        }
    }
}

pub fn numerical(kind: FieldKind) -> bool {
    matches!(kind, FieldKind::Number | FieldKind::Record)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegendPosition {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl LegendPosition {
    pub const ALL: [Self; 8] = [
        Self::Left,
        Self::Right,
        Self::Top,
        Self::Bottom,
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::TopLeft => "Top-left",
            Self::TopRight => "Top-right",
            Self::BottomLeft => "Bottom-left",
            Self::BottomRight => "Bottom-right",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotLegend {
    pub show: bool,
    pub position: LegendPosition,
    pub inside: bool,
    pub columns: u32,
}

impl Default for PlotLegend {
    fn default() -> Self {
        Self {
            show: true,
            position: LegendPosition::default(),
            inside: false,
            columns: 1,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlotGeneral {
    pub plot_type: PlotType,
    #[serde(default, deserialize_with = "axis_columns")]
    pub x: Vec<String>,
    #[serde(default, deserialize_with = "axis_columns")]
    pub y: Vec<String>,
}

fn axis_columns<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum SavedAxis {
        Single(String),
        Multiple(Vec<String>),
    }

    let columns = match Option::<SavedAxis>::deserialize(deserializer)? {
        Some(SavedAxis::Single(column)) => vec![column],
        Some(SavedAxis::Multiple(columns)) => columns,
        None => Vec::new(),
    };
    let mut seen = BTreeSet::new();
    Ok(columns
        .into_iter()
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlotFont {
    #[default]
    DejaVuSans,
    Ubuntu,
    Hack,
    Helvetica,
    Arial,
}

impl PlotFont {
    pub const ALL: [Self; 5] = [
        Self::DejaVuSans,
        Self::Ubuntu,
        Self::Hack,
        Self::Helvetica,
        Self::Arial,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::DejaVuSans => "DejaVu Sans",
            Self::Ubuntu => "Ubuntu Light",
            Self::Hack => "Hack Regular",
            Self::Helvetica => "Helvetica",
            Self::Arial => "Arial",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotVisual {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub resize_preview: bool,
    /// Short date labels with the shared date under the end of the axis, as
    /// Matplotlib's concise date formatter draws them. Off, each label names
    /// the whole date and time.
    pub concise_dates: bool,
    /// With concise labels, draw the shared date under the right end of the
    /// axis, as `ConciseDateFormatter`'s `show_offset` does. Ticks and labels
    /// are the same either way.
    pub date_offset: bool,
    pub font: PlotFont,
    pub axis_label_size: u32,
    pub tick_label_size: u32,
    pub legend_size: u32,
}

impl Default for PlotVisual {
    fn default() -> Self {
        Self {
            width: 614,
            height: 461,
            dpi: 100,
            resize_preview: true,
            concise_dates: true,
            date_offset: true,
            font: PlotFont::default(),
            axis_label_size: 13,
            tick_label_size: 13,
            legend_size: 13,
        }
    }
}

impl PlotVisual {
    pub const WIDTH: std::ops::RangeInclusive<u32> = 480..=2400;
    pub const HEIGHT: std::ops::RangeInclusive<u32> = 320..=1600;
    pub const DPI: std::ops::RangeInclusive<u32> = 72..=240;
    pub const TEXT_SIZE: std::ops::RangeInclusive<u32> = 8..=40;
    pub const REFERENCE_DPI: u32 = 96;
    pub const MAX_BITMAP_SIDE: u32 = 4096;

    pub fn scaled(&self, pixels: u32) -> u32 {
        ((u64::from(pixels) * u64::from(self.dpi) + 48) / u64::from(Self::REFERENCE_DPI)) as u32
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            Self::WIDTH.contains(&self.width)
                && Self::HEIGHT.contains(&self.height)
                && Self::DPI.contains(&self.dpi),
            "Canvas width, height, or DPI is out of range"
        );
        anyhow::ensure!(
            self.scaled(self.width).max(self.scaled(self.height)) <= Self::MAX_BITMAP_SIDE,
            "Reduce the canvas size or DPI to fit within 4096 pixels per side"
        );
        anyhow::ensure!(
            [self.axis_label_size, self.tick_label_size, self.legend_size]
                .iter()
                .all(|size| Self::TEXT_SIZE.contains(size)),
            "Text sizes must be between 8 and 40"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotCanvas {
    pub background: [u8; 3],
    pub major_grid: bool,
    pub minor_grid: bool,
}

impl Default for PlotCanvas {
    fn default() -> Self {
        Self {
            background: [255; 3],
            major_grid: true,
            minor_grid: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotPanel {
    pub enabled: bool,
    #[serde(alias = "variable", deserialize_with = "axis_columns", default)]
    pub variables: Vec<String>,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct PlotSettings {
    pub general: PlotGeneral,
    pub groups: BTreeSet<String>,
    pub legend: PlotLegend,
    pub visual: PlotVisual,
    pub canvas: PlotCanvas,
    pub panel: PlotPanel,
}

impl PlotSettings {
    pub fn panel_variables(&self) -> impl Iterator<Item = &String> {
        self.panel
            .variables
            .iter()
            .filter(|field| self.panel.enabled && self.groups.contains(*field))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "section", rename_all = "snake_case")]
pub enum PlotEdit {
    General { settings: PlotGeneral },
    Grouping { columns: BTreeSet<String> },
    Legend { settings: PlotLegend },
    Visual { settings: PlotVisual },
    Canvas { settings: PlotCanvas },
    Panel { settings: PlotPanel },
}

impl PlotEdit {
    pub fn label(&self) -> &'static str {
        match self {
            Self::General { .. } => "Set plot type and axes",
            Self::Grouping { .. } => "Set plot grouping",
            Self::Legend { .. } => "Set plot legend",
            Self::Visual { .. } => "Set plot appearance",
            Self::Canvas { .. } => "Set plot canvas",
            Self::Panel { .. } => "Set plot panels",
        }
    }

    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        if let Self::Legend { settings } = self {
            anyhow::ensure!(settings.columns > 0, "Enter at least one legend column");
        }
        if let Self::Visual { settings } = self {
            settings.validate()?;
        }
        if let Self::Panel { settings } = self {
            anyhow::ensure!(
                !settings.enabled || settings.variables.iter().any(|field| !field.is_empty()),
                "Select at least one panel variable"
            );
        }
        Ok(())
    }

    pub(crate) fn apply(&self, plot: &mut PlotSettings) {
        match self {
            Self::General { settings } => plot.general.clone_from(settings),
            Self::Grouping { columns } => plot.groups.clone_from(columns),
            Self::Legend { settings } => plot.legend.clone_from(settings),
            Self::Visual { settings } => plot.visual.clone_from(settings),
            Self::Canvas { settings } => plot.canvas.clone_from(settings),
            Self::Panel { settings } => plot.panel.clone_from(settings),
        }
    }
}
