//! Combined figure tabs: the Combine plots window that makes them, the
//! figure on screen, and its sidebar sections and history.
use super::shared_plots::{PlotData, SharedPlots};
use super::{
    plot_controls::visual_controls,
    plot_render::{
        combined::{
            automatic_columns, part_axes, place, row_tops, CombinedFigure, PartCell, PreparedPart,
        },
        export, render_bitmap, ExportFormat, LayoutSpace, PreparedPlot,
    },
    sidebar_sections, Desktop, SidebarTabColor, Tab,
};
use anyhow::{Context, Result};
use eframe::egui;
use sensor_workbench::{
    combined::{
        overlay_plan, FigureEdit, FigureHistory, FigureMode, FigurePart, FigureSettings,
        FigureSteps, PartAxes, PartLabels, MAX_COLUMNS,
    },
    line_plot::{column_unit, prepare_plot},
    model::{Revision, ViewPane},
    plot_view::{LegendPosition, PlotType},
    records::ReadCancellation,
    table_view::{TableEdit, TableLayout},
};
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
    Export,
    History,
}

impl FigureSection {
    fn of(edit: &FigureEdit) -> Self {
        match edit {
            FigureEdit::Parts { .. } => Self::Parts,
            FigureEdit::Options { .. } => Self::Options,
            FigureEdit::Legend { .. } => Self::Legend,
            FigureEdit::Visual { .. } => Self::Visual,
            FigureEdit::Canvas { .. } => Self::Canvas,
        }
    }
}

/// The figure's sections as typed, and as applied.
struct FigureControls {
    draft: FigureSettings,
    applied: FigureSettings,
    /// Why a part could not be refreshed from its source, if it could not.
    refresh_problem: Option<String>,
}

impl FigureControls {
    fn new(settings: FigureSettings) -> Self {
        Self {
            draft: settings.clone(),
            applied: settings,
            refresh_problem: None,
        }
    }
}

/// The Combine plots window: the views ticked, and how to lay them out.
pub(super) struct CombineDialog {
    selected: BTreeSet<u64>,
    mode: FigureMode,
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

type PartCellResult = std::result::Result<Arc<PreparedPart>, String>;

struct Drawn {
    settings: FigureSettings,
    dpi: f64,
    texture: egui::TextureHandle,
    cells: Vec<PartCell>,
}

/// What a drawing job hands back: parts it prepared, the cells, the image,
/// and the room the grid was laid out in.
type Finished = (
    Vec<CachedPart>,
    Vec<PartCell>,
    egui::ColorImage,
    Option<LayoutSpace>,
);

/// An open view that can join a figure: its name, and its plot's type and
/// Y columns if it has a plot.
type PlotView = (u64, String, Option<(PlotType, String)>);

struct Pending {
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

#[derive(Default)]
pub(super) struct Figures {
    controls: BTreeMap<u64, FigureControls>,
    pub(super) section: Option<FigureSection>,
    pub(super) dialog: Option<CombineDialog>,
    view: Option<u64>,
    cache: Vec<CachedPart>,
    drawn: Option<Drawn>,
    pending: Option<Pending>,
    /// Why the figure could not be drawn, for the settings it was tried with.
    failed: Option<(FigureSettings, f64, String)>,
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

    fn forget_drawing(&mut self) {
        self.view = None;
        self.drawn = None;
        self.pending = None;
        self.failed = None;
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
}

/// Prepare a part's plot: its table from its steps, then its series, or the
/// series a view tab or another figure already prepared for the same data.
pub(in crate::desktop) fn prepare_part(
    workspace: &Path,
    revision: &Revision,
    part: &FigurePart,
    shared: &SharedPlots,
) -> PartCellResult {
    let prepare = || -> Result<Option<Arc<PreparedPart>>> {
        let history = part.history()?;
        let table = history.settings()?;
        let settings = history.plot_settings();
        let general = &settings.general;
        if general.x.is_empty() || general.y.is_empty() {
            anyhow::bail!("“{}” has no plot yet.", part.title);
        }
        let data = PlotData::new(&revision.id, &table, &settings);
        let Some(plot) = shared.get_or_prepare(data, || {
            let series = prepare_plot(workspace, revision, &table, &settings)?;
            if series.is_empty() {
                return Ok(None);
            }
            let units = general
                .y
                .iter()
                .map(|field| column_unit(revision, &table, field))
                .collect();
            Ok(Some(PreparedPlot::new(series, general.clone(), units)))
        })?
        else {
            return Ok(None);
        };
        let x_unit = general
            .x
            .first()
            .and_then(|field| column_unit(revision, &table, field));
        Ok(Some(Arc::new(PreparedPart {
            x_unit,
            plot,
            settings,
        })))
    };
    match prepare() {
        Ok(Some(part)) => Ok(part),
        Ok(None) => Err(format!("No data to plot for “{}”", part.title)),
        Err(error) => Err(format!("{error:#}")),
    }
}

impl Desktop {
    fn figure_view(&self) -> Option<u64> {
        let doc = self.document.as_ref()?;
        (self.tab == Tab::Combined).then(|| doc.active_view())
    }

