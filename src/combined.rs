//! Combined figures: several plots in one figure, each prepared from its own
//! copy of a view's steps. In a grid each part keeps its own axes, like
//! Matplotlib subplots; overlaid, compatible parts share one set of axes,
//! with a second Y axis on the right for a second unit (Matplotlib `twinx`).
//!
//! A figure's settings come from its own steps, each setting one section
//! wholesale, as plot steps do.
use crate::{
    plot_view::{PlotCanvas, PlotLegend, PlotSettings, PlotType, PlotVisual},
    table_view::{TableEdit, TableHistory, TableLayout},
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

/// The format name of an exported figure's steps.
pub const FORMAT: &str = "sensor-workbench-figure";
pub const VERSION: u32 = 1;
/// The most columns a figure's grid can have.
pub const MAX_COLUMNS: u32 = 12;

/// One plot in a figure: a copy of a view's applied steps, taken when the
/// figure was made or last refreshed from that view.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FigurePart {
    /// Shown with the part's letter, and in the sidebar.
    pub title: String,
    /// The view the steps were copied from, by name, to refresh it later.
    pub source: String,
    #[serde(default, skip_serializing_if = "is_legacy")]
    pub layout: TableLayout,
    pub steps: Vec<TableEdit>,
    /// Grid columns the part spans.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub span: u32,
}

fn one() -> u32 {
    1
}

fn is_one(value: &u32) -> bool {
    *value == 1
}

fn is_legacy(layout: &TableLayout) -> bool {
    *layout == TableLayout::Legacy
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl FigurePart {
    /// A part from a view's history: its applied steps, up to its current one.
    pub fn from_history(title: &str, history: &TableHistory) -> Self {
        Self {
            title: title.to_owned(),
            source: title.to_owned(),
            layout: history.layout(),
            steps: history.edits()[..history.cursor()].to_vec(),
            span: 1,
        }
    }

    /// The part's steps as a table history, to prepare its table and plot.
    pub fn history(&self) -> Result<TableHistory> {
        let mut history = TableHistory::new(self.layout);
        for edit in &self.steps {
            history.push(edit.clone())?;
        }
        Ok(history)
    }

    pub fn plot_settings(&self) -> Result<PlotSettings> {
        Ok(self.history()?.plot_settings())
    }
}

/// The figure's cells, in the order they fill its grid: left to right, then
/// down. A blank cell is None.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FigureParts {
    /// Grid columns, or None to fit the canvas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub columns: Option<u32>,
    pub cells: Vec<Option<FigurePart>>,
    /// Each row's share of the height, in proportion to the others; rows
    /// not given, like an empty list, count as 1.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_heights: Vec<f64>,
}

impl FigureParts {
    pub fn parts(&self) -> impl Iterator<Item = &FigurePart> {
        self.cells.iter().flatten()
    }

