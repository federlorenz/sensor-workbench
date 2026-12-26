//! Combined figure tabs: the Combine plots window that makes them, the
//! figure on screen, and its sidebar sections and history.
use super::shared_plots::{PlotData, SharedPlots};
use super::{
    plot_controls::{
        style_editor::{style_controls, StyleContext},
        visual_controls, StyleItem,
    },
    plot_render::{
        combined::{
            automatic_columns, figure_series, part_axes, place, prepare_part_with,
            prepare_view_plot, row_tops, CombinedFigure, PartCell, PartCellResult, PreparedPart,
        },
        export, render_bitmap, ExportFormat, LayoutSpace,
    },
    sidebar_sections, Desktop, SidebarTabColor, Tab,
};
use crate::{
    combined::{
        overlay_plan, FigureEdit, FigureHistory, FigureMode, FigurePart, FigureSettings,
        FigureSteps, PartAxes, PartLabels, PartX, MAX_COLUMNS,
    },
    line_plot::column_unit,
    model::{Revision, ViewPane},
    plot_view::{ErrorBand, HistogramLayout, LegendPosition, PlotComponents, PlotType},
    records::ReadCancellation,
    table_view::{TableEdit, TableLayout},
};
use anyhow::{Context, Result};
use eframe::egui;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    thread,
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum FigureSection {
    Parts,
    Options,
    Legend,
    Visual,
    Canvas,
    Style,
    Export,
    History,
}

impl FigureSection {
    /// The left sidebar's sections.
    pub(super) const LAYOUT_TABS: [(Self, &'static str, SidebarTabColor); 2] = [
        (Self::Parts, "Plots and layout", SidebarTabColor::Teal),
        (Self::History, "History", SidebarTabColor::Blue),
    ];
    /// The right sidebar's sections: the figure's look.
    pub(super) const LOOK_TABS: [(Self, &'static str, SidebarTabColor); 6] = {
        use SidebarTabColor::*;
        [
            (Self::Options, "Options", Purple),
            (Self::Legend, "Legend", Green),
            (Self::Visual, "Visual", Purple),
            (Self::Canvas, "Canvas", Purple),
            (Self::Style, "Style", Purple),
            (Self::Export, "Export", Amber),
        ]
    };

    /// Whether the section is in the left sidebar.
    pub(super) fn is_layout(self) -> bool {
        matches!(self, Self::Parts | Self::History)
    }

    fn of(edit: &FigureEdit) -> Self {
        match edit {
            FigureEdit::Parts { .. } => Self::Parts,
            FigureEdit::Options { .. } => Self::Options,
            FigureEdit::Legend { .. } => Self::Legend,
            FigureEdit::Visual { .. } => Self::Visual,
            FigureEdit::Canvas { .. } => Self::Canvas,
            FigureEdit::Style { .. } | FigureEdit::Look { .. } => Self::Style,
        }
    }
}

/// The figure's sections as typed, and as applied.
struct FigureControls {
    draft: FigureSettings,
    applied: FigureSettings,
    /// Why a part could not be refreshed from its source, if it could not.
    refresh_problem: Option<String>,
    /// The component selected under Style.
    style_item: StyleItem,
}

impl FigureControls {
    /// Whether `section`'s inputs differ from the settings applied.
    fn unapplied(&self, section: FigureSection) -> bool {
        let (draft, applied) = (&self.draft, &self.applied);
        match section {
            FigureSection::Parts => draft.parts != applied.parts,
            FigureSection::Options => draft.options != applied.options,
            FigureSection::Legend => draft.legend != applied.legend,
            FigureSection::Visual => draft.visual != applied.visual,
            FigureSection::Canvas => draft.canvas != applied.canvas,
            FigureSection::Style => draft.style != applied.style,
            FigureSection::Export | FigureSection::History => false,
        }
    }

    /// Put `section`'s inputs back as applied.
    fn discard(&mut self, section: FigureSection) {
        let (draft, applied) = (&mut self.draft, &self.applied);
        match section {
            FigureSection::Parts => draft.parts.clone_from(&applied.parts),
            FigureSection::Options => draft.options.clone_from(&applied.options),
            FigureSection::Legend => draft.legend.clone_from(&applied.legend),
            FigureSection::Visual => draft.visual.clone_from(&applied.visual),
            FigureSection::Canvas => draft.canvas.clone_from(&applied.canvas),
            FigureSection::Style => draft.style.clone_from(&applied.style),
            FigureSection::Export | FigureSection::History => {}
        }
    }

    fn new(settings: FigureSettings) -> Self {
        Self {
            draft: settings.clone(),
            applied: settings,
            refresh_problem: None,
            style_item: StyleItem::default(),
        }
    }
}

/// The Combine plots window: the views ticked, and how to lay them out.
pub(super) struct CombineDialog {
    selected: BTreeSet<u64>,
    mode: FigureMode,
    different_x: bool,
}

#[derive(Debug)]
pub(super) enum FigureAction {
    Apply(FigureEdit),
    Undo,
    Redo,
    RedoAll,
    GoBefore(usize),
    Remove(usize),
    BreakHistory,
}

/// A part prepared for a revision, kept while its steps are unchanged.
struct CachedPart {
    revision: String,
    layout: TableLayout,
    steps: Vec<TableEdit>,
    cell: Arc<PartCellResult>,
}

struct Drawn {
    /// The dataset revision the figure was drawn from.
    revision: String,
    settings: FigureSettings,
    dpi: f64,
    texture: egui::TextureHandle,
    cells: Vec<PartCell>,
    /// The plots drawn as a message instead, which stop an export.
    problems: Vec<String>,
}

/// What a drawing job hands back: parts it prepared, the cells, the image,
/// the room the grid was laid out in, and the plots drawn as a message.
type Finished = (
    Vec<CachedPart>,
    Vec<PartCell>,
    egui::ColorImage,
    Option<LayoutSpace>,
    Vec<String>,
);

/// A figure that could not be drawn: the revision, settings and resolution
/// it was tried with, and why.
struct Failed {
    revision: String,
    settings: FigureSettings,
    dpi: f64,
    message: String,
}

/// The drawing to export for the applied figure of this revision, or why
/// there is none: an export is the figure as drawn, never one still drawing,
/// drawn before an edit or from other data, or drawn with plots missing.
fn export_ready<'a>(
    drawn: Option<&'a Drawn>,
    revision: Option<&str>,
    applied: &FigureSettings,
) -> std::result::Result<&'a Drawn, String> {
    let drawn = drawn
        .filter(|drawn| Some(drawn.revision.as_str()) == revision && drawn.settings == *applied)
        .ok_or_else(|| "Wait for the figure to finish drawing, then export.".to_owned())?;
    if drawn.problems.is_empty() {
        Ok(drawn)
    } else {
        Err(format!(
            "Fix the figure to export it. {}",
            drawn.problems.join(" ")
        ))
    }
}

/// An open view that can join a figure: its name, and its plot's type and
/// Y columns if it has a plot.
type PlotView = (u64, String, Option<(PlotType, String)>);

struct Pending {
    revision: String,
    settings: FigureSettings,
    dpi: f64,
    cancel: Arc<ReadCancellation>,
    result: mpsc::Receiver<Result<Finished>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Figures {
    /// Open `section` in the sidebar that has it: plots and layout and the
    /// history on the left, the look on the right.
    pub(super) fn open_section(&mut self, section: FigureSection) {
        if section.is_layout() {
            self.layout_section = Some(section);
        } else {
            self.section = Some(section);
        }
    }
}

#[derive(Default)]
pub(super) struct Figures {
    controls: BTreeMap<u64, FigureControls>,
    /// The open section of the right sidebar: the figure's look.
    pub(super) section: Option<FigureSection>,
    /// The open section of the left sidebar: its plots and layout, and its
    /// history.
    pub(super) layout_section: Option<FigureSection>,
    pub(super) dialog: Option<CombineDialog>,
    view: Option<u64>,
    cache: Vec<CachedPart>,
    drawn: Option<Drawn>,
    pending: Option<Pending>,
    /// Why the figure could not be drawn, for the settings it was tried with.
    failed: Option<Failed>,
    export: Option<(PathBuf, mpsc::Receiver<Result<()>>)>,
    export_message: String,
    /// The room the shown figure's grid was laid out in, for the sketch.
    space: Option<LayoutSpace>,
}

impl Figures {
    pub(super) fn remove_view(&mut self, view: u64) {
        self.controls.remove(&view);
        if self.view == Some(view) {
            self.forget_drawing();
        }
    }

    /// Forget every prepared part, as when a dataset they link to changes.
    pub(super) fn forget_prepared(&mut self) {
        self.cache.clear();
        self.forget_drawing();
    }

    fn forget_drawing(&mut self) {
        self.view = None;
        self.drawn = None;
        self.pending = None;
        self.failed = None;
    }

    /// The finished drawing of these settings, to export, as
    /// [`export_ready`].
    fn exportable(
        &self,
        revision: Option<&str>,
        applied: &FigureSettings,
    ) -> std::result::Result<&Drawn, String> {
        export_ready(self.drawn.as_ref(), revision, applied)
    }

    /// The prepared part for these steps, if it is kept.
    fn cached(&self, revision: &str, part: &FigurePart) -> Option<Arc<PartCellResult>> {
        self.cache
            .iter()
            .find(|cached| {
                cached.revision == revision
                    && cached.layout == part.layout
                    && cached.steps == part.steps
            })
            .map(|cached| Arc::clone(&cached.cell))
    }

    /// What drawing a figure needs: for each cell, its kept part, or the
    /// part to prepare (which may still be shared by a tab or figure).
    fn plan(&self, revision: &str, settings: &FigureSettings) -> Planned {
        settings
            .parts
            .cells
            .iter()
            .map(|cell| {
                cell.as_ref()
                    .map(|part| self.cached(revision, part).ok_or_else(|| part.clone()))
            })
            .collect()
    }