    /// Open views with a plot, to combine: (view, name, plot type, Y columns).
    fn plot_views(&self) -> Vec<PlotView> {
        let Some(doc) = &self.document else {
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
        self.figures.dialog = Some(CombineDialog {
            selected: preselected.into_iter().collect(),
            mode: FigureMode::Grid,
        });
    }

    pub(super) fn combine_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.figures.dialog.take() else {
            return;
        };
        let views = self.plot_views();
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
            ui.weak(match dialog.mode {
                FigureMode::Grid => "Each plot in its own cell, with its own axes.",
                FigureMode::Overlay => {
                    "One set of axes: line or scatter plots over the same kind of X, or lines \
                     over a bar plot's categories, with at most two Y units. If the plots \
                     cannot share axes, the figure says why."
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                create = ui
                    .add_enabled(dialog.selected.len() >= 2, egui::Button::new("Create"))
                    .on_disabled_hover_text("Choose at least two plots")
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
            self.figures.dialog = Some(dialog);
        }
    }

    fn create_figure(&mut self, dialog: &CombineDialog) -> Result<()> {
        let doc = self.document.as_mut().context("Open a dataset first")?;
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
        let figure = doc.add_figure(FigureHistory::combine(parts, dialog.mode)?)?;
        let name = doc
            .views()
            .into_iter()
            .find(|(id, _, _)| *id == figure)
            .map(|(_, name, _)| name)
            .unwrap_or_default();
        self.activate_view();
        self.figures.section = Some(FigureSection::Parts);
        self.status = format!("Combined {count} plots as “{name}”.");
        self.error = false;
        Ok(())
    }

    /// Apply a change to a figure's steps, and show its section as the
    /// change leaves it.
    pub(super) fn apply_figure_action(&mut self, view: u64, action: FigureAction) -> Result<()> {
        let doc = self.document.as_mut().context("Open a dataset first")?;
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
            self.figures.section = Some(FigureSection::of(edit));
        }
        controls.refresh_problem = None;
        Ok(())
    }

    /// The figure tab's central pane: the figure, drawn in the background.
    pub(super) fn show_combined(&mut self, ui: &mut egui::Ui) {
        let Some(view) = self.figure_view() else {
            return;
        };
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return;
        };
        let Some(history) = doc.figure_history(view) else {
            ui.weak("This figure is unavailable.");
            return;
        };
        let settings = history.settings();
        let figures = &mut self.figures;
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
                        Ok((prepared, cells, image, space)) => {
                            figures.space = space.or(figures.space);
                            // Keep only the parts this figure shows, for this revision.
                            figures.cache.extend(prepared);
                            figures.cache.retain(|cached| {
                                cached.revision == revision.id
                                    && pending.settings.parts.parts().any(|part| {
                                        part.layout == cached.layout && part.steps == cached.steps
                                    })
                            });
                            let texture = ui.ctx().load_texture(
                                "combined_figure",
                                image,
                                egui::TextureOptions::LINEAR,
                            );
                            figures.drawn = Some(Drawn {
                                settings: pending.settings.clone(),
                                dpi: pending.dpi,
                                texture,
                                cells,
                            });
                            figures.failed = None;
                        }
                        Err(error) => {
                            figures.failed =
                                Some((pending.settings.clone(), pending.dpi, format!("{error:#}")));
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => figures.pending = None,
            }
        }
        // Draw again when the settings or the resolution changed.
        let current = |drawn_settings: &FigureSettings, drawn_dpi: f64| {
            *drawn_settings == settings && drawn_dpi == dpi
        };
        let up_to_date = figures
            .drawn
            .as_ref()
            .is_some_and(|drawn| current(&drawn.settings, drawn.dpi))
            || figures
                .failed
                .as_ref()
                .is_some_and(|(failed, failed_dpi, _)| current(failed, *failed_dpi));
        let running = figures
            .pending
            .as_ref()
            .is_some_and(|pending| current(&pending.settings, pending.dpi));
        if !up_to_date && !running {
            let cells: Vec<Option<std::result::Result<Arc<PartCellResult>, FigurePart>>> = settings
                .parts
                .cells
                .iter()
                .map(|cell| {
                    cell.as_ref().map(|part| {
                        figures
                            .cached(&revision.id, part)
                            .ok_or_else(|| part.clone())
                    })
                })
                .collect();
            let workspace = doc.workspace.clone();
            let shared = self.shared_plots.clone();
            let keep_alive = self.project_workspace.clone();
            let revision = Arc::clone(revision);
            let cancel = Arc::new(ReadCancellation::default());
            let token = Arc::clone(&cancel);
            let ctx = ui.ctx().clone();
            let (send, result) = mpsc::channel();
            let figure_settings = settings.clone();
            thread::spawn(move || {
                let _keep_alive = keep_alive;
                let outcome = token.run(|| {
                    let mut prepared = Vec::new();
                    let cells = cells
                        .into_iter()
                        .map(|cell| -> Result<PartCell> {
                            records_check()?;
                            Ok(match cell {
                                None => PartCell::Blank,
                                Some(found) => {
                                    let result = match found {
                                        Ok(cached) => cached,
                                        Err(part) => {
                                            let result = Arc::new(prepare_part(
                                                &workspace, &revision, &part, &shared,
                                            ));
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
                    let image = render_bitmap(
                        &CombinedFigure {
                            settings: &figure_settings,
                            cells: &cells,
                            space: Some(&space),
                        },
                        dpi,
                    )?;
                    Ok((prepared, cells, image, space.get()))
                });
                let _ = send.send(outcome);
                ctx.request_repaint();
            });
            figures.pending = Some(Pending {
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
            if let Some((_, _, message)) = &figures.failed {
                ui.colored_label(ui.visuals().error_fg_color, message);
            }
            if visual.resize_preview {
                paint(ui);
            } else {
                egui::ScrollArea::both()
                    .id_salt(("figure_preview", view))
                    .auto_shrink([false, false])
                    .show(ui, paint);
            }
        } else if let Some((_, _, message)) = &figures.failed {
            ui.weak(message);
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Preparing figure…");
            });
        }
    }

    /// The figure's settings in sections, and its history.
    pub(super) fn figure_sidebar(&mut self, ui: &mut egui::Ui, with_settings: bool) {
        use FigureSection::*;
        use SidebarTabColor::*;
        let Some(view) = self.figure_view() else {
            return;
        };
        let Some(history) = self
            .document
            .as_ref()
            .and_then(|doc| doc.figure_history(view))
            .cloned()
        else {
            return;
        };
        let plot_views = self.plot_views();
        let layout_space = self.figures.space;
        let idle = self.job.is_none();
        let figures = &mut self.figures;
        let controls = figures
            .controls
            .entry(view)
            .or_insert_with(|| FigureControls::new(history.settings()));
        if controls.applied != history.settings() {
            *controls = FigureControls::new(history.settings());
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
        let sections: Vec<(FigureSection, &'static str, SidebarTabColor)> = if with_settings {
            vec![
                (Parts, "Plots and layout", Teal),
                (Options, "Options", Purple),
                (Legend, "Legend", Amber),
                (Visual, "Visual", Blue),
                (Canvas, "Canvas", Green),
                (Export, "Export", Teal),
                (History, "History", Amber),
            ]
        } else {
            vec![(History, "History", Amber)]
        };
        let doc_views: Vec<(String, Option<Vec<TableEdit>>, TableLayout)> = self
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
        sidebar_sections(
            ui,
            ("figure_sections", view, with_settings),
            &mut figures.section,
            sections,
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
                                            sensor_workbench::combined::part_letter(letter)
                                        ));
                                        ui.add(
                                            egui::TextEdit::singleline(&mut part.title)
                                                .desired_width(ui.available_width()),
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
                    let legend = &mut controls.draft.legend;
                    ui.checkbox(&mut legend.per_part, "A legend for each plot")
                        .on_hover_text(
                            "Each plot draws its own legend, with its own legend settings, \
                             instead of one legend for the figure",
                        );
                    ui.add_enabled_ui(!legend.per_part, |ui| {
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
                    ui.horizontal(|ui| {
                        ui.label("Background colour");
                        ui.color_edit_button_srgb(&mut canvas.background);
                    });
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
                Export => {
                    ui.weak("Exports the figure as applied: PNG at the export DPI, SVG at the canvas size.");
                    ui.horizontal(|ui| {
                        for format in [ExportFormat::Png, ExportFormat::Svg] {
                            if ui
                                .add_enabled(
                                    figures.drawn.is_some() && figures.export.is_none(),
                                    egui::Button::new(format!(
                                        "Export {}…",
                                        format.extension().to_uppercase()
                                    )),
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
        if let Some(action) = action {
            if let Err(error) = self.apply_figure_action(view, action) {
                self.show_error(error);
            }
        }
    }

    fn export_figure(&mut self, ctx: &egui::Context, view: u64, format: ExportFormat) {
        let Some(drawn) = &self.figures.drawn else {
            return;
        };
        let Some(settings) = self
            .document
            .as_ref()
            .and_then(|doc| doc.figure_history(view))
            .map(FigureHistory::settings)
        else {
            return;
        };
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
            let written = export(
                &CombinedFigure {
                    settings: &settings,
                    cells: &cells,
                    space: None,
                },
                format,
                &target,
            );
            let _ = send.send(written);
            ctx.request_repaint();
        });
        self.figures.export_message = format!("Exporting {}…", path.display());
        self.figures.export = Some((path, result));
    }

    fn export_figure_steps(&mut self, view: u64) -> Result<()> {
        let history = self
            .document
            .as_ref()
            .and_then(|doc| doc.figure_history(view))
            .context("Unknown figure")?;
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export figure steps")
            .add_filter("JSON", &["json"])
            .set_file_name(format!("{}.json", self.view_name))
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
        let doc = self.document.as_mut().context("Open a dataset first")?;
        doc.add_figure(history)?;
        self.activate_view();
        let file = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        self.status = format!("Imported {file} as {}.", self.view_name);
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
    parts: &mut sensor_workbench::combined::FigureParts,
    visual: &sensor_workbench::plot_view::PlotVisual,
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
                    format!("({})", sensor_workbench::combined::part_letter(letter)),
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
    sensor_workbench::records::check_cancelled()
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
            .clicked()
        {
            action = Some(FigureAction::Undo);
        }
        if ui
            .add_enabled(idle && !at_end, egui::Button::new("Redo"))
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
    use super::*;
    use sensor_workbench::{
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
            },
            96.0,
        )?;
        if let Some(out) = std::env::var_os("REVIEW_OUT") {
            let out = PathBuf::from(out);
            std::fs::create_dir_all(&out)?;
            export(
                &CombinedFigure {
                    settings: &settings,
                    cells: &cells,
                    space: None,
                },
                ExportFormat::Png,
                &out.join("figure-first.png"),
            )?;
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
        let image = render_bitmap(
            &CombinedFigure {
                settings: &broken,
                cells: &cells,
                space: None,
            },
            96.0,
        )?;
        if let Some(out) = std::env::var_os("REVIEW_OUT") {
            let out = PathBuf::from(out);
            std::fs::create_dir_all(&out)?;
            settings.legend.per_part = false;
            for (name, settings) in [("grid", &settings), ("problem", &broken)] {
                let cells = prepare(settings);
                export(
                    &CombinedFigure {
                        settings,
                        cells: &cells,
                        space: None,
                    },
                    ExportFormat::Png,
                    &out.join(format!("figure-{name}.png")),
                )?;
            }
        }
        assert_eq!(image.size, [1000, 700]);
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
        use sensor_workbench::{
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

        // First combine, right after the views' plots were shown in their
        // tabs (so they are shared), and from cold.
        cold();
        prepare_all(&all);
        let (shown, cells) = prepare_all(&all);
        let drawn = render(&figure(&all), &cells)?;
        println!("BENCH first combine after the tabs: prepare {shown:.2} s, draw {drawn:.2} s");
        cold();
        let (seconds, _) = prepare_all(&all);
        println!("BENCH first combine from cold: prepare {seconds:.2} s");

        // A layout-only edit: only drawing.
        let mut settings = figure(&all);
        settings.parts.columns = Some(1);
        settings.parts.row_heights = vec![2.0, 1.0, 1.0];
        settings.options.share_x = true;
        println!(
            "BENCH layout-only edit: draw {:.2} s",
            render(&settings, &cells)?
        );

        // Switching to a second figure and back: the first figure's plots
        // are still shared.
        let (switch, other) = prepare_all(&[&hourly, &by_hour]);
        let drawn = render(&figure(&[&hourly, &by_hour]), &other)?;
        println!("BENCH switch to a second figure: prepare {switch:.2} s, draw {drawn:.2} s");
        let (again, back) = prepare_all(&all);
        let drawn = render(&figure(&all), &back)?;
        println!("BENCH switch back: prepare {again:.2} s, draw {drawn:.2} s");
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