    pub fn part_count(&self) -> usize {
        self.parts().count()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FigureMode {
    /// Each part in its own cell, with its own axes.
    #[default]
    Grid,
    /// Every part on one set of axes.
    Overlay,
}

impl FigureMode {
    pub const ALL: [Self; 2] = [Self::Grid, Self::Overlay];

    pub fn label(self) -> &'static str {
        match self {
            Self::Grid => "Grid",
            Self::Overlay => "Overlay",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartLabels {
    #[default]
    None,
    /// (a), (b), (c) in each cell's corner.
    Letters,
    /// (a) and the part's title.
    LettersAndTitles,
}

impl PartLabels {
    pub const ALL: [Self; 3] = [Self::None, Self::Letters, Self::LettersAndTitles];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Letters => "(a), (b), (c)",
            Self::LettersAndTitles => "(a) and title",
        }
    }
}

/// The letter of the part at `index`: a to z, then aa, ab and so on.
pub fn part_letter(index: usize) -> String {
    let letter = |n: usize| char::from(b'a' + (n % 26) as u8);
    if index < 26 {
        letter(index).to_string()
    } else {
        format!("{}{}", letter(index / 26 - 1), letter(index))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FigureOptions {
    pub mode: FigureMode,
    pub labels: PartLabels,
    /// In a grid of time series, one time range for every part, with dates
    /// only along the bottom of each column.
    #[serde(skip_serializing_if = "is_false")]
    pub share_x: bool,
    /// Overlay parts whose X comes from differently named columns, when
    /// their units agree.
    #[serde(skip_serializing_if = "is_false")]
    pub different_x: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FigureLegend {
    #[serde(flatten)]
    pub legend: PlotLegend,
    /// Each part draws its own legend, with its own settings, instead of one
    /// for the figure.
    #[serde(skip_serializing_if = "is_false")]
    pub per_part: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FigureSettings {
    pub parts: FigureParts,
    pub options: FigureOptions,
    pub legend: FigureLegend,
    pub visual: PlotVisual,
    pub canvas: PlotCanvas,
}

impl Default for FigureSettings {
    fn default() -> Self {
        Self {
            parts: FigureParts::default(),
            options: FigureOptions::default(),
            legend: FigureLegend::default(),
            // Room for a few parts.
            visual: PlotVisual {
                width: 1000,
                height: 700,
                ..PlotVisual::default()
            },
            canvas: PlotCanvas::default(),
        }
    }
}

/// A figure step: one section's settings, applied wholesale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "section", rename_all = "snake_case")]
pub enum FigureEdit {
    Parts { parts: FigureParts },
    Options { options: FigureOptions },
    Legend { legend: FigureLegend },
    Visual { visual: PlotVisual },
    Canvas { canvas: PlotCanvas },
}

impl FigureEdit {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Parts { .. } => "Set figure parts",
            Self::Options { .. } => "Set figure options",
            Self::Legend { .. } => "Set figure legend",
            Self::Visual { .. } => "Set figure appearance",
            Self::Canvas { .. } => "Set figure canvas",
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Parts { parts } => {
                ensure!(parts.part_count() > 0, "A figure needs at least one plot");
                ensure!(
                    parts
                        .columns
                        .is_none_or(|columns| (1..=MAX_COLUMNS).contains(&columns)),
                    "Enter between 1 and {MAX_COLUMNS} columns"
                );
                ensure!(
                    parts
                        .row_heights
                        .iter()
                        .all(|height| height.is_finite() && (0.01..=100.0).contains(height)),
                    "Row heights are proportions between 0.01 and 100"
                );
                for part in parts.parts() {
                    ensure!(
                        (1..=MAX_COLUMNS).contains(&part.span),
                        "A plot spans between 1 and {MAX_COLUMNS} columns"
                    );
                    part.history()?;
                }
                Ok(())
            }
            Self::Legend { legend } => {
                ensure!(
                    legend.legend.columns > 0,
                    "Enter at least one legend column"
                );
                Ok(())
            }
            Self::Visual { visual } => visual.validate(),
            Self::Options { .. } | Self::Canvas { .. } => Ok(()),
        }
    }

    pub fn apply(&self, settings: &mut FigureSettings) {
        match self {
            Self::Parts { parts } => settings.parts.clone_from(parts),
            Self::Options { options } => settings.options.clone_from(options),
            Self::Legend { legend } => settings.legend.clone_from(legend),
            Self::Visual { visual } => settings.visual.clone_from(visual),
            Self::Canvas { canvas } => settings.canvas.clone_from(canvas),
        }
    }
}

/// A figure's steps. Applying a step after Undo replaces the step at that
/// point and keeps those after it to redo, as table steps do by default:
/// each step sets one section wholesale, so later steps still apply.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FigureHistory {
    edits: Vec<FigureEdit>,
    cursor: usize,
}

impl FigureHistory {
    /// A figure of these parts, laid out in `mode`.
    pub fn combine(parts: Vec<FigurePart>, mode: FigureMode) -> Result<Self> {
        let mut history = Self::default();
        history.apply(FigureEdit::Parts {
            parts: FigureParts {
                columns: None,
                cells: parts.into_iter().map(Some).collect(),
                row_heights: Vec::new(),
            },
        })?;
        if mode != FigureMode::Grid {
            history.apply(FigureEdit::Options {
                options: FigureOptions {
                    mode,
                    ..FigureOptions::default()
                },
            })?;
        }
        Ok(history)
    }

    pub fn edits(&self) -> &[FigureEdit] {
        &self.edits
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.cursor <= self.edits.len(),
            "Invalid figure history position"
        );
        self.edits.iter().try_for_each(FigureEdit::validate)
    }

    /// The settings after the applied steps.
    pub fn settings(&self) -> FigureSettings {
        self.settings_at(self.cursor)
    }

    /// The settings after the first `steps` steps.
    pub fn settings_at(&self, steps: usize) -> FigureSettings {
        let mut settings = FigureSettings::default();
        for edit in &self.edits[..steps.min(self.edits.len())] {
            edit.apply(&mut settings);
        }
        settings
    }

    /// Apply a step: at the end it is added; after Undo it replaces the
    /// next step.
    pub fn apply(&mut self, edit: FigureEdit) -> Result<()> {
        edit.validate()?;
        if self.cursor < self.edits.len() {
            self.edits[self.cursor] = edit;
        } else {
            self.edits.push(edit);
        }
        self.cursor += 1;
        Ok(())
    }

    pub fn undo(&mut self) -> Option<&FigureEdit> {
        self.cursor = self.cursor.checked_sub(1)?;
        self.edits.get(self.cursor)
    }

    pub fn redo(&mut self) -> Option<&FigureEdit> {
        let edit = self.edits.get(self.cursor)?;
        self.cursor += 1;
        Some(edit)
    }

    pub fn redo_all(&mut self) {
        self.cursor = self.edits.len();
    }

    /// Go to just before step `index`, with it and later steps to redo.
    pub fn go_before(&mut self, index: usize) {
        self.cursor = index.min(self.edits.len());
    }

    /// Remove step `index`. The figure's first step, which holds its parts
    /// as made, stays.
    pub fn remove(&mut self, index: usize) -> Result<()> {
        ensure!(index > 0, "The figure's first step cannot be removed");
        ensure!(index < self.edits.len(), "Unknown figure step");
        self.edits.remove(index);
        if self.cursor > index {
            self.cursor -= 1;
        }
        Ok(())
    }

    /// Delete the steps after the current one.
    pub fn break_history(&mut self) -> usize {
        let removed = self.edits.len() - self.cursor;
        self.edits.truncate(self.cursor);
        removed
    }
}

/// A figure's steps as exported: applied steps only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FigureSteps {
    pub format: String,
    pub version: u32,
    pub steps: Vec<FigureEdit>,
}

impl FigureSteps {
    pub fn from_history(history: &FigureHistory) -> Self {
        Self {
            format: FORMAT.to_owned(),
            version: VERSION,
            steps: history.edits[..history.cursor].to_vec(),
        }
    }

