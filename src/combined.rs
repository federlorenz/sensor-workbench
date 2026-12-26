//! Combined figures: several plots in one figure, each prepared from its own
//! copy of a view's steps. In a grid each part keeps its own axes, like
//! Matplotlib subplots; overlaid, compatible parts share one set of axes,
//! with a second Y axis on the right for a second unit (Matplotlib `twinx`).
//!
//! A figure's settings come from its own steps, each setting one section
//! wholesale, as plot steps do.
use crate::linked::shared::Kept;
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
    /// The rows its view starts from, as the open project says.
    #[serde(skip)]
    pub kept: Kept,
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
            kept: history.kept().clone(),
        }
    }

    /// The part's steps as a table history, to prepare its table and plot.
    pub fn history(&self) -> Result<TableHistory> {
        let mut history = TableHistory::new(self.layout);
        for edit in &self.steps {
            history.push(edit.clone())?;
        }
        history.keep_rows(self.kept.clone());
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
    /// How the figure looks: its background, title, part labels and legend,
    /// and settings laid over every plot's own style.
    #[serde(skip_serializing_if = "style_is_default")]
    pub style: crate::plot_style::PlotStyle,
}

fn style_is_default(style: &crate::plot_style::PlotStyle) -> bool {
    *style == crate::plot_style::PlotStyle::default()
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
            style: crate::plot_style::PlotStyle::default(),
        }
    }
}

/// A figure step: one section's settings, applied wholesale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "section", rename_all = "snake_case")]
pub enum FigureEdit {
    Parts {
        parts: FigureParts,
    },
    Options {
        options: FigureOptions,
    },
    Legend {
        legend: FigureLegend,
    },
    Visual {
        visual: PlotVisual,
    },
    Canvas {
        canvas: PlotCanvas,
    },
    Style {
        style: Box<crate::plot_style::PlotStyle>,
    },
    /// A style preset's look, laid over the figure's style, canvas and
    /// visual settings, and over its size and resolution when `size` is set.
    Look {
        preset: Box<crate::plot_view::StylePreset>,
        size: bool,
    },
}

impl FigureEdit {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Parts { .. } => "Set figure parts",
            Self::Options { .. } => "Set figure options",
            Self::Legend { .. } => "Set figure legend",
            Self::Visual { .. } => "Set figure appearance",
            Self::Canvas { .. } => "Set figure canvas",
            Self::Style { .. } => "Set figure style",
            Self::Look { .. } => "Apply a style preset",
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
            Self::Style { style } => style.validate(),
            Self::Look { preset, .. } => preset.validate(),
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
            Self::Style { style } => settings.style.clone_from(style),
            Self::Look { preset, size } => {
                settings.style = preset.style_over(&settings.style);
                settings.visual = preset.visual_over(&settings.visual, *size);
                settings.canvas.clone_from(&preset.canvas);
            }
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
    /// A figure of these parts, with these options.
    pub fn combine(parts: Vec<FigurePart>, options: FigureOptions) -> Result<Self> {
        let mut history = Self::default();
        history.apply(FigureEdit::Parts {
            parts: FigureParts {
                columns: None,
                cells: parts.into_iter().map(Some).collect(),
                row_heights: Vec::new(),
            },
        })?;
        if options != FigureOptions::default() {
            history.apply(FigureEdit::Options { options })?;
        }
        Ok(history)
    }

    pub fn edits(&self) -> &[FigureEdit] {
        &self.edits
    }

    /// The links to other datasets in the parts' steps, of applied steps.
    pub(crate) fn links(&self) -> impl Iterator<Item = &crate::linked::DatasetLink> {
        self.edits[..self.cursor]
            .iter()
            .filter_map(|edit| match edit {
                FigureEdit::Parts { parts } => Some(parts),
                _ => None,
            })
            .flat_map(|parts| parts.parts())
            .flat_map(|part| part.steps.iter().filter_map(TableEdit::link))
    }

    /// Every link to another dataset in the parts' steps, undone steps'
    /// included.
    pub(crate) fn links_mut(&mut self) -> impl Iterator<Item = &mut crate::linked::DatasetLink> {
        self.parts_mut()
            .flat_map(|part| crate::table_view::links_in(&mut part.steps))
    }

    pub(crate) fn parts_mut(&mut self) -> impl Iterator<Item = &mut FigurePart> {
        self.edits
            .iter_mut()
            .filter_map(|edit| match edit {
                FigureEdit::Parts { parts } => Some(parts),
                _ => None,
            })
            .flat_map(|parts| parts.cells.iter_mut().flatten())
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
            "These figure steps are from a newer version of SWBench"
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
    /// Numbers from these columns, each with its unit if known.
    Numbers(Vec<(String, Option<String>)>),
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

/// What a column measures, as far as the schema says: its unit, or, when
/// the unit is not known, the column itself. Two columns without units are
/// two quantities unless they are the same column.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Quantity {
    Unit(String),
    Unknown(String),
}

impl Quantity {
    fn of((column, unit): &(String, Option<String>)) -> Self {
        match unit {
            Some(unit) => Self::Unit(unit.clone()),
            None => Self::Unknown(column.clone()),
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Unit(unit) => unit.clone(),
            Self::Unknown(column) => format!("{column}, unit unknown"),
        }
    }
}

fn distinct<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut found = Vec::new();
    for item in items {
        if !found.contains(&item) {
            found.push(item);
        }
    }
    found
}