    /// Keep what a drawing prepared, with the kept parts the figure still
    /// shows, for this revision.
    fn keep_prepared(
        &mut self,
        prepared: Vec<CachedPart>,
        revision: &str,
        settings: &FigureSettings,
    ) {
        self.cache.extend(prepared);
        self.cache.retain(|cached| {
            cached.revision == revision
                && settings
                    .parts
                    .parts()
                    .any(|part| part.layout == cached.layout && part.steps == cached.steps)
        });
    }
}

/// For each cell of a figure: its kept part, the part to prepare, or None
/// for a blank cell.
type Planned = Vec<Option<std::result::Result<Arc<PartCellResult>, FigurePart>>>;

/// The drawing job: prepare the parts not kept (taking any a tab or another
/// figure shares), then draw the figure.
fn draw_job(
    planned: Planned,
    workspace: &Path,
    revision: &Revision,
    shared: &SharedPlots,
    settings: &FigureSettings,
    dpi: f64,
) -> Result<Finished> {
    let mut prepared = Vec::new();
    let cells = planned
        .into_iter()
        .map(|cell| -> Result<PartCell> {
            records_check()?;
            Ok(match cell {
                None => PartCell::Blank,
                Some(found) => {
                    let result = match found {
                        Ok(cached) => cached,
                        Err(part) => {
                            let result = Arc::new(prepare_part(workspace, revision, &part, shared));
                            prepared.push(CachedPart {
                                revision: revision.id.clone(),
                                layout: part.layout,
                                steps: part.steps.clone(),
                                cell: Arc::clone(&result),
                            });
                            result
                        }
                    };
                    match &*result {
                        Ok(part) => PartCell::Ready(Arc::clone(part)),
                        Err(message) => PartCell::Problem(message.clone()),
                    }
                }
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let space = std::cell::Cell::new(None);
    let problems = std::cell::RefCell::new(Vec::new());
    let image = render_bitmap(
        &CombinedFigure {
            settings,
            cells: &cells,
            space: Some(&space),
            problems: Some(&problems),
        },
        dpi,
    )?;
    Ok((prepared, cells, image, space.get(), problems.into_inner()))
}

/// Draw a combined figure at `dpi`, at its canvas size, as its tab would:
/// for the help pages' figures.
#[cfg(test)]
pub(in crate::desktop) fn draw_figure(
    workspace: &Path,
    revision: &Revision,
    settings: &FigureSettings,
    dpi: f64,
) -> Result<egui::ColorImage> {
    let shared = SharedPlots::default();
    let cells: Vec<PartCell> = settings
        .parts
        .cells
        .iter()
        .map(|cell| match cell {
            None => Ok(PartCell::Blank),
            Some(part) => prepare_part(workspace, revision, part, &shared)
                .map(PartCell::Ready)
                .map_err(|message| anyhow::anyhow!(message)),
        })
        .collect::<Result<_>>()?;
    render_bitmap(
        &CombinedFigure {
            settings,
            cells: &cells,
            space: None,
            problems: None,
        },
        dpi,
    )
}

/// Prepare a part's plot: its table from its steps, then its series, or the
/// series a view tab or another figure already prepared for the same data.
pub(in crate::desktop) fn prepare_part(
    workspace: &Path,
    revision: &Revision,
    part: &FigurePart,
    shared: &SharedPlots,
) -> PartCellResult {
    prepare_part_with(revision, part, |table, settings| {
        shared.get_or_prepare(PlotData::new(&revision.id, table, settings), || {
            prepare_view_plot(workspace, revision, table, settings)
        })
    })
}

/// A view's plot axes as its schema describes them, without reading data:
/// its type, X (time when every X column is a time) and each column's unit.
/// An overlay cannot have panels, which is reported as the problem. None
/// when a column's type is known only from the data.
fn schema_axes(
    revision: &Revision,
    title: &str,
    history: &crate::table_view::TableHistory,
) -> Option<std::result::Result<PartAxes, String>> {
    let table = history.settings().ok()?;
    let plot = history.plot_settings();
    if plot.panel_variables().next().is_some() {
        return Some(Err(format!(
            "“{title}” has panels, which an overlay cannot have. Clear its Panel mode, or \
             choose Grid."
        )));
    }
    let general = &plot.general;
    let unit = |field: &String| (field.clone(), column_unit(revision, &table, field));
    let x = if general.plot_type == PlotType::Bar {
        PartX::Categories(general.x.first().cloned().unwrap_or_default())
    } else {
        let kinds = crate::query::table_field_kinds(revision, &table, &general.x).ok()?;
        if !kinds.is_empty()
            && kinds
                .iter()
                .all(|kind| *kind == crate::dataset::FieldKind::Timestamp)
        {
            PartX::Time
        } else {
            PartX::Numbers(general.x.iter().map(unit).collect())
        }
    };
    Some(Ok(PartAxes {
        title: title.to_owned(),
        plot_type: general.plot_type,
        x,
        y: general.y.iter().map(unit).collect(),
    }))
}

impl Desktop {
    fn figure_view(&self) -> Option<u64> {
        let doc = self.open.document.as_ref()?;
        (self.open.tab == Tab::Combined).then(|| doc.active_view())
    }

    /// Open views with a plot, to combine: (view, name, plot type, Y columns).
    fn plot_views(&self) -> Vec<PlotView> {
        let Some(doc) = &self.open.document else {
            return Vec::new();
        };
        doc.views()
            .into_iter()
            .filter(|(id, _, pane)| *id != 0 && *pane == ViewPane::Table)
            .map(|(id, name, _)| {
                let plot = doc.table_history(id).and_then(|history| {
                    let general = history.plot_settings().general;
                    (!general.x.is_empty() && !general.y.is_empty())
                        .then(|| (general.plot_type, general.y.join(", ")))
                });
                (id, name, plot)
            })
            .collect()
    }

    pub(super) fn open_combine_dialog(&mut self, preselected: Option<u64>) {
        self.open.figures.dialog = Some(CombineDialog {
            selected: preselected.into_iter().collect(),
            mode: FigureMode::Grid,
            different_x: false,
        });
    }

    pub(super) fn combine_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.open.figures.dialog.take() else {
            return;
        };
        let views = self.plot_views();
        // The ticked plots' axes, as the schema describes them, to check an
        // overlay before the figure is made. None for a plot whose columns'
        // types are known only from its data.
        let axes: Vec<Option<std::result::Result<PartAxes, String>>> =
            match (&self.open.document, &self.open.revision) {
                (Some(doc), Some(revision)) => views
                    .iter()
                    .filter(|(id, _, _)| dialog.selected.contains(id))
                    .map(|(id, name, _)| {
                        doc.table_history(*id)
                            .and_then(|history| schema_axes(revision, name, history))
                    })
                    .collect(),
                _ => Vec::new(),
            };
        let mut create = false;
        let modal = egui::Modal::new(egui::Id::new("combine_plots")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading("Combine plots");
            ui.weak("Choose the open views whose plots go into one figure.");
            ui.add_space(4.0);
            if views.is_empty() {
                ui.label("Open a Full or Simplified View with a plot first.");
            }
            egui::Grid::new("combine_views")
                .num_columns(3)
                .striped(true)
                .show(ui, |ui| {
                    for (id, name, plot) in &views {
                        let mut ticked = dialog.selected.contains(id);
                        let response = ui.add_enabled(
                            plot.is_some(),
                            egui::Checkbox::new(&mut ticked, name.as_str()),
                        );
                        let response = response.on_disabled_hover_text("This view has no plot yet");
                        if response.changed() {
                            if ticked {
                                dialog.selected.insert(*id);
                            } else {
                                dialog.selected.remove(id);
                            }
                        }
                        match plot {
                            Some((plot_type, y)) => {
                                ui.label(plot_type.label());
                                ui.weak(y);
                            }
                            None => {
                                ui.weak("No plot");
                                ui.label("");
                            }
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                for mode in FigureMode::ALL {
                    ui.radio_value(&mut dialog.mode, mode, mode.label());
                }
            });
            // An overlay is checked as the figure will check it.
            let mut problem = None;
            match dialog.mode {
                FigureMode::Grid => {
                    ui.weak("Each plot in its own cell, with its own axes.");
                }
                FigureMode::Overlay => {
                    ui.weak(
                        "One set of axes: line or scatter plots over the same kind of X, \
                         without panels, with at most two Y quantities.",
                    );
                    ui.checkbox(&mut dialog.different_x, "Overlay different X columns")
                        .on_hover_text(
                            "Allow plots whose X comes from differently named columns, such as \
                             two reference instruments, when they measure the same quantity",
                        );
                    if let Some(Err(issue)) = axes.iter().flatten().find(|axes| axes.is_err()) {
                        problem = Some(issue.clone());
                    } else if axes.iter().all(Option::is_some) && axes.len() >= 2 {
                        let known: Vec<PartAxes> =
                            axes.iter().flatten().flatten().cloned().collect();
                        match overlay_plan(&known, dialog.different_x) {
                            Ok(plan) => {
                                ui.label(plan.summary);
                            }
                            Err(issue) => problem = Some(issue),
                        }
                    } else if axes.iter().any(Option::is_none) {
                        ui.weak(
                            "Some columns' types are known only from the data; the figure \
                             checks them once drawn.",
                        );
                    }
                    if let Some(problem) = &problem {
                        ui.colored_label(ui.visuals().warn_fg_color, problem);
                    }
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                create = ui
                    .add_enabled(
                        dialog.selected.len() >= 2 && problem.is_none(),
                        egui::Button::new("Create"),
                    )
                    .on_disabled_hover_text(if dialog.selected.len() < 2 {
                        "Choose at least two plots"
                    } else {
                        "These plots cannot be overlaid; choose Grid, or other plots"
                    })
                    .clicked();
                ui.button("Cancel").clicked() || create
            })
            .inner
        });
        if create {
            if let Err(error) = self.create_figure(&dialog) {
                self.show_error(error);
            }
            return;
        }
        if !modal.inner && !modal.should_close() {
            self.open.figures.dialog = Some(dialog);
        }
    }

    fn create_figure(&mut self, dialog: &CombineDialog) -> Result<()> {
        let doc = self
            .open
            .document
            .as_mut()
            .context("Open a dataset first")?;
        let views = doc.views();
        let parts = views
            .iter()
            .filter(|(id, _, _)| dialog.selected.contains(id))
            .map(|(id, name, _)| {
                let history = doc.table_history(*id).context("Unknown view")?;
                Ok(FigurePart::from_history(name, history))
            })
            .collect::<Result<Vec<_>>>()?;
        let count = parts.len();
        let options = crate::combined::FigureOptions {
            mode: dialog.mode,
            different_x: dialog.mode == FigureMode::Overlay && dialog.different_x,
            ..Default::default()
        };
        let figure = doc.add_figure(FigureHistory::combine(parts, options)?)?;
        let name = doc
            .views()
            .into_iter()
            .find(|(id, _, _)| *id == figure)
            .map(|(_, name, _)| name)
            .unwrap_or_default();
        self.activate_view();
        self.open.figures.open_section(FigureSection::Parts);
        self.status = format!("Combined {count} plots as “{name}”.");
        self.error = false;
        Ok(())
    }

    /// Apply a change to a figure's steps, and show its section as the
    /// change leaves it.
    pub(super) fn apply_figure_action(&mut self, view: u64, action: FigureAction) -> Result<()> {
        let doc = self
            .open
            .document
            .as_mut()
            .context("Open a dataset first")?;
        let history = doc.figure_history_mut(view)?;
        // The step whose section to show, with the values it sets.
        let shown = match action {
            FigureAction::Apply(edit) => {
                history.apply(edit.clone())?;
                self.status = format!("{}.", edit.label());
                Some(edit)
            }
            FigureAction::Undo => {
                let edit = history.undo().cloned();
                self.status = edit
                    .as_ref()
                    .map_or_else(String::new, |edit| format!("Undid “{}”.", edit.label()));
                edit
            }
            FigureAction::Redo => {
                let edit = history.redo().cloned();
                self.status = edit
                    .as_ref()
                    .map_or_else(String::new, |edit| format!("Redid “{}”.", edit.label()));
                edit
            }
            FigureAction::RedoAll => {
                history.redo_all();
                self.status = "Redid every step.".into();
                None
            }
            FigureAction::GoBefore(index) => {
                history.go_before(index);
                self.status = format!("Now before step {}.", index + 1);
                history.edits().get(index).cloned()
            }
            FigureAction::Remove(index) => {
                history.remove(index)?;
                self.status = format!("Removed step {}.", index + 1);
                None
            }
            FigureAction::BreakHistory => {
                let removed = history.break_history();
                self.status = format!("Removed {removed} undone steps.");
                None
            }
        };
        self.error = false;
        let settings = history.settings();
        let controls = self
            .open
            .figures
            .controls
            .entry(view)
            .or_insert_with(|| FigureControls::new(settings.clone()));
        // Sections left as applied follow the new settings; what is typed
        // but not applied stays. The step gone to shows its own values.
        let old = std::mem::replace(&mut controls.applied, settings.clone());
        let draft = &mut controls.draft;
        if draft.parts == old.parts {
            draft.parts.clone_from(&settings.parts);
        }
        if draft.options == old.options {
            draft.options.clone_from(&settings.options);
        }
        if draft.legend == old.legend {
            draft.legend.clone_from(&settings.legend);
        }
        if draft.visual == old.visual {
            draft.visual.clone_from(&settings.visual);
        }
        if draft.canvas == old.canvas {
            draft.canvas.clone_from(&settings.canvas);
        }
        if let Some(edit) = &shown {
            edit.apply(draft);
            let section = FigureSection::of(edit);
            if section.is_layout() {
                self.open.figures.layout_section = Some(section);
            } else {
                self.open.figures.section = Some(section);
            }
        }
        controls.refresh_problem = None;
        Ok(())
    }

    /// The figure tab's central pane: the figure, drawn in the background.
    pub(super) fn show_combined(&mut self, ui: &mut egui::Ui) {
        let Some(view) = self.figure_view() else {
            return;
        };
        let (Some(doc), Some(revision)) = (&self.open.document, &self.open.revision) else {
            return;
        };
        let Some(history) = doc.figure_history(view) else {
            ui.weak("This figure is unavailable.");
            return;
        };
        let settings = history.settings();
        let figures = &mut self.open.figures;
        if figures.view != Some(view) {
            figures.forget_drawing();
            figures.view = Some(view);
        }
        let available = ui.available_size();
        let pixels_per_point = ui.ctx().pixels_per_point();
        let visual = &settings.visual;
        let fit = if visual.resize_preview {
            (available.x / visual.width as f32)
                .min(available.y / visual.height as f32)
                .clamp(0.05, 1.0)
        } else {
            1.0
        };
        let dpi = (96.0 * f64::from(pixels_per_point * fit)).round().max(8.0);

        // Collect a finished drawing.
        if let Some(pending) = &figures.pending {
            match pending.result.try_recv() {
                Ok(outcome) => {
                    let pending = figures.pending.take().unwrap();
                    match outcome {
                        Ok((prepared, cells, image, space, problems)) => {
                            figures.space = space.or(figures.space);
                            figures.keep_prepared(prepared, &revision.id, &pending.settings);
                            let texture = ui.ctx().load_texture(
                                "combined_figure",
                                image,
                                egui::TextureOptions::LINEAR,
                            );
                            figures.drawn = Some(Drawn {
                                revision: pending.revision.clone(),
                                settings: pending.settings.clone(),
                                dpi: pending.dpi,
                                texture,
                                cells,
                                problems,
                            });
                            figures.failed = None;
                        }
                        Err(error) => {
                            figures.failed = Some(Failed {
                                revision: pending.revision.clone(),
                                settings: pending.settings.clone(),
                                dpi: pending.dpi,
                                message: format!("{error:#}"),
                            });
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => figures.pending = None,
            }
        }
        // Draw again when the data, the settings or the resolution changed.
        let current = |drawn_revision: &str, drawn_settings: &FigureSettings, drawn_dpi: f64| {
            drawn_revision == revision.id && *drawn_settings == settings && drawn_dpi == dpi
        };
        let up_to_date = figures
            .drawn
            .as_ref()
            .is_some_and(|drawn| current(&drawn.revision, &drawn.settings, drawn.dpi))
            || figures
                .failed
                .as_ref()
                .is_some_and(|failed| current(&failed.revision, &failed.settings, failed.dpi));
        let running = figures
            .pending
            .as_ref()
            .is_some_and(|pending| current(&pending.revision, &pending.settings, pending.dpi));
        if !up_to_date && !running {
            let planned = figures.plan(&revision.id, &settings);
            let workspace = doc.workspace.clone();
            let shared = self.shared_plots.clone();
            let keep_alive = self.open.project_workspace.clone();
            let revision_id = revision.id.clone();
            let revision = Arc::clone(revision);
            let cancel = Arc::new(ReadCancellation::default());
            let token = Arc::clone(&cancel);
            let ctx = ui.ctx().clone();
            let (send, result) = mpsc::channel();
            let figure_settings = settings.clone();
            thread::spawn(move || {
                let _keep_alive = keep_alive;
                let outcome = token.run(|| {
                    draw_job(
                        planned,
                        &workspace,
                        &revision,
                        &shared,
                        &figure_settings,
                        dpi,
                    )
                });
                let _ = send.send(outcome);
                ctx.request_repaint();
            });
            figures.pending = Some(Pending {
                revision: revision_id,
                settings: settings.clone(),
                dpi,
                cancel,
                result,
            });
        }
        poll_export(figures);

        if let Some(drawn) = &figures.drawn {
            let size = drawn.texture.size_vec2() * (dpi / drawn.dpi) as f32 / pixels_per_point;
            let paint = |ui: &mut egui::Ui| {
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                let min = egui::emath::GuiRounding::round_to_pixels(rect.min, pixels_per_point);
                egui::Image::new(&drawn.texture).paint_at(ui, egui::Rect::from_min_size(min, size));
            };
            if let Some(failed) = &figures.failed {
                ui.colored_label(ui.visuals().error_fg_color, &failed.message);
            }
            if visual.resize_preview {
                paint(ui);
            } else {
                egui::ScrollArea::both()
                    .id_salt(("figure_preview", view))
                    .auto_shrink([false, false])
                    .show(ui, paint);
            }
        } else if let Some(failed) = &figures.failed {
            ui.weak(&failed.message);
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Preparing figure…");
            });
        }
    }

    /// The figure's settings in sections, and its history.
    /// A collapsed sidebar beside a figure: a button for each of its
    /// sections there. Returns whether one was chosen, to open the sidebar at.
    pub(super) fn figure_rail(&mut self, ui: &mut egui::Ui, look: bool) -> bool {
        let sections: &[(FigureSection, &'static str, SidebarTabColor)] = if look {
            &FigureSection::LOOK_TABS
        } else {
            &FigureSection::LAYOUT_TABS
        };
        let controls = self
            .figure_view()
            .and_then(|view| self.open.figures.controls.get(&view));
        let chosen = super::section_rail(ui, sections, |section| {
            controls.is_some_and(|controls| controls.unapplied(section))
        });
        if let Some(section) = chosen {
            self.open.figures.open_section(section);
        }
        chosen.is_some()
    }

    pub(super) fn figure_sidebar(&mut self, ui: &mut egui::Ui, with_settings: bool) {
        use FigureSection::*;
        let Some(view) = self.figure_view() else {
            return;
        };
        let Some(history) = self
            .open
            .document
            .as_ref()
            .and_then(|doc| doc.figure_history(view))
            .cloned()
        else {
            return;
        };
        let plot_views = self.plot_views();
        let layout_space = self.open.figures.space;
        let revision_id = self
            .open
            .revision
            .as_ref()
            .map(|revision| revision.id.clone());
        let idle = self.job.is_none();
        let figures = &mut self.open.figures;
        let (presets, preset_form) = (&mut self.style_presets, &mut self.preset_form);
        let mut preset_message = None;
        let controls = figures
            .controls
            .entry(view)
            .or_insert_with(|| FigureControls::new(history.settings()));
        if controls.applied != history.settings() {
            let style_item = controls.style_item;
            *controls = FigureControls::new(history.settings());
            controls.style_item = style_item;
        }
        // How the prepared parts would share axes, once prepared: as the
        // options are typed, and whether they can at all.
        let overlay_axes: Option<Vec<PartAxes>> = figures.drawn.as_ref().map(|drawn| {
            drawn
                .cells
                .iter()
                .zip(&drawn.settings.parts.cells)
                .filter_map(|(cell, part)| match (cell, part) {
                    (PartCell::Ready(prepared), Some(part)) => {
                        Some(part_axes(prepared, &part.title))
                    }
                    _ => None,
                })
                .collect()
        });
        let overlay_typed = overlay_axes
            .as_ref()
            .map(|axes| overlay_plan(axes, controls.draft.options.different_x));
        let overlay_possible = overlay_axes
            .as_ref()
            .is_some_and(|axes| overlay_plan(axes, true).is_ok());
        let mut action = None;
        let mut steps = None;
        let mut export_format = None;
        // The left sidebar has the figure's plots and layout and its
        // history; the right one its look.
        let sections: &[(FigureSection, &'static str, SidebarTabColor)] = if with_settings {
            &FigureSection::LOOK_TABS
        } else {
            &FigureSection::LAYOUT_TABS
        };
        let doc_views: Vec<(String, Option<Vec<TableEdit>>, TableLayout)> = self
            .open
            .document
            .as_ref()
            .map(|doc| {
                doc.views()
                    .into_iter()
                    .filter(|(_, _, pane)| *pane == ViewPane::Table)
                    .map(|(id, name, _)| {
                        let history = doc.table_history(id);
                        (
                            name,
                            history.map(|history| history.edits()[..history.cursor()].to_vec()),
                            history.map_or(TableLayout::Full, |history| history.layout()),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        // What each section holds, and the changes not yet applied.
        let unapplied: Vec<(FigureSection, &str)> = sections
            .iter()
            .filter(|(section, ..)| controls.unapplied(*section))
            .map(|&(section, label, _)| (section, label))
            .collect();
        let expanded = if with_settings {
            &mut figures.section
        } else {
            &mut figures.layout_section
        };
        let side = if with_settings {
            "figure look"
        } else {
            "figure layout"
        };
        let (open, discard) = super::unapplied_bar(ui, side, &unapplied);
        if open.is_some() {
            *expanded = open;
        }
        if discard {
            for (section, _) in &unapplied {
                controls.discard(*section);
            }
        }
        let headers: Vec<super::SidebarSection<FigureSection>> = sections
            .iter()
            .copied()
            .map(|tab| {
                let section = tab.0;
                let note = match section {
                    Parts => super::count_note(controls.applied.parts.part_count())
                        .map(|count| format!("{count} plots")),
                    History if history.cursor() < history.edits().len() => {
                        Some(format!("{} of {}", history.cursor(), history.edits().len()))
                    }
                    History => super::count_note(history.cursor()),
                    _ => None,
                };
                super::SidebarSection::from(tab)
                    .note(note)
                    .unapplied(controls.unapplied(section))
            })
            .collect();
        sidebar_sections(
            ui,
            ("figure_sections", view, with_settings),
            expanded,
            headers,
            |ui, section| match section {
                Parts => {
                    let parts = &mut controls.draft.parts;
                    ui.horizontal(|ui| {
                        ui.label("Columns");
                        let mut fixed = parts.columns.is_some();
                        ui.radio_value(&mut fixed, false, "Automatic");
                        ui.radio_value(&mut fixed, true, "Fixed");
                        if fixed {
                            let columns = parts.columns.get_or_insert(2);
                            ui.add(egui::DragValue::new(columns).range(1..=MAX_COLUMNS));
                        } else {
                            parts.columns = None;
                        }
                    });
                    let legend = (!controls.draft.legend.per_part
                        && controls.draft.legend.legend.show)
                        .then_some(controls.draft.legend.legend.position);
                    layout_sketch(ui, parts, &controls.draft.visual, legend, layout_space);
                    let count = parts.cells.len();
                    let mut moved = None;
                    let mut removed = None;
                    let mut refresh = None;
                    let mut letter = 0;
                    for (index, cell) in parts.cells.iter_mut().enumerate() {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            match cell {
                                Some(part) => {
                                    ui.horizontal(|ui| {
                                        ui.label(format!(
                                            "({})",
                                            crate::combined::part_letter(letter)
                                        ));
                                        ui.add(
                                            egui::TextEdit::singleline(&mut part.title)
                                                .desired_width(ui.available_width()),
                                        )
                                        .on_hover_text(
                                            "Escapes such as \\u00B2 (²) are written out; \
                                             a title stays on one line.",
                                        );
                                    });
                                    letter += 1;
                                    ui.weak(format!(
                                        "From “{}” · {} steps",
                                        part.source,
                                        part.steps.len()
                                    ));
                                    ui.horizontal(|ui| {
                                        ui.label("Spans");
                                        ui.add(
                                            egui::DragValue::new(&mut part.span)
                                                .range(1..=MAX_COLUMNS)
                                                .suffix(" col."),
                                        );
                                        if ui
                                            .small_button("Refresh")
                                            .on_hover_text(
                                                "Copy the steps of the view this plot came from \
                                                 again, to pick up its changes",
                                            )
                                            .clicked()
                                        {
                                            refresh = Some(index);
                                        }
                                    });
                                }
                                None => {
                                    ui.weak("Blank cell");
                                }
                            }
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(index > 0, egui::Button::new("◀").small())
                                    .on_hover_text("Earlier in the figure")
                                    .clicked()
                                {
                                    moved = Some((index, index - 1));
                                }
                                if ui
                                    .add_enabled(index + 1 < count, egui::Button::new("▶").small())
                                    .on_hover_text("Later in the figure")
                                    .clicked()
                                {
                                    moved = Some((index, index + 1));
                                }
                                if ui.small_button("Remove").clicked() {
                                    removed = Some(index);
                                }
                            });
                        });
                    }
                    if let Some((from, to)) = moved {
                        parts.cells.swap(from, to);
                    }
                    if let Some(index) = removed {
                        parts.cells.remove(index);
                    }
                    if let Some(index) = refresh {
                        if let Some(Some(part)) = parts.cells.get_mut(index) {
                            match doc_views.iter().find(|(name, _, _)| *name == part.source) {
                                Some((_, Some(edits), layout)) => {
                                    part.steps.clone_from(edits);
                                    part.layout = *layout;
                                    controls.refresh_problem = Some(format!(
                                        "Copied the steps of “{}” again. Apply to keep them.",
                                        part.source
                                    ));
                                }
                                _ => {
                                    controls.refresh_problem = Some(format!(
                                        "No open view is called “{}”. Open or rename it to \
                                         refresh this plot.",
                                        part.source
                                    ));
                                }
                            }
                        }
                    }
                    if let Some(note) = &controls.refresh_problem {
                        ui.weak(note);
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Add blank cell").clicked() {
                            parts.cells.push(None);
                        }
                        ui.menu_button("Add plot", |ui| {
                            for (id, name, plot) in &plot_views {
                                if ui
                                    .add_enabled(plot.is_some(), egui::Button::new(name.as_str()))
                                    .clicked()
                                {
                                    if let Some((_, Some(edits), layout)) =
                                        doc_views.iter().find(|(open, _, _)| open == name)
                                    {
                                        parts.cells.push(Some(FigurePart {
                                            title: name.clone(),
                                            source: name.clone(),
                                            layout: *layout,
                                            steps: edits.clone(),
                                            span: 1,
                                            kept: Default::default(),
                                        }));
                                    }
                                    let _ = id;
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                    let edit = FigureEdit::Parts {
                        parts: parts.clone(),
                    };
                    let valid = edit.validate();
                    if let Err(error) = &valid {
                        ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                    }
                    if ui
                        .add_enabled(
                            idle && valid.is_ok() && *parts != controls.applied.parts,
                            egui::Button::new("Apply plots and layout"),
                        )
                        .clicked()
                    {
                        action = Some(FigureAction::Apply(edit));
                    }
                }
                Options => {
                    let options = &mut controls.draft.options;
                    ui.label("Layout");
                    for mode in FigureMode::ALL {
                        let enabled = mode == FigureMode::Grid || overlay_possible;
                        let response = ui.add_enabled(
                            enabled || options.mode == mode,
                            egui::RadioButton::new(options.mode == mode, mode.label()),
                        );
                        if response.clicked() {
                            options.mode = mode;
                        }
                    }
                    if options.mode == FigureMode::Overlay {
                        ui.checkbox(&mut options.different_x, "Overlay different X columns")
                            .on_hover_text(
                                "Allow plots whose X comes from differently named columns, \
                                 such as two reference instruments, when their units agree",
                            );
                    }
                    match &overlay_typed {
                        Some(Ok(plan)) if options.mode == FigureMode::Overlay => {
                            ui.label(&plan.summary);
                        }
                        Some(Err(problem)) => {
                            ui.weak(problem);
                        }
                        _ => {}
                    }
                    ui.label("Labels");
                    egui::ComboBox::from_id_salt("figure_labels")
                        .selected_text(options.labels.label())
                        .show_ui(ui, |ui| {
                            for labels in PartLabels::ALL {
                                ui.selectable_value(&mut options.labels, labels, labels.label());
                            }
                        });
                    ui.checkbox(&mut options.share_x, "Share X range")
                        .on_hover_text(
                            "In a grid of time series: one time range for every plot, with \
                             dates only along the bottom of each column",
                        );
                    if ui
                        .add_enabled(
                            idle && *options != controls.applied.options,
                            egui::Button::new("Apply options"),
                        )
                        .clicked()
                    {
                        action = Some(FigureAction::Apply(FigureEdit::Options {
                            options: options.clone(),
                        }));
                    }
                }
                Legend => {
                    // An overlay's plots share one set of axes, so one legend.
                    let overlaid = controls.applied.options.mode == FigureMode::Overlay;
                    let legend = &mut controls.draft.legend;
                    ui.add_enabled(
                        !overlaid,
                        egui::Checkbox::new(&mut legend.per_part, "A legend for each plot"),
                    )
                    .on_hover_text(
                        "In a grid, each plot draws its own legend, with its own legend \
                         settings, instead of one legend for the figure",
                    )
                    .on_disabled_hover_text(
                        "An overlay has one legend, for the figure, as its plots share one \
                         set of axes",
                    );
                    if overlaid {
                        ui.weak("Overlaid plots have one legend for the figure.");
                    }
                    ui.add_enabled_ui(!legend.per_part || overlaid, |ui| {
                        ui.checkbox(&mut legend.legend.show, "Show legend");
                        ui.label("Legend position");
                        egui::ComboBox::from_id_salt("figure_legend_position")
                            .selected_text(legend.legend.position.label())
                            .show_ui(ui, |ui| {
                                for position in LegendPosition::ALL {
                                    ui.selectable_value(
                                        &mut legend.legend.position,
                                        position,
                                        position.label(),
                                    );
                                }
                            });
                        ui.horizontal(|ui| {
                            ui.label("Legend columns");
                            ui.add(egui::DragValue::new(&mut legend.legend.columns).range(1..=20));
                        });
                    });
                    if ui
                        .add_enabled(
                            idle && *legend != controls.applied.legend,
                            egui::Button::new("Apply legend"),
                        )
                        .clicked()
                    {
                        action = Some(FigureAction::Apply(FigureEdit::Legend {
                            legend: legend.clone(),
                        }));
                    }
                }
                Visual => {
                    visual_controls(ui, &mut controls.draft.visual);
                    let valid = controls.draft.visual.validate();
                    if let Err(error) = &valid {
                        ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                    }
                    if ui
                        .add_enabled(
                            idle && valid.is_ok()
                                && controls.draft.visual != controls.applied.visual,
                            egui::Button::new("Apply visual settings"),
                        )
                        .clicked()
                    {
                        action = Some(FigureAction::Apply(FigureEdit::Visual {
                            visual: controls.draft.visual.clone(),
                        }));
                    }
                }
                Canvas => {
                    let canvas = &mut controls.draft.canvas;
                    ui.weak("The background colour is set under Style.");
                    ui.checkbox(&mut canvas.major_grid, "Show major gridlines");
                    ui.checkbox(&mut canvas.minor_grid, "Show minor gridlines");
                    if ui
                        .add_enabled(
                            idle && *canvas != controls.applied.canvas,
                            egui::Button::new("Apply canvas settings"),
                        )
                        .clicked()
                    {
                        action = Some(FigureAction::Apply(FigureEdit::Canvas {
                            canvas: canvas.clone(),
                        }));
                    }
                }
                Style => {
                    let applied = &controls.applied;
                    match super::style_presets::preset_controls(
                        ui,
                        preset_form,
                        presets,
                        super::style_presets::Look {
                            style: &applied.style,
                            visual: &applied.visual,
                            canvas: &applied.canvas,
                        },
                        "figure",
                        idle,
                    ) {
                        Some(super::style_presets::PresetOutcome::Apply(preset, size)) => {
                            action = Some(FigureAction::Apply(FigureEdit::Look { preset, size }));
                        }
                        Some(other) => preset_message = Some(other),
                        None => {}
                    }
                    ui.separator();
                    let overlay = applied.options.mode == FigureMode::Overlay;
                    let parts: Vec<&PreparedPart> = figures
                        .drawn
                        .as_ref()
                        .map(|drawn| {
                            drawn
                                .cells
                                .iter()
                                .filter_map(|cell| match cell {
                                    PartCell::Ready(part) => Some(&**part),
                                    _ => None,
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let mut part_types: Vec<PlotType> = Vec::new();
                    for part in &parts {
                        let plot_type = part.settings.general.plot_type;
                        if !part_types.contains(&plot_type) {
                            part_types.push(plot_type);
                        }
                    }
                    if part_types.is_empty() {
                        part_types.push(PlotType::Line);
                    }
                    let components =
                        |pick: &dyn Fn(&PreparedPart) -> bool| parts.iter().any(|part| pick(part));
                    let automatic = PlotComponents::default();
                    let context = StyleContext {
                        plot_type: part_types[0],
                        time_x: components(&|part| matches!(part_axes(part, "").x, PartX::Time)),
                        shared_date: true,
                        legend: (!applied.legend.per_part || overlay) && applied.legend.legend.show,
                        panels: components(&|part| {
                            part.settings.panel_variables().next().is_some()
                        }),
                        background: applied.canvas.background,
                        font: applied.visual.font,
                        axis_label_size: applied.visual.axis_label_size,
                        tick_label_size: applied.visual.tick_label_size,
                        legend_size: applied.visual.legend_size,
                        x_title: "",
                        y_title: "",
                        series: figure_series(&parts, overlay, controls.draft.style.series.palette),
                        marker_size: automatic.marker_size,
                        marker_opacity: automatic.marker_opacity,
                        band_opacity: automatic.band_opacity,
                        band: components(&|part| part.settings.components.band != ErrorBand::None),
                        step: components(&|part| {
                            part.settings.components.histogram == HistogramLayout::Step
                                || part.settings.components.histogram_view.is_curve()
                        }),
                        overlaid: false,
                        figure: true,
                        part_labels: applied.options.labels != PartLabels::None,
                        part_types,
                        references: components(&|part| !part.settings.references.lines.is_empty()),
                        colormap: parts
                            .iter()
                            .find(|part| part.settings.general.plot_type == PlotType::Heatmap)
                            .map_or(automatic.colormap, |part| part.settings.components.colormap),
                        horizontal: false,
                        bar_points: components(&|part| {
                            part.settings.general.plot_type == PlotType::Bar
                                && part.settings.components.bar_style
                                    == crate::plot_view::BarStyle::Points
                        }),
                        map_points: components(&|part| {
                            part.settings.general.plot_type == PlotType::Map
                                && part.settings.components.map_marks
                                    == crate::plot_view::MapMarks::Points
                        }),
                        map_tracks: components(&|part| {
                            part.settings.general.plot_type == PlotType::Map
                                && part.settings.components.map_marks
                                    == crate::plot_view::MapMarks::Tracks
                        }),
                        // A figure's tick labels are worded by typing them.
                        x_ticks: &[],
                        y_ticks: &[],
                    };
                    ui.weak(
                        "Settings made here apply to every plot in the figure, over the plot's \
                         own; those left automatic keep each plot's.",
                    );
                    style_controls(
                        ui,
                        &mut controls.draft.style,
                        &mut controls.style_item,
                        &context,
                    );
                    let valid = controls.draft.style.validate();
                    if let Err(error) = &valid {
                        ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                controls.draft.style != Default::default(),
                                egui::Button::new("Reset all styles"),
                            )
                            .clicked()
                        {
                            controls.draft.style = Default::default();
                        }
                        if ui
                            .add_enabled(
                                idle && valid.is_ok()
                                    && controls.draft.style != controls.applied.style,
                                egui::Button::new("Apply style"),
                            )
                            .clicked()
                        {
                            action = Some(FigureAction::Apply(FigureEdit::Style {
                                style: Box::new(controls.draft.style.clone()),
                            }));
                        }
                    });
                }
                Export => {
                    ui.weak(
                        "Exports the figure as applied: PNG at the export DPI, SVG at the \
                         canvas size.",
                    );
                    // Only a finished drawing of the applied figure: its
                    // settings and its plots together.
                    // As `Figures::exportable`, on the field the open
                    // controls do not borrow.
                    let readiness = export_ready(
                        figures.drawn.as_ref(),
                        revision_id.as_deref(),
                        &controls.applied,
                    );
                    let ready = readiness.is_ok();
                    match &readiness {
                        Ok(_) => {}
                        Err(_)
                            if figures.drawn.as_ref().is_none_or(|drawn| {
                                drawn.settings != controls.applied
                                    || Some(drawn.revision.as_str()) != revision_id.as_deref()
                            }) =>
                        {
                            ui.weak("Drawing…");
                        }
                        Err(reason) => {
                            ui.colored_label(ui.visuals().warn_fg_color, reason);
                        }
                    }
                    ui.horizontal(|ui| {
                        for format in [ExportFormat::Png, ExportFormat::Svg] {
                            if ui
                                .add_enabled(
                                    ready && figures.export.is_none(),
                                    egui::Button::new(format!(
                                        "Export {}…",
                                        format.extension().to_uppercase()
                                    )),
                                )
                                .on_disabled_hover_text(
                                    "Exports the finished drawing of the applied figure, once \
                                     all its plots are drawn",
                                )
                                .clicked()
                            {
                                export_format = Some(format);
                            }
                        }
                    });
                    if !figures.export_message.is_empty() {
                        ui.label(&figures.export_message);
                    }
                }
                History => {
                    action = action.take().or(figure_history(ui, &history, idle));
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .add_enabled(idle, egui::Button::new("Export steps…"))
                            .clicked()
                        {
                            steps = Some(true);
                        }
                        if ui
                            .add_enabled(idle, egui::Button::new("Import steps…"))
                            .clicked()
                        {
                            steps = Some(false);
                        }
                    });
                }
            },
        );
        if let Some(format) = export_format {
            self.export_figure(ui.ctx(), view, format);
        }
        if let Some(export) = steps {
            let result = if export {
                self.export_figure_steps(view)
            } else {
                self.import_figure_steps_dialog()
            };
            if let Err(error) = result {
                self.show_error(error);
            }
        }
        if let Some(message) = preset_message {
            self.preset_message(message);
        }
        if let Some(action) = action {
            if let Err(error) = self.apply_figure_action(view, action) {
                self.show_error(error);
            }
        }
    }

    fn export_figure(&mut self, ctx: &egui::Context, view: u64, format: ExportFormat) {
        // The finished drawing of the applied figure, its settings and plots
        // together, so a change still being drawn cannot mix with the last.
        let applied = self
            .open
            .document
            .as_ref()
            .and_then(|doc| doc.figure_history(view))
            .map(FigureHistory::settings);
        let revision = self
            .open
            .revision
            .as_ref()
            .map(|revision| revision.id.as_str());
        let ready = match &applied {
            Some(applied) => self.open.figures.exportable(revision, applied),
            None => Err("This figure is unavailable.".to_owned()),
        };
        let drawn = match ready {
            Ok(drawn) => drawn,
            Err(reason) => {
                self.open.figures.export_message = reason;
                return;
            }
        };
        let settings = drawn.settings.clone();
        let extension = format.extension();
        let Some(mut path) = rfd::FileDialog::new()
            .set_title("Export figure")
            .add_filter(extension.to_uppercase(), &[extension])
            .set_file_name(format!("figure.{extension}"))
            .save_file()
        else {
            return;
        };
        if path
            .extension()
            .is_none_or(|current| !current.eq_ignore_ascii_case(extension))
        {
            path.set_extension(extension);
        }
        let cells: Vec<PartCell> = drawn.cells.clone();
        let (send, result) = mpsc::channel();
        let target = path.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            // Checked again as exported: at the canvas size, a plot that fit
            // the preview may not, and nothing is written then.
            let problems = std::cell::RefCell::new(Vec::new());
            let written = export(
                &CombinedFigure {
                    settings: &settings,
                    cells: &cells,
                    space: None,
                    problems: Some(&problems),
                },
                format,
                &target,
            );
            let _ = send.send(written);
            ctx.request_repaint();
        });
        self.open.figures.export_message = format!("Exporting {}…", path.display());
        self.open.figures.export = Some((path, result));
    }

    fn export_figure_steps(&mut self, view: u64) -> Result<()> {
        let history = self
            .open
            .document
            .as_ref()
            .and_then(|doc| doc.figure_history(view))
            .context("Unknown figure")?;
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export figure steps")
            .add_filter("JSON", &["json"])
            .set_file_name(format!("{}.json", self.open.view_name))
            .save_file()
        else {
            return Ok(());
        };
        let text = serde_json::to_string_pretty(&FigureSteps::from_history(history))?;
        std::fs::write(&path, text)
            .with_context(|| format!("Could not write {}", path.display()))?;
        self.status = format!("Saved the figure's steps to {}.", path.display());
        self.error = false;
        Ok(())
    }

    fn import_figure_steps_dialog(&mut self) -> Result<()> {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Import figure steps")
            .add_filter("JSON", &["json"])
            .pick_file()
        else {
            return Ok(());
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("Could not read {}", path.display()))?;
        self.import_figure_steps(&text, &path)?;
        Ok(())
    }

    /// Open exported figure steps as a new figure. Returns false when the
    /// text is not figure steps.
    pub(super) fn import_figure_steps(&mut self, text: &str, path: &Path) -> Result<bool> {
        let Some(steps) = FigureSteps::from_json(text)? else {
            return Ok(false);
        };
        let history = steps.history()?;
        let doc = self
            .open
            .document
            .as_mut()
            .context("Open a dataset first")?;
        doc.add_figure(history)?;
        self.activate_view();
        let file = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        self.status = format!("Imported {file} as {}.", self.open.view_name);
        self.error = false;
        Ok(true)
    }
}

/// The figure's layout as the drawing makes it: how many columns and rows,
/// each row's height, and a sketch of the cells, spans, blanks and legend at
/// the canvas's shape. Automatic columns follow the room the last drawing
/// had, so they match it.
fn layout_sketch(
    ui: &mut egui::Ui,
    parts: &mut crate::combined::FigureParts,
    visual: &crate::plot_view::PlotVisual,
    legend: Option<LegendPosition>,
    space: Option<LayoutSpace>,
) {
    let spans: Vec<u32> = parts
        .cells
        .iter()
        .map(|cell| cell.as_ref().map_or(1, |part| part.span))
        .collect();
    let total = spans.iter().sum::<u32>().max(1);
    let columns = match parts.columns {
        Some(columns) => Some(columns.clamp(1, total)),
        None => space.and_then(|space| automatic_columns(&spans, space.size, space.minimum)),
    };
    let Some(columns) = columns else {
        ui.weak("Automatic columns: shown once the figure is drawn.");
        return;
    };
    let (places, rows) = place(&spans, columns);
    ui.weak(format!(
        "{} · {columns} column{} × {rows} row{}",
        if parts.columns.is_some() {
            "Fixed"
        } else {
            "Automatic"
        },
        if columns == 1 { "" } else { "s" },
        if rows == 1 { "" } else { "s" },
    ));
    // Row heights, in proportion to each other.
    if rows > 1 {
        let mut heights: Vec<f64> = (0..rows as usize)
            .map(|row| parts.row_heights.get(row).copied().unwrap_or(1.0))
            .collect();
        ui.horizontal_wrapped(|ui| {
            ui.label("Row heights");
            for (row, height) in heights.iter_mut().enumerate() {
                ui.add(
                    egui::DragValue::new(height)
                        .range(0.01..=100.0)
                        .speed(0.05)
                        .max_decimals(2),
                )
                .on_hover_text(format!(
                    "Row {}'s share of the height, in proportion to the other rows",
                    row + 1
                ));
            }
        });
        if heights.iter().all(|height| *height == 1.0) {
            parts.row_heights.clear();
        } else {
            parts.row_heights = heights;
        }
    }
    // The sketch, at the canvas's shape.
    let width = ui.available_width();
    let height = (width * visual.height as f32 / visual.width.max(1) as f32).min(180.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let stroke = egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color());
    painter.rect_stroke(rect, 2.0, stroke, egui::StrokeKind::Inside);
    let mut grid = rect.shrink(3.0);
    if let Some(position) = legend {
        let strip = match position {
            LegendPosition::Left => {
                let strip = egui::Rect::from_min_size(
                    grid.min,
                    egui::vec2(grid.width() * 0.18, grid.height()),
                );
                grid.min.x = strip.max.x + 2.0;
                strip
            }
            LegendPosition::Right => {
                let strip = egui::Rect::from_min_max(
                    egui::pos2(grid.max.x - grid.width() * 0.18, grid.min.y),
                    grid.max,
                );
                grid.max.x = strip.min.x - 2.0;
                strip
            }
            LegendPosition::Top | LegendPosition::TopLeft | LegendPosition::TopRight => {
                let strip = egui::Rect::from_min_size(
                    grid.min,
                    egui::vec2(grid.width(), grid.height() * 0.12),
                );
                grid.min.y = strip.max.y + 2.0;
                strip
            }
            _ => {
                let strip = egui::Rect::from_min_max(
                    egui::pos2(grid.min.x, grid.max.y - grid.height() * 0.12),
                    grid.max,
                );
                grid.max.y = strip.min.y - 2.0;
                strip
            }
        };
        painter.rect_filled(strip, 2.0, ui.visuals().faint_bg_color);
        painter.text(
            strip.center(),
            egui::Align2::CENTER_CENTER,
            "legend",
            egui::FontId::proportional(10.0),
            ui.visuals().weak_text_color(),
        );
    }
    let tops = row_tops(&parts.row_heights, rows, 1000);
    let cell_width = grid.width() / columns as f32;
    let mut letter = 0;
    for (cell, &(row, column, span)) in parts.cells.iter().zip(&places) {
        let top = grid.min.y + grid.height() * tops[row as usize] as f32 / 1000.0;
        let bottom = grid.min.y + grid.height() * tops[row as usize + 1] as f32 / 1000.0;
        let left = grid.min.x + cell_width * column as f32;
        let cell_rect = egui::Rect::from_min_max(
            egui::pos2(left, top),
            egui::pos2(left + cell_width * span as f32, bottom),
        )
        .shrink(1.5);
        match cell {
            Some(_) => {
                painter.rect_filled(
                    cell_rect,
                    2.0,
                    ui.visuals().selection.bg_fill.gamma_multiply(0.5),
                );
                painter.text(
                    cell_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("({})", crate::combined::part_letter(letter)),
                    egui::FontId::proportional(11.0),
                    ui.visuals().strong_text_color(),
                );
                letter += 1;
            }
            None => {
                painter.rect_stroke(cell_rect, 2.0, stroke, egui::StrokeKind::Inside);
                painter.text(
                    cell_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "blank",
                    egui::FontId::proportional(10.0),
                    ui.visuals().weak_text_color(),
                );
            }
        }
    }
}

fn records_check() -> Result<()> {
    crate::records::check_cancelled()
}

fn poll_export(figures: &mut Figures) {
    let Some((path, result)) = &figures.export else {
        return;
    };
    let outcome = match result.try_recv() {
        Ok(outcome) => outcome,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => {
            Err(anyhow::anyhow!("Export stopped unexpectedly."))
        }
    };
    figures.export_message = match outcome {
        Ok(()) => format!("Saved {}", path.display()),
        Err(error) => format!("Could not export the figure. {error:#}"),
    };
    figures.export = None;
}

/// The figure's steps, with buttons to move through them.
fn figure_history(ui: &mut egui::Ui, history: &FigureHistory, idle: bool) -> Option<FigureAction> {
    let mut action = None;
    let cursor = history.cursor();
    for (index, edit) in history.edits().iter().enumerate() {
        ui.horizontal(|ui| {
            let removable = index > 0;
            if ui
                .add_enabled(idle && removable, egui::Button::new("×").small())
                .on_hover_text("Remove this step")
                .on_disabled_hover_text("The figure's first step holds its plots and stays")
                .clicked()
            {
                action = Some(FigureAction::Remove(index));
            }
            let text = format!("{}. {}", index + 1, edit.label());
            let label = if index < cursor {
                egui::RichText::new(text)
            } else {
                egui::RichText::new(text).weak()
            };
            if ui
                .add_enabled(idle, egui::Button::new(label).frame(false))
                .on_hover_text("Go to just before this step")
                .clicked()
            {
                action = Some(FigureAction::GoBefore(index));
            }
        });
    }
    let at_end = cursor == history.edits().len();
    if ui
        .add_enabled(idle, egui::SelectableLabel::new(at_end, "End"))
        .clicked()
    {
        action = Some(FigureAction::RedoAll);
    }
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(idle && cursor > 0, egui::Button::new("Undo"))
            .on_hover_text(ui.ctx().format_shortcut(&super::shortcuts::UNDO))
            .clicked()
        {
            action = Some(FigureAction::Undo);
        }
        if ui
            .add_enabled(idle && !at_end, egui::Button::new("Redo"))
            .on_hover_text(ui.ctx().format_shortcut(&super::shortcuts::REDO))
            .clicked()
        {
            action = Some(FigureAction::Redo);
        }
        if ui
            .add_enabled(idle && !at_end, egui::Button::new("Redo all"))
            .clicked()
        {
            action = Some(FigureAction::RedoAll);
        }
        if ui
            .add_enabled(idle && !at_end, egui::Button::new("Break history"))
            .on_hover_text("Delete the steps after the current one")
            .clicked()
        {
            action = Some(FigureAction::BreakHistory);
        }
    });
    action
}

#[cfg(test)]
mod tests {

    #[test]
    fn figure_sections_with_changes_not_applied_are_found_and_discarded() {
        let mut controls = FigureControls::new(FigureSettings::default());
        controls.draft.canvas.major_grid = !controls.draft.canvas.major_grid;
        assert!(controls.unapplied(FigureSection::Canvas));
        assert!(!controls.unapplied(FigureSection::Parts));
        assert!(!controls.unapplied(FigureSection::History));
        controls.discard(FigureSection::Canvas);
        assert!(controls.draft == controls.applied);
    }
    use super::*;
    use crate::{
        combined::{FigureOptions, FigureParts},
        ingest,
        model::Config,
        plot_view::{PlotEdit, PlotGeneral},
        table_view::TableHistory,
    };

    /// A part plotting PM2.5 as `plot_type`, grouped by room.
    fn part(title: &str, plot_type: PlotType, x: &str) -> FigurePart {
        let mut history = TableHistory::new(TableLayout::Full);
        history
            .push(TableEdit::Plot {
                edit: PlotEdit::General {
                    settings: PlotGeneral {
                        plot_type,
                        x: vec![x.into()],
                        y: vec!["particle-monitor_PM2.5".into()],
                        ..PlotGeneral::default()
                    },
                },
            })
            .unwrap();
        history
            .push(TableEdit::Plot {
                edit: PlotEdit::Grouping {
                    columns: ["identifier".to_owned()].into(),
                },
            })
            .unwrap();
        FigurePart::from_history(title, &history)
    }

    #[test]
    fn a_grid_figure_draws_each_part_in_its_cell() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let parts = [
            part("PM2.5 over time", PlotType::Line, "timestamp"),
            part("PM2.5 readings", PlotType::Histogram, "timestamp"),
            part("Spread", PlotType::Box, "identifier"),
        ];
        let mut wide = parts[0].clone();
        wide.span = 2;
        let mut settings = FigureSettings {
            parts: FigureParts {
                columns: Some(2),
                cells: vec![Some(wide), Some(parts[1].clone()), Some(parts[2].clone())],
                row_heights: Vec::new(),
            },
            options: FigureOptions {
                labels: PartLabels::LettersAndTitles,
                ..FigureOptions::default()
            },
            ..FigureSettings::default()
        };
        let shared = SharedPlots::default();
        let prepare = |settings: &FigureSettings| -> Vec<PartCell> {
            settings
                .parts
                .cells
                .iter()
                .map(|cell| match cell {
                    None => PartCell::Blank,
                    Some(part) => match prepare_part(&workspace, &revision, part, &shared) {
                        Ok(part) => PartCell::Ready(part),
                        Err(message) => PartCell::Problem(message),
                    },
                })
                .collect()
        };
        let cells = prepare(&settings);
        assert!(cells.iter().all(|cell| matches!(cell, PartCell::Ready(_))));
        let image = render_bitmap(
            &CombinedFigure {
                settings: &settings,
                cells: &cells,
                space: None,
                problems: None,
            },
            96.0,
        )?;
        {
            let path = temp.path().join("figure-first.png");
            export(
                &CombinedFigure {
                    settings: &settings,
                    cells: &cells,
                    space: None,
                    problems: None,
                },
                ExportFormat::Png,
                &path,
            )?;
            crate::desktop::reference_renders::check_png_file("figure-first.png", &path)?;
        }
        assert_eq!(image.size, [1000, 700]);
        // The wide part spans the top row; two parts share the bottom one.
        let inked = |x0: f64, x1: f64, y0: f64, y1: f64| {
            let [width, height] = image.size;
            ((y0 * height as f64) as usize..(y1 * height as f64) as usize).any(|y| {
                ((x0 * width as f64) as usize..(x1 * width as f64) as usize).any(|x| {
                    let pixel = image.pixels[y * width + x];
                    pixel.r() < 150 && pixel.g() < 150
                })
            })
        };
        assert!(inked(0.4, 0.6, 0.1, 0.4));
        assert!(inked(0.1, 0.4, 0.6, 0.9) && inked(0.55, 0.85, 0.6, 0.9));
        // The parts' group keeps one colour: the same two colours appear in
        // every part (the identifiers).
        let parts: Vec<&PreparedPart> = cells
            .iter()
            .filter_map(|cell| match cell {
                PartCell::Ready(part) => Some(&**part),
                _ => None,
            })
            .collect();
        let colors = super::super::plot_render::combined::figure_colors(&parts, false);
        assert_eq!(colors[0], colors[1]);

        // A part that cannot be drawn says why in its cell, and the rest draw.
        let mut broken = parts_with_problem(&settings);
        broken.options.labels = PartLabels::Letters;
        let cells = prepare(&broken);
        assert!(matches!(cells[1], PartCell::Problem(ref message) if message.contains("no plot")));
        let problems = std::cell::RefCell::new(Vec::new());
        let image = render_bitmap(
            &CombinedFigure {
                settings: &broken,
                cells: &cells,
                space: None,
                problems: Some(&problems),
            },
            96.0,
        )?;
        // The drawing reports it, and an export is refused without writing,
        // in a grid and in an overlay, as PNG and as SVG.
        assert_eq!(problems.borrow().len(), 1);
        assert!(
            problems.borrow()[0].starts_with("(b) Empty: "),
            "{problems:?}"
        );
        let mut overlaid = broken.clone();
        overlaid.options.mode = FigureMode::Overlay;
        for (settings, format) in [
            (&broken, ExportFormat::Png),
            (&overlaid, ExportFormat::Png),
            (&overlaid, ExportFormat::Svg),
        ] {
            let target = temp.path().join(format!("refused.{}", format.extension()));
            let refused = export(
                &CombinedFigure {
                    settings,
                    cells: &cells,
                    space: None,
                    problems: Some(&std::cell::RefCell::new(Vec::new())),
                },
                format,
                &target,
            )
            .unwrap_err()
            .to_string();
            assert!(
                refused.starts_with("The figure was not exported."),
                "{refused}"
            );
            assert!(!target.exists());
        }
        {
            settings.legend.per_part = false;
            for (name, settings) in [("grid", &settings), ("problem", &broken)] {
                let cells = prepare(settings);
                export(
                    &CombinedFigure {
                        settings,
                        cells: &cells,
                        space: None,
                        problems: None,
                    },
                    ExportFormat::Png,
                    &temp.path().join(format!("figure-{name}.png")),
                )?;
                crate::desktop::reference_renders::check_png_file(
                    &format!("figure-{name}.png"),
                    &temp.path().join(format!("figure-{name}.png")),
                )?;
            }
        }
        assert_eq!(image.size, [1000, 700]);
        Ok(())
    }

    /// Switching between two figures that share a part, through the path the
    /// figure tab draws with: each plot is prepared once, a figure keeps the
    /// parts it shows, and the shared plots give back the rest.
    #[test]
    fn switching_figures_prepares_each_plot_once() -> Result<()> {
        use super::super::shared_plots::ShareCounts;
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let [one, two, three] = [
            part("PM2.5 over time", PlotType::Line, "timestamp"),
            part("PM2.5 readings", PlotType::Histogram, "timestamp"),
            part("Spread", PlotType::Box, "identifier"),
        ];
        let figure = |parts: &[&FigurePart]| FigureSettings {
            parts: FigureParts {
                columns: None,
                cells: parts.iter().map(|part| Some((*part).clone())).collect(),
                row_heights: Vec::new(),
            },
            ..FigureSettings::default()
        };
        let first = figure(&[&one, &two]);
        let second = figure(&[&two, &three]);
        let shared = SharedPlots::default();
        shared.lock().set_budget(1 << 30);
        let mut figures = Figures::default();
        let mut show = |settings: &FigureSettings| -> Result<Vec<PartCell>> {
            let planned = figures.plan(&revision.id, settings);
            let (prepared, cells, _, _, _) =
                draw_job(planned, &workspace, &revision, &shared, settings, 96.0)?;
            figures.keep_prepared(prepared, &revision.id, settings);
            assert!(cells.iter().all(|cell| matches!(cell, PartCell::Ready(_))));
            Ok(cells)
        };
        let counts = |prepared, reused| ShareCounts { prepared, reused };
        let shown = show(&first)?;
        assert_eq!(shared.lock().counts(), counts(2, 0));
        // The second figure keeps the part it shares from the first.
        let other = show(&second)?;
        assert_eq!(shared.lock().counts(), counts(3, 0));
        let same = |a: &PartCell, b: &PartCell| match (a, b) {
            (PartCell::Ready(a), PartCell::Ready(b)) => Arc::ptr_eq(&a.plot, &b.plot),
            _ => false,
        };
        assert!(same(&shown[1], &other[0]));
        // Back to the first: the part the second dropped comes from the
        // shared plots, not prepared again.
        let back = show(&first)?;
        assert_eq!(shared.lock().counts(), counts(3, 1));
        assert!(same(&shown[0], &back[0]) && same(&shown[1], &back[1]));
        Ok(())
    }

    #[test]
    fn exports_wait_for_the_drawing_of_the_applied_figure() {
        let ctx = egui::Context::default();
        let first = FigureSettings::default();
        let mut edited = first.clone();
        edited.parts.columns = Some(3);
        let mut figures = Figures::default();
        let waits = |outcome: std::result::Result<&Drawn, String>| {
            outcome.is_err_and(|reason| reason.starts_with("Wait for the figure"))
        };
        assert!(waits(figures.exportable(Some("r1"), &first)));
        figures.drawn = Some(Drawn {
            revision: "r1".into(),
            settings: first.clone(),
            dpi: 96.0,
            texture: ctx.load_texture(
                "figure",
                egui::ColorImage::new([1, 1], egui::Color32::WHITE),
                egui::TextureOptions::default(),
            ),
            cells: Vec::new(),
            problems: Vec::new(),
        });
        assert!(figures.exportable(Some("r1"), &first).is_ok());
        // After an edit, the old drawing is not exported as the new figure.
        assert!(waits(figures.exportable(Some("r1"), &edited)));
        // Nor after the data changed, or with no dataset open.
        assert!(waits(figures.exportable(Some("r2"), &first)));
        assert!(waits(figures.exportable(None, &first)));
        // A drawing with a plot drawn as a message says why it is not
        // exported.
        figures.drawn.as_mut().unwrap().problems =
            vec!["These plots cannot share one set of axes.".into()];
        let Err(reason) = figures.exportable(Some("r1"), &first) else {
            panic!("a figure with a problem was ready to export");
        };
        assert!(reason.contains("cannot share one set of axes"), "{reason}");
    }

    /// The Combine plots dialog checks an overlay from the views' schema,
    /// before any data is read.
    #[test]
    fn the_combine_dialog_checks_overlays_from_the_schema() -> Result<()> {
        use crate::combined::{overlay_plan, PartX};
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let axes = |part: &FigurePart| -> Result<std::result::Result<PartAxes, String>> {
            Ok(schema_axes(&revision, &part.title, &part.history()?).expect("known types"))
        };
        let temperature = {
            let mut part = part("Temperature", PlotType::Line, "timestamp");
            let mut history = part.history()?;
            history.push(TableEdit::Plot {
                edit: PlotEdit::General {
                    settings: PlotGeneral {
                        plot_type: PlotType::Line,
                        x: vec!["timestamp".into()],
                        y: vec!["particle-monitor_Temperature".into()],
                        ..PlotGeneral::default()
                    },
                },
            })?;
            part.steps = FigurePart::from_history("Temperature", &history).steps;
            part
        };
        let pm = axes(&part("PM2.5", PlotType::Line, "timestamp"))?.unwrap();
        assert!(matches!(pm.x, PartX::Time));
        assert_eq!(pm.y[0].1.as_deref(), Some("µg/m³"));
        let warm = axes(&temperature)?.unwrap();
        let plan = overlay_plan(&[pm.clone(), warm], false).map_err(anyhow::Error::msg)?;
        assert_eq!(plan.right, [false, true]);
        // A time X and a numeric X are not one axis.
        let spread = axes(&part(
            "By temperature",
            PlotType::Scatter,
            "particle-monitor_Temperature",
        ))?
        .unwrap();
        assert!(matches!(spread.x, PartX::Numbers(_)));
        let refused = overlay_plan(&[pm, spread], true).unwrap_err();
        assert!(refused.contains("same kind of X"), "{refused}");
        // A plot with panels is refused by name.
        let mut history = part("Rooms", PlotType::Line, "timestamp").history()?;
        history.push(TableEdit::Plot {
            edit: PlotEdit::Panel {
                settings: crate::plot_view::PlotPanel {
                    enabled: true,
                    variables: vec!["identifier".into()],
                    columns: None,
                    order: Vec::new(),
                },
            },
        })?;
        let panels = schema_axes(&revision, "Rooms", &history)
            .unwrap()
            .unwrap_err();
        assert!(panels.contains("“Rooms” has panels"), "{panels}");
        Ok(())
    }

    fn parts_with_problem(settings: &FigureSettings) -> FigureSettings {
        let mut broken = settings.clone();
        if let Some(Some(part)) = broken.parts.cells.get_mut(1) {
            part.steps.clear();
            part.title = "Empty".into();
        }
        broken.parts.cells.insert(1, None);
        broken.parts.cells.swap(1, 2);
        broken
    }

    /// Timings for combined figures on a large dataset: run with
    /// `SWB_BENCH=path/to/dataset.swb cargo test --release bench_figures -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_figures() -> Result<()> {
        use crate::{
            project,
            query::forget_cached_aggregations,
            table_view::{
                Aggregation, CalendarComponent, CalendarGrouping, CompletenessScreen, Statistic,
                TimeBin, TimeUnit,
            },
        };
        use std::time::Instant;
        let Some(path) = std::env::var_os("SWB_BENCH") else {
            return Ok(());
        };
        let started = Instant::now();
        let (doc, revision, _workspace) = project::open_document(Path::new(&path))?;
        let rows: usize = revision
            .sources
            .iter()
            .flat_map(|source| &source.shards)
            .map(|shard| shard.rows)
            .sum();
        println!(
            "BENCH opened {} sources, {rows} rows in {:.1} s",
            revision.sources.len(),
            started.elapsed().as_secs_f64()
        );
        let co = "lascar_CO";
        let view = |title: &str, aggregate: Option<Aggregation>, plot: PlotGeneral, group: bool| {
            let mut history = TableHistory::new(TableLayout::Simplified);
            if let Some(specification) = aggregate {
                history
                    .push(TableEdit::Aggregate { specification })
                    .unwrap();
            }
            history
                .push(TableEdit::Plot {
                    edit: PlotEdit::General { settings: plot },
                })
                .unwrap();
            if group {
                history
                    .push(TableEdit::Plot {
                        edit: PlotEdit::Grouping {
                            columns: ["identifier".to_owned()].into(),
                        },
                    })
                    .unwrap();
            }
            FigurePart::from_history(title, &history)
        };
        let line = |x: &str, y: &str| PlotGeneral {
            plot_type: PlotType::Line,
            x: vec![x.into()],
            y: vec![y.into()],
            ..PlotGeneral::default()
        };
        let aggregation = |time: Option<TimeBin>, calendar: Option<CalendarGrouping>| Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec!["identifier".into()],
            values: vec![co.into()],
            statistics: vec![Statistic::Mean],
            time,
            calendar,
            completeness: Some(CompletenessScreen {
                interval: TimeBin {
                    field: "timestamp".into(),
                    amount: 1,
                    unit: TimeUnit::Hour,
                },
                minimum_percent: 75,
            }),
            events: None,
            threshold: None,
            empty_windows: false,
        };
        let raw = view("Raw CO", None, line("timestamp", co), true);
        let hourly = view(
            "Hourly CO",
            Some(aggregation(
                Some(TimeBin {
                    field: "timestamp".into(),
                    amount: 1,
                    unit: TimeUnit::Hour,
                }),
                None,
            )),
            line("window_start", &format!("{co}_mean")),
            true,
        );
        let by_hour = view(
            "CO by hour of day",
            Some(aggregation(
                None,
                Some(CalendarGrouping {
                    field: "timestamp".into(),
                    components: vec![CalendarComponent::HourOfDay],
                }),
            )),
            PlotGeneral {
                plot_type: PlotType::Scatter,
                ..line("hour_of_day", &format!("{co}_mean"))
            },
            false,
        );
        let workspace = doc.workspace.clone();
        // Prepared plots shared by tabs and figures, as the app keeps them
        // under the automatic background cap.
        let shared = SharedPlots::default();
        shared
            .lock()
            .set_budget(super::super::background::automatic_limit());
        let prepare = |part: &FigurePart| -> (f64, PartCell) {
            let started = Instant::now();
            let cell = match prepare_part(&workspace, &revision, part, &shared) {
                Ok(part) => PartCell::Ready(part),
                Err(message) => PartCell::Problem(message),
            };
            (started.elapsed().as_secs_f64(), cell)
        };
        let render = |settings: &FigureSettings, cells: &[PartCell]| -> Result<f64> {
            let started = Instant::now();
            render_bitmap(
                &CombinedFigure {
                    settings,
                    cells,
                    space: None,
                    problems: None,
                },
                96.0,
            )?;
            Ok(started.elapsed().as_secs_f64())
        };
        let figure = |parts: &[&FigurePart]| FigureSettings {
            parts: FigureParts {
                columns: None,
                cells: parts.iter().map(|part| Some((*part).clone())).collect(),
                row_heights: Vec::new(),
            },
            ..FigureSettings::default()
        };

        let cold = || {
            forget_cached_aggregations();
            shared.lock().clear();
        };
        let all = [&raw, &hourly, &by_hour];
        let prepare_all = |parts: &[&FigurePart]| -> (f64, Vec<PartCell>) {
            let started = Instant::now();
            let cells = parts.iter().map(|part| prepare(part).1).collect();
            (started.elapsed().as_secs_f64(), cells)
        };

        // Each view's own plot, as its tab prepares it from cold (the first
        // read of the raw data also warms the disk cache).
        for part in all {
            cold();
            let (seconds, cell) = prepare(part);
            if let PartCell::Problem(message) = &cell {
                println!("BENCH problem in {}: {message}", part.title);
            }
            println!("BENCH tab plot “{}”: {seconds:.2} s", part.title);
        }

        // The figure tab's own path: plan, prepare what is not kept (taking
        // shared plots), draw, keep what the figure shows.
        let mut figures = Figures::default();
        let mut show = |settings: &FigureSettings| -> Result<(f64, Vec<PartCell>)> {
            let started = Instant::now();
            let planned = figures.plan(&revision.id, settings);
            let (prepared, cells, _, _, _) =
                draw_job(planned, &workspace, &revision, &shared, settings, 96.0)?;
            figures.keep_prepared(prepared, &revision.id, settings);
            Ok((started.elapsed().as_secs_f64(), cells))
        };
        let counts = |shared: &SharedPlots| {
            let counts = shared.lock().counts();
            format!("{} prepared, {} reused", counts.prepared, counts.reused)
        };

        // First combine, right after the views' plots were shown in their
        // tabs (so they are shared), and from cold.
        cold();
        prepare_all(&all);
        let before = counts(&shared);
        let (shown, cells) = show(&figure(&all))?;
        println!(
            "BENCH first combine after the tabs: {shown:.2} s (tabs: {before}; then {})",
            counts(&shared)
        );
        let figures_cold = Figures::default();
        cold();
        let started = Instant::now();
        let planned = figures_cold.plan(&revision.id, &figure(&all));
        draw_job(planned, &workspace, &revision, &shared, &figure(&all), 96.0)?;
        println!(
            "BENCH first combine from cold: {:.2} s",
            started.elapsed().as_secs_f64()
        );

        // A layout-only edit: only drawing.
        let mut settings = figure(&all);
        settings.parts.columns = Some(1);
        settings.parts.row_heights = vec![2.0, 1.0, 1.0];
        settings.options.share_x = true;
        println!(
            "BENCH layout-only edit: draw {:.2} s",
            render(&settings, &cells)?
        );
        let (edit, _) = show(&settings)?;
        println!("BENCH layout-only edit through the figure tab: {edit:.2} s");

        // Switching to a second figure, which drops the raw part from the
        // figure's own keeping, and back: the shared plots give it back.
        let (switch, _) = show(&figure(&[&hourly, &by_hour]))?;
        println!(
            "BENCH switch to a second figure: {switch:.2} s ({})",
            counts(&shared)
        );
        let (again, _) = show(&figure(&all))?;
        println!("BENCH switch back: {again:.2} s ({})", counts(&shared));
        let (count, bytes) = {
            let plots = shared.lock();
            (plots.len(), plots.bytes())
        };
        println!(
            "BENCH shared: {count} plots, {:.0} MB",
            bytes as f64 / 1048576.0
        );
        Ok(())
    }
}