    /// Read exported figure steps; None when the text is another kind of
    /// file, such as a view's steps.
    pub fn from_json(text: &str) -> Result<Option<Self>> {
        #[derive(Deserialize)]
        struct Header {
            format: Option<String>,
        }
        let header: Header = serde_json::from_str(text)?;
        if header.format.as_deref() != Some(FORMAT) {
            return Ok(None);
        }
        let steps: Self = serde_json::from_str(text)?;
        ensure!(
            steps.version == VERSION,
            "These figure steps are from a newer version of Sensor Workbench"
        );
        Ok(Some(steps))
    }

    pub fn history(&self) -> Result<FigureHistory> {
        ensure!(
            matches!(self.steps.first(), Some(FigureEdit::Parts { .. })),
            "The figure steps do not start with the figure's plots"
        );
        let mut history = FigureHistory::default();
        for edit in &self.steps {
            history.apply(edit.clone())?;
        }
        Ok(history)
    }
}

/// What X a part's plot runs over, for deciding whether parts can share axes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PartX {
    Time,
    /// Numbers from these columns, in this unit if known.
    Numbers {
        columns: Vec<String>,
        unit: Option<String>,
    },
    /// Categories of a column, as a bar plot's.
    Categories(String),
}

/// What decides whether parts can be overlaid: their plot type, X, and each
/// Y column with its unit, if known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartAxes {
    pub title: String,
    pub plot_type: PlotType,
    pub x: PartX,
    pub y: Vec<(String, Option<String>)>,
}

/// How overlaid parts share the axes: which go on the right, and what each
/// side shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayPlan {
    pub right: Vec<bool>,
    /// Such as "Left: PM2.5 (µg/m³) · Right: Temperature (°C)".
    pub summary: String,
    /// The X columns, when the parts run over different ones, for the axis
    /// title.
    pub x_columns: Option<Vec<String>>,
}