fn described(columns: &[&(String, Option<String>)]) -> String {
    columns
        .iter()
        .map(|(column, unit)| match unit {
            Some(unit) => format!("{column} ({unit})"),
            None => format!("{column} (unit unknown)"),
        })
        .collect::<Vec<_>>()
        .join(" and ")
}

/// How these parts can share one set of axes, or why they cannot.
///
/// Lines and scatter points overlay when their X is the same kind. Every X
/// column must measure the same quantity; differently named X columns need
/// `different_x`. Each part's Y columns measure one quantity, and there are
/// two at most: the first part's on the left, the other on the right. A
/// column whose unit is not known is a quantity of its own.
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
            let kind = part.plot_type.label().to_lowercase();
            let article = if kind.starts_with(['a', 'e', 'i', 'o', 'u']) {
                "an"
            } else {
                "a"
            };
            format!("Overlay needs line or scatter plots; {article} {kind} plot has its own kind of axes.")
        });
    }
    let time = parts.iter().filter(|part| part.x == PartX::Time).count();
    if time != 0 && time != parts.len() {
        return Err("Overlaid plots need the same kind of X: all times or all numbers.".into());
    }
    // Every X column, from every part.
    let x_columns: Vec<&(String, Option<String>)> =
        distinct(parts.iter().flat_map(|part| match &part.x {
            PartX::Numbers(columns) => columns.iter().collect(),
            _ => Vec::new(),
        }));
    if distinct(x_columns.iter().map(|column| Quantity::of(column))).len() > 1 {
        return Err(format!(
            "These plots' X columns measure different quantities: {}. One axis cannot show \
             them all; a column without a unit counts as a quantity of its own.",
            described(&x_columns)
        ));
    }
    let different = distinct(x_columns.iter().map(|(column, _)| column)).len() > 1;
    if different && !different_x {
        return Err(format!(
            "These plots run over different X columns: {}. Tick “Overlay different X \
             columns” if they measure the same quantity.",
            described(&x_columns)
        ));
    }
    // Each part's Y in one quantity.
    let mut part_quantities = Vec::with_capacity(parts.len());
    for part in parts {
        let quantities = distinct(part.y.iter().map(Quantity::of));
        if quantities.len() > 1 {
            return Err(format!(
                "“{}” plots Y columns of different quantities: {}; put them in separate views \
                 to overlay them.",
                part.title,
                described(&part.y.iter().collect::<Vec<_>>())
            ));
        }
        let Some(quantity) = quantities.into_iter().next() else {
            return Err(format!("“{}” has no Y column.", part.title));
        };
        part_quantities.push(quantity);
    }
    let sides = distinct(part_quantities.iter());
    if sides.len() > 2 {
        return Err(format!(
            "Overlay shows two Y quantities at most, one on each side, and these plots have \
             {}: {}. Use a grid for more.",
            sides.len(),
            sides
                .iter()
                .map(|quantity| quantity.name())
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    let right: Vec<bool> = part_quantities
        .iter()
        .map(|quantity| *quantity != part_quantities[0])
        .collect();
    let side = |on_right: bool| {
        let columns: Vec<&str> = parts
            .iter()
            .zip(&right)
            .filter(|(_, right)| **right == on_right)
            .flat_map(|(part, _)| part.y.iter().map(|(column, _)| column.as_str()))
            .collect::<Vec<_>>();
        let columns = distinct(columns);
        let unit = part_quantities
            .iter()
            .zip(&right)
            .find(|(_, right)| **right == on_right)
            .map(|(quantity, _)| match quantity {
                Quantity::Unit(unit) => unit.clone(),
                Quantity::Unknown(_) => "unit unknown".to_owned(),
            });
        unit.map(|unit| format!("{} ({unit})", columns.join(", ")))
    };
    let mut summary = format!("Left: {}", side(false).unwrap_or_default());
    if let Some(right_side) = side(true) {
        summary.push_str(&format!(" · Right: {right_side}"));
    }
    Ok(OverlayPlan {
        right,
        summary,
        x_columns: different.then(|| distinct(x_columns.iter().map(|(column, _)| column.clone()))),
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
        let mut history =
            FigureHistory::combine(vec![part("a"), part("b")], FigureOptions::default())?;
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
        let columns = |pairs: &[(&str, &str)]| -> Vec<(String, Option<String>)> {
            pairs
                .iter()
                .map(|(column, unit)| {
                    (
                        (*column).to_owned(),
                        (!unit.is_empty()).then(|| (*unit).to_owned()),
                    )
                })
                .collect()
        };
        let axes = |title: &str, plot_type, x: PartX, y: &[(&str, &str)]| PartAxes {
            title: title.into(),
            plot_type,
            x,
            y: columns(y),
        };
        let numbers = |pairs: &[(&str, &str)]| PartX::Numbers(columns(pairs));
        let pm = axes("PM", PlotType::Line, PartX::Time, &[("pm25", "µg/m³")]);
        let temperature = axes("T", PlotType::Line, PartX::Time, &[("temperature", "°C")]);
        let plan = overlay_plan(&[pm.clone(), temperature.clone()], false).unwrap();
        assert_eq!(plan.right, [false, true]);
        assert_eq!(plan.summary, "Left: pm25 (µg/m³) · Right: temperature (°C)");
        assert_eq!(plan.x_columns, None);

        // A third quantity, another kind of X, or a histogram cannot share.
        let humidity = axes("RH", PlotType::Line, PartX::Time, &[("rh", "%")]);
        assert!(
            overlay_plan(&[pm.clone(), temperature.clone(), humidity], false)
                .unwrap_err()
                .contains("two Y quantities")
        );
        let hourly = axes(
            "Hourly",
            PlotType::Line,
            numbers(&[("hour_of_day", "")]),
            &[("pm25", "µg/m³")],
        );
        assert!(overlay_plan(&[pm.clone(), hourly], false)
            .unwrap_err()
            .contains("same kind of X"));
        let histogram = axes("H", PlotType::Histogram, PartX::Time, &[("pm25", "")]);
        assert!(overlay_plan(&[pm.clone(), histogram], false)
            .unwrap_err()
            .contains("a histogram plot"));
        let events = axes(
            "E",
            PlotType::Events,
            PartX::Numbers(columns(&[("Minutes from event start", "")])),
            &[("pm25", "µg/m³")],
        );
        assert!(overlay_plan(&[pm.clone(), events], false)
            .unwrap_err()
            .contains("an events plot"));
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

        // Columns without units: each is a quantity of its own, so two of
        // them never share a side, but the same column does.
        let unknown_pm = axes("PM raw", PlotType::Line, PartX::Time, &[("pm_raw", "")]);
        let unknown_co = axes("CO raw", PlotType::Line, PartX::Time, &[("co_raw", "")]);
        let plan = overlay_plan(&[unknown_pm.clone(), unknown_co.clone()], false).unwrap();
        assert_eq!(plan.right, [false, true]);
        assert_eq!(
            plan.summary,
            "Left: pm_raw (unit unknown) · Right: co_raw (unit unknown)"
        );
        assert!(
            overlay_plan(&[pm.clone(), unknown_pm.clone(), unknown_co], false)
                .unwrap_err()
                .contains("two Y quantities")
        );
        assert_eq!(
            overlay_plan(&[unknown_pm.clone(), unknown_pm], false)
                .unwrap()
                .right,
            [false, false]
        );
        // A plot of two quantities is refused rather than put on one side:
        // two units, a unit and none, or two columns without units.
        for y in [
            &[("pm25", "µg/m³"), ("co", "ppm")][..],
            &[("a", "µg/m³"), ("b", "")][..],
            &[("pm_raw", ""), ("co_raw", "")][..],
        ] {
            let mixed = axes("Gases", PlotType::Line, PartX::Time, y);
            let error = overlay_plan(&[pm.clone(), mixed], false).unwrap_err();
            assert!(error.contains("“Gases”"), "{error}");
        }

        // Points over differently named X columns need the tick, and one
        // quantity: the same unit, or the same column.
        let scatter = |title: &str, x: &[(&str, &str)]| {
            axes(title, PlotType::Scatter, numbers(x), &[("s", "µg/m³")])
        };
        let reference = scatter("Ref", &[("ref_a", "µg/m³")]);
        let other = scatter("Ref B", &[("ref_b", "µg/m³")]);
        let error = overlay_plan(&[reference.clone(), other.clone()], false).unwrap_err();
        assert!(error.contains("ref_a (µg/m³) and ref_b (µg/m³)"), "{error}");
        let plan = overlay_plan(&[reference.clone(), other], true).unwrap();
        assert_eq!(plan.x_columns, Some(vec!["ref_a".into(), "ref_b".into()]));
        let humid = scatter("RH", &[("rh", "%")]);
        assert!(overlay_plan(&[reference.clone(), humid], true)
            .unwrap_err()
            .contains("different quantities"));
        let unlabelled = scatter("U", &[("x", "")]);
        assert!(overlay_plan(&[reference.clone(), unlabelled], true).is_err());
        // Every X column counts, not only each plot's first.
        let both = scatter("Both", &[("temperature", "°C"), ("humidity", "%")]);
        assert!(overlay_plan(&[both.clone(), both], true)
            .unwrap_err()
            .contains("different quantities"));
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