fn unit_name(unit: &Option<String>) -> &str {
    unit.as_deref().unwrap_or("unit unknown")
}

/// How these parts can share one set of axes, or why they cannot.
///
/// Lines and scatter points overlay when their X is the same kind. Numbers
/// from differently named columns overlay only when `different_x` allows it
/// and their units agree (or are not known). Each part's Y columns share one
/// unit, an unknown unit counting as its own; there are two at most: the
/// first part's on the left, the other on the right.
pub fn overlay_plan(parts: &[PartAxes], different_x: bool) -> Result<OverlayPlan, String> {
    if parts.len() < 2 {
        return Err("Overlay needs at least two plots.".into());
    }
    if let Some(part) = parts
        .iter()
        .find(|part| !matches!(part.plot_type, PlotType::Line | PlotType::Scatter))
    {
        return Err(if part.plot_type == PlotType::Bar {
            "Overlay needs line or scatter plots. A bar plot's X is a text column's \
             categories, which lines and points cannot run over."
                .into()
        } else {
            format!(
                "Overlay needs line or scatter plots; a {} plot has its own kind of axes.",
                part.plot_type.label().to_lowercase()
            )
        });
    }
    let time = parts.iter().filter(|part| part.x == PartX::Time).count();
    if time != 0 && time != parts.len() {
        return Err("Overlaid plots need the same kind of X: all times or all numbers.".into());
    }
    // Numbers from differently named columns.
    let mut x_columns: Vec<(&Vec<String>, &Option<String>)> = Vec::new();
    for part in parts {
        if let PartX::Numbers { columns, unit } = &part.x {
            if !x_columns.iter().any(|(known, _)| *known == columns) {
                x_columns.push((columns, unit));
            }
        }
    }
    let named = |columns: &[(&Vec<String>, &Option<String>)]| {
        columns
            .iter()
            .map(|(columns, unit)| format!("{} ({})", columns.join(", "), unit_name(unit)))
            .collect::<Vec<_>>()
            .join(" and ")
    };
    let different = x_columns.len() > 1;
    if different {
        if !different_x {
            return Err(format!(
                "These plots run over different X columns: {}. Tick “Overlay different X \
                 columns” under Options if they measure the same quantity.",
                named(&x_columns)
            ));
        }
        let mut known: Vec<&String> = x_columns
            .iter()
            .filter_map(|(_, unit)| unit.as_ref())
            .collect();
        known.dedup();
        known.sort();
        known.dedup();
        if known.len() > 1 {
            return Err(format!(
                "These plots' X columns are in different units: {}. One axis cannot show both.",
                named(&x_columns)
            ));
        }
    }
    // Each part's Y in one unit.
    let mut part_units = Vec::with_capacity(parts.len());
    for part in parts {
        let mut units: Vec<&Option<String>> = Vec::new();
        for (_, unit) in &part.y {
            if !units.contains(&unit) {
                units.push(unit);
            }
        }
        if units.len() > 1 {
            return Err(format!(
                "“{}” plots Y columns in different units ({}); put them in separate views to \
                 overlay them.",
                part.title,
                units
                    .iter()
                    .map(|unit| unit_name(unit))
                    .collect::<Vec<_>>()
                    .join(" and ")
            ));
        }
        part_units.push(units.first().copied().cloned().flatten());
    }
    let left = part_units[0].clone();
    let right: Vec<bool> = part_units.iter().map(|unit| *unit != left).collect();
    let mut sides: Vec<&Option<String>> = Vec::new();
    for unit in &part_units {
        if !sides.contains(&unit) {
            sides.push(unit);
        }
    }
    if sides.len() > 2 {
        return Err(format!(
            "Overlay shows two Y units at most, one on each side, and these plots have {}: {}. \
             Use a grid for more.",
            sides.len(),
            sides
                .iter()
                .map(|unit| unit_name(unit))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let side = |on_right: bool| {
        let columns: Vec<&str> = parts
            .iter()
            .zip(&right)
            .filter(|(_, right)| **right == on_right)
            .flat_map(|(part, _)| part.y.iter().map(|(column, _)| column.as_str()))
            .collect();
        let unit = part_units
            .iter()
            .zip(&right)
            .find(|(_, right)| **right == on_right)
            .map(|(unit, _)| unit_name(unit).to_owned());
        unit.map(|unit| format!("{} ({unit})", columns.join(", ")))
    };
    let mut summary = format!("Left: {}", side(false).unwrap_or_default());
    if let Some(right_side) = side(true) {
        summary.push_str(&format!(" · Right: {right_side}"));
    }
    Ok(OverlayPlan {
        right,
        summary,
        x_columns: different.then(|| {
            x_columns
                .iter()
                .flat_map(|(columns, _)| columns.iter().cloned())
                .collect()
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plot_view::{PlotEdit, PlotGeneral};

    fn part(title: &str) -> FigurePart {
        let mut history = TableHistory::new(TableLayout::Full);
        history
            .push(TableEdit::Plot {
                edit: PlotEdit::General {
                    settings: PlotGeneral {
                        x: vec!["timestamp".into()],
                        y: vec![format!("{title}_value")],
                        ..PlotGeneral::default()
                    },
                },
            })
            .unwrap();
        FigurePart::from_history(title, &history)
    }

    #[test]
    fn figure_steps_set_sections_and_replace_after_undo() -> Result<()> {
        let mut history = FigureHistory::combine(vec![part("a"), part("b")], FigureMode::Grid)?;
        assert_eq!(history.edits().len(), 1);
        let settings = history.settings();
        assert_eq!(settings.parts.part_count(), 2);
        assert_eq!(
            settings
                .parts
                .parts()
                .next()
                .unwrap()
                .plot_settings()?
                .general
                .y,
            ["a_value"]
        );
        let labelled = FigureOptions {
            labels: PartLabels::Letters,
            ..FigureOptions::default()
        };
        history.apply(FigureEdit::Options {
            options: labelled.clone(),
        })?;
        let wide = PlotVisual {
            width: 1200,
            ..FigureSettings::default().visual
        };
        history.apply(FigureEdit::Visual {
            visual: wide.clone(),
        })?;
        assert_eq!(history.settings().visual.width, 1200);

        // A step applied after Undo replaces the next one and keeps the rest.
        history.undo();
        history.undo();
        assert_eq!(history.settings().options, FigureOptions::default());
        let overlaid = FigureOptions {
            mode: FigureMode::Overlay,
            ..FigureOptions::default()
        };
        history.apply(FigureEdit::Options {
            options: overlaid.clone(),
        })?;
        assert_eq!(history.edits().len(), 3);
        assert_eq!(history.settings().options, overlaid);
        assert_eq!(history.settings().visual, FigureSettings::default().visual);
        history.redo_all();
        assert_eq!(history.settings().visual, wide);
        // The first step stays; others can be removed.
        assert!(history.remove(0).is_err());
        history.remove(1)?;
        assert_eq!((history.edits().len(), history.cursor()), (2, 2));
        history.go_before(1);
        assert_eq!(history.break_history(), 1);

        // Invalid steps are refused.
        assert!(history
            .apply(FigureEdit::Parts {
                parts: FigureParts::default()
            })
            .is_err());
        let mut too_wide = history.settings().parts;
        too_wide.columns = Some(MAX_COLUMNS + 1);
        assert!(history
            .apply(FigureEdit::Parts { parts: too_wide })
            .is_err());

        // Exported steps read back as the same figure; view steps are not
        // figure steps.
        let text = serde_json::to_string(&FigureSteps::from_history(&history))?;
        let read = FigureSteps::from_json(&text)?.unwrap();
        assert_eq!(read.history()?.settings(), history.settings());
        assert!(FigureSteps::from_json(r#"{"format":"sensor-workbench-steps"}"#)?.is_none());
        Ok(())
    }

    #[test]
    fn parts_overlay_only_on_matching_axes() {
        let axes = |title: &str, plot_type, x: PartX, y: &[(&str, &str)]| PartAxes {
            title: title.into(),
            plot_type,
            x,
            y: y.iter()
                .map(|(column, unit)| {
                    (
                        (*column).to_owned(),
                        (!unit.is_empty()).then(|| (*unit).to_owned()),
                    )
                })
                .collect(),
        };
        let numbers = |column: &str, unit: &str| PartX::Numbers {
            columns: vec![column.into()],
            unit: (!unit.is_empty()).then(|| unit.to_owned()),
        };
        let pm = axes("PM", PlotType::Line, PartX::Time, &[("pm25", "µg/m³")]);
        let temperature = axes("T", PlotType::Line, PartX::Time, &[("temperature", "°C")]);
        let plan = overlay_plan(&[pm.clone(), temperature.clone()], false).unwrap();
        assert_eq!(plan.right, [false, true]);
        assert_eq!(plan.summary, "Left: pm25 (µg/m³) · Right: temperature (°C)");
        assert_eq!(plan.x_columns, None);

        // A third unit, another kind of X, or a histogram cannot share.
        let humidity = axes("RH", PlotType::Line, PartX::Time, &[("rh", "%")]);
        assert!(
            overlay_plan(&[pm.clone(), temperature.clone(), humidity], false)
                .unwrap_err()
                .contains("two Y units")
        );
        let hourly = axes(
            "Hourly",
            PlotType::Line,
            numbers("hour_of_day", ""),
            &[("pm25", "µg/m³")],
        );
        assert!(overlay_plan(&[pm.clone(), hourly], false)
            .unwrap_err()
            .contains("same kind of X"));
        let histogram = axes("H", PlotType::Histogram, PartX::Time, &[("pm25", "")]);
        assert!(overlay_plan(&[pm.clone(), histogram], false)
            .unwrap_err()
            .contains("histogram"));
        assert!(overlay_plan(std::slice::from_ref(&pm), false).is_err());
        let bars = axes(
            "B",
            PlotType::Bar,
            PartX::Categories("room".into()),
            &[("pm25", "")],
        );
        assert!(overlay_plan(&[bars, pm.clone()], false)
            .unwrap_err()
            .contains("text column"));

        // An unknown unit is a unit of its own, and a plot of two units is
        // refused rather than put on one side.
        let unknown = axes("Other", PlotType::Line, PartX::Time, &[("other", "")]);
        let plan = overlay_plan(&[pm.clone(), unknown], false).unwrap();
        assert_eq!(
            plan.summary,
            "Left: pm25 (µg/m³) · Right: other (unit unknown)"
        );
        let mixed = axes(
            "Gases",
            PlotType::Line,
            PartX::Time,
            &[("pm25", "µg/m³"), ("co", "ppm")],
        );
        let error = overlay_plan(&[pm.clone(), mixed], false).unwrap_err();
        assert!(
            error.contains("“Gases”") && error.contains("µg/m³ and ppm"),
            "{error}"
        );
        let half_known = axes(
            "Half",
            PlotType::Line,
            PartX::Time,
            &[("a", "µg/m³"), ("b", "")],
        );
        assert!(overlay_plan(&[pm.clone(), half_known], false).is_err());

        // Points over differently named X columns need the tick, and units
        // that agree (or are unknown).
        let reference = axes(
            "Ref",
            PlotType::Scatter,
            numbers("ref_a", "µg/m³"),
            &[("s", "µg/m³")],
        );
        let other = axes(
            "Ref B",
            PlotType::Scatter,
            numbers("ref_b", "µg/m³"),
            &[("s", "µg/m³")],
        );
        let error = overlay_plan(&[reference.clone(), other.clone()], false).unwrap_err();
        assert!(error.contains("ref_a (µg/m³) and ref_b (µg/m³)"), "{error}");
        let plan = overlay_plan(&[reference.clone(), other], true).unwrap();
        assert_eq!(plan.x_columns, Some(vec!["ref_a".into(), "ref_b".into()]));
        let humid = axes(
            "RH",
            PlotType::Scatter,
            numbers("rh", "%"),
            &[("s", "µg/m³")],
        );
        assert!(overlay_plan(&[reference.clone(), humid], true)
            .unwrap_err()
            .contains("different units"));
        let unlabelled = axes("U", PlotType::Scatter, numbers("x", ""), &[("s", "µg/m³")]);
        assert!(overlay_plan(&[reference.clone(), unlabelled], true).is_ok());
        // The same X column needs no tick.
        assert!(overlay_plan(&[reference.clone(), reference], false).is_ok());
    }

    #[test]
    fn letters_run_past_z() {
        assert_eq!(part_letter(0), "a");
        assert_eq!(part_letter(25), "z");
        assert_eq!(part_letter(26), "aa");
        assert_eq!(part_letter(27), "ab");
    }
}
