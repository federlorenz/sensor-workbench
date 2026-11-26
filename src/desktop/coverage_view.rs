//! Coverages View tabs: each monitor's coverage of a measurement, as a map
//! of windows shaded by completeness and a summary, with the settings in
//! the left sidebar.
use super::{
    plot_render::{
        export, render_bitmap, series_colors, CellGrid, ExportFormat, Figure, PanelLayout,
        PreparedPlot, SeriesColors,
    },
    table_controls::heading,
    Desktop,
};
use anyhow::{Context, Result};
use eframe::egui;
use sensor_workbench::{
    coverage::{compute, Coverage, CoverageSettings},
    model::{Revision, ELAPSED},
    plot_style::PlotStyle,
    plot_view::{PlotComponents, PlotGeneral, PlotSettings, PlotType, PlotVisual},
    query::{table_field_kinds, view_columns},
    records::ReadCancellation,
    table_view::{TableHistory, TableLayout, TimeBasis, TimeUnit},
};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{mpsc, Arc},
    thread,
};

/// What a coverage was worked out for.
#[derive(Clone, Debug, PartialEq)]
struct Key {
    view: u64,
    revision: String,
    settings: CoverageSettings,
}

struct Done {
    key: Key,
    coverage: Arc<Coverage>,
    /// The map as a heatmap's prepared series.
    plot: Arc<PreparedPlot>,
}

struct Pending {
    key: Key,
    cancel: Arc<ReadCancellation>,
    result: mpsc::Receiver<Result<Coverage>>,
}

/// The map drawn, at a width in points.
struct Map {
    key: Key,
    width: u32,
    texture: egui::TextureHandle,
    grid: Option<CellGrid>,
}

/// A summary column to sort by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SortBy {
    #[default]
    Monitor,
    First,
    Last,
    Readings,
    Completeness,
    Complete,
}

#[derive(Default)]
pub(super) struct CoverageViews {
    /// The settings being edited, for a view.
    draft: Option<(u64, CoverageSettings)>,
    done: Option<Done>,
    pending: Option<Pending>,
    failed: Option<(Key, String)>,
    map: Option<Map>,
    sort: (SortBy, bool),
    message: String,
}

impl CoverageViews {
    /// Forget the open dataset's coverage.
    pub(super) fn clear(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.cancel.cancel();
        }
        *self = Self::default();
    }
}

/// The settings a coverage map is drawn with: a heatmap of completeness,
/// from 0 to 100%, its incomplete windows outlined.
fn map_settings(coverage: &Coverage, width: u32) -> (PlotSettings, PlotStyle) {
    let rows = coverage.monitors.len() as u32;
    let mut settings = PlotSettings {
        general: map_general(),
        ..PlotSettings::default()
    };
    settings.visual = PlotVisual {
        width: width.clamp(*PlotVisual::WIDTH.start(), *PlotVisual::WIDTH.end()),
        height: (150 + 22 * rows).clamp(*PlotVisual::HEIGHT.start(), *PlotVisual::HEIGHT.end()),
        ..settings.visual
    };
    settings.components = PlotComponents {
        color_min: "0".into(),
        color_max: "100".into(),
        cell_below: coverage.settings.minimum_percent.to_string(),
        ..PlotComponents::default()
    };
    let mut style = PlotStyle::default();
    let clock = match coverage.settings.time_basis {
        TimeBasis::SourceLocal => "source local time",
        TimeBasis::Utc => "UTC",
    };
    style.x_axis.title_text = Some(format!("Window start ({clock})"));
    style.y_axis.title_text = Some("Monitor".into());
    (settings, style)
}

fn map_general() -> PlotGeneral {
    PlotGeneral {
        plot_type: PlotType::Heatmap,
        x: vec!["window".into()],
        y: vec!["Completeness".into()],
        rows: vec!["monitor".into()],
        ..PlotGeneral::default()
    }
}

/// The value columns a coverage can count: the table's numbers.
fn measurements(revision: &Revision) -> Vec<String> {
    let Ok(settings) = TableHistory::new(TableLayout::Full).settings() else {
        return Vec::new();
    };
    let fields: Vec<String> = view_columns(revision, &settings)
        .available
        .into_iter()
        .filter(|field| field != ELAPSED)
        .collect();
    let Ok(kinds) = table_field_kinds(revision, &settings, &fields) else {
        return Vec::new();
    };
    fields
        .into_iter()
        .zip(kinds)
        .filter(|(_, kind)| *kind == sensor_workbench::dataset::FieldKind::Number)
        .map(|(field, _)| field)
        .collect()
}

fn measurement_label(measurement: &str) -> String {
    if measurement.trim().is_empty() {
        "Any reading".to_owned()
    } else {
        heading(measurement).to_owned()
    }
}

fn percent(value: Option<f64>) -> String {
    value.map_or_else(|| "—".to_owned(), |value| format!("{value:.1}%"))
}

impl Desktop {
    /// The coverage of the active Coverages View, worked out in the
    /// background when its settings or the dataset change.
    pub(super) fn show_coverage(&mut self, ui: &mut egui::Ui) {
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return;
        };
        let view = doc.active_view();
        let key = Key {
            view,
            revision: revision.id.clone(),
            settings: doc.coverage_settings(view),
        };
        let coverage = &mut self.coverage;
        if let Some(pending) = &coverage.pending {
            if let Ok(result) = pending.result.try_recv() {
                let pending = coverage.pending.take().expect("pending");
                match result {
                    Ok(done) => {
                        let plot = PreparedPlot::new(
                            vec![done.heatmap_series()],
                            map_general(),
                            vec![Some("%".into())],
                        );
                        coverage.done = Some(Done {
                            key: pending.key,
                            coverage: Arc::new(done),
                            plot: Arc::new(plot),
                        });
                        coverage.failed = None;
                    }
                    Err(error) => coverage.failed = Some((pending.key, format!("{error:#}"))),
                }
            }
        }
        let current = |known: Option<&Key>| known == Some(&key);
        let up_to_date = current(coverage.done.as_ref().map(|done| &done.key))
            || current(coverage.failed.as_ref().map(|(key, _)| key));
        let running = current(coverage.pending.as_ref().map(|pending| &pending.key));
        if !up_to_date && !running {
            if let Some(pending) = coverage.pending.take() {
                pending.cancel.cancel();
            }
            let workspace = doc.workspace.clone();
            let revision = Arc::clone(revision);
            let settings = key.settings.clone();
            let keep_alive = self.project_workspace.clone();
            let cancel = Arc::new(ReadCancellation::default());
            let token = Arc::clone(&cancel);
            let ctx = ui.ctx().clone();
            let (send, result) = mpsc::channel();
            thread::spawn(move || {
                let _keep_alive = keep_alive;
                let outcome = token.run(|| compute(&workspace, &revision, &settings));
                let _ = send.send(outcome);
                ctx.request_repaint();
            });
            coverage.pending = Some(Pending {
                key: key.clone(),
                cancel,
                result,
            });
        }
        if coverage.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Working out each monitor's coverage…");
            });
        }
        if let Some((failed, message)) = &coverage.failed {
            if failed == &key {
                ui.colored_label(ui.visuals().error_fg_color, message);
                return;
            }
        }
        let Some(done) = coverage.done.as_ref().filter(|done| done.key.view == view) else {
            return;
        };
        let shown = Arc::clone(&done.coverage);
        let plot = Arc::clone(&done.plot);
        let done_key = done.key.clone();
        if shown.monitors.is_empty() {
            ui.weak("No monitor has readings of this measurement.");
            return;
        }
        let settings = &shown.settings;
        let unit = match settings.window_unit {
            TimeUnit::Second => "second",
            TimeUnit::Minute => "minute",
            TimeUnit::Hour => "hour",
            TimeUnit::Day => "day",
            TimeUnit::Week => "week",
        };
        let window = if settings.window_amount == 1 {
            unit.to_owned()
        } else {
            format!("{} {unit}s", settings.window_amount)
        };
        ui.label(format!(
            "{}: {} monitors over {} windows of a {window}; a window is complete with {}% or \
             more of its expected readings.",
            measurement_label(&settings.measurement),
            shown.monitors.len(),
            shown.windows.len(),
            settings.minimum_percent,
        ));
        ui.horizontal_wrapped(|ui| {
            ui.label("Export:");
            for format in [ExportFormat::Png, ExportFormat::Svg] {
                let extension = format.extension();
                if ui
                    .button(format!("Map {}…", extension.to_uppercase()))
                    .clicked()
                {
                    let message = export_map(&shown, &plot, format);
                    self.coverage.message = message;
                }
            }
            for (label, name, windows) in [
                ("Summary CSV…", "coverage-summary.csv", false),
                ("Windows CSV…", "coverage-windows.csv", true),
            ] {
                if ui.button(label).clicked() {
                    let text = if windows {
                        shown.windows_csv()
                    } else {
                        shown.summary_csv()
                    };
                    self.coverage.message = save_csv(text, name);
                }
            }
        });
        if !self.coverage.message.is_empty() {
            ui.weak(&self.coverage.message);
        }
        egui::ScrollArea::both()
            .id_salt(("coverage", view))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.coverage_map(ui, &shown, &plot, &done_key);
                ui.add_space(8.0);
                self.coverage_summary(ui, &shown);
            });
    }

    /// The map, drawn to the pane's width, telling a cell's readings under
    /// the pointer.
    fn coverage_map(
        &mut self,
        ui: &mut egui::Ui,
        coverage: &Coverage,
        plot: &PreparedPlot,
        key: &Key,
    ) {
        let width = ui.available_width().max(1.0) as u32;
        let width = width.clamp(*PlotVisual::WIDTH.start(), *PlotVisual::WIDTH.end());
        let pixels_per_point = ui.ctx().pixels_per_point();
        let stale = self
            .coverage
            .map
            .as_ref()
            .is_none_or(|map| map.key != *key || map.width != width);
        if stale {
            let (settings, style) = map_settings(coverage, width);
            let grid = std::cell::Cell::new(None);
            let drawn = series_colors(plot, &[], &mut SeriesColors::default()).and_then(|colors| {
                let figure = Figure {
                    plot,
                    legend: &settings.legend,
                    visual: &settings.visual,
                    canvas: &settings.canvas,
                    panel_variables: &[],
                    panel_layout: PanelLayout {
                        grid: Some(&grid),
                        ..PanelLayout::default()
                    },
                    colors: &colors,
                    components: &settings.components,
                    axes: &settings.axes,
                    references: &settings.references,
                    style: &style,
                };
                render_bitmap(
                    &figure,
                    f64::from(PlotVisual::REFERENCE_DPI) * f64::from(pixels_per_point),
                )
            });
            match drawn {
                Ok(image) => {
                    let texture =
                        ui.ctx()
                            .load_texture("coverage_map", image, egui::TextureOptions::LINEAR);
                    self.coverage.map = Some(Map {
                        key: key.clone(),
                        width,
                        texture,
                        grid: grid.get(),
                    });
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                    return;
                }
            }
        }
        let Some(map) = &self.coverage.map else {
            return;
        };
        let size = map.texture.size_vec2() / pixels_per_point;
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::hover());
        egui::Image::new(&map.texture).paint_at(ui, rect);
        let Some(grid) = map.grid else {
            return;
        };
        if let Some(pointer) = response.hover_pos() {
            let share = (
                f64::from((pointer.x - rect.min.x) / rect.width()),
                f64::from((pointer.y - rect.min.y) / rect.height()),
            );
            if let Some((column, row)) = grid.cell_at(share) {
                if let (Some(monitor), Some(window)) = (
                    coverage.monitors.get(row),
                    coverage.window_names.get(column),
                ) {
                    let text = match monitor.cells.get(column).copied().flatten() {
                        Some(percent) => format!(
                            "{}\n{window}\n{} of {} expected readings ({percent:.1}%)",
                            monitor.label, monitor.counts[column], monitor.expected_in[column]
                        ),
                        None => format!("{}\n{window}\nOutside its readings", monitor.label),
                    };
                    response.on_hover_text_at_pointer(text);
                }
            }
        }
    }

    /// A row per monitor: its span, cadence, readings and complete windows,
    /// sorted by a column clicked.
    fn coverage_summary(&mut self, ui: &mut egui::Ui, coverage: &Coverage) {
        let minimum = coverage.settings.minimum_percent;
        let mut order: Vec<usize> = (0..coverage.monitors.len()).collect();
        let (by, descending) = self.coverage.sort;
        order.sort_by(|&a, &b| {
            let (a, b) = (&coverage.monitors[a], &coverage.monitors[b]);
            let ordering = match by {
                SortBy::Monitor => a.label.cmp(&b.label),
                SortBy::First => a.first.cmp(&b.first),
                SortBy::Last => a.last.cmp(&b.last),
                SortBy::Readings => a.readings.cmp(&b.readings),
                SortBy::Completeness => a
                    .percent
                    .unwrap_or(-1.0)
                    .total_cmp(&b.percent.unwrap_or(-1.0)),
                SortBy::Complete => {
                    let share = |monitor: &sensor_workbench::coverage::MonitorCoverage| {
                        let (windows, complete) = monitor.windows(minimum);
                        complete as f64 / windows.max(1) as f64
                    };
                    share(a).total_cmp(&share(b))
                }
            };
            if descending {
                ordering.reverse()
            } else {
                ordering
            }
        });
        let mut clicked = None;
        let header =
            |ui: &mut egui::Ui, text: &str, column: SortBy, clicked: &mut Option<SortBy>| {
                let arrow = match (by == column, descending) {
                    (true, false) => " ⏶",
                    (true, true) => " ⏷",
                    _ => "",
                };
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new(format!("{text}{arrow}")).strong())
                            .frame(false),
                    )
                    .on_hover_text("Sort by this column")
                    .clicked()
                {
                    *clicked = Some(column);
                }
            };
        egui::Grid::new("coverage_summary")
            .striped(true)
            .num_columns(7)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                header(ui, "Monitor", SortBy::Monitor, &mut clicked);
                header(ui, "First reading", SortBy::First, &mut clicked);
                header(ui, "Last reading", SortBy::Last, &mut clicked);
                ui.label(egui::RichText::new("Cadence").strong());
                header(ui, "Readings", SortBy::Readings, &mut clicked);
                header(ui, "Completeness", SortBy::Completeness, &mut clicked);
                header(ui, "Complete windows", SortBy::Complete, &mut clicked);
                ui.end_row();
                for index in order {
                    let monitor = &coverage.monitors[index];
                    ui.label(&monitor.label).on_hover_text(&monitor.identifier);
                    ui.label(&monitor.first_shown);
                    ui.label(&monitor.last_shown);
                    match monitor.cadence {
                        Some((cadence, origin)) => {
                            ui.label(format!("{} s", cadence as f64 / 1000.0))
                                .on_hover_text(format!(
                                    "From the {}",
                                    match origin.label() {
                                        "schema" => "schema's sampling_seconds",
                                        "measured" => "measurement's readings, measured at scan",
                                        _ => "monitor's rows",
                                    }
                                ));
                        }
                        None => {
                            ui.label("unknown");
                        }
                    }
                    ui.label(format!(
                        "{} of {}",
                        monitor.readings,
                        monitor
                            .expected
                            .map_or("?".to_owned(), |expected| format!("{expected}"))
                    ));
                    ui.label(percent(monitor.percent));
                    let (windows, complete) = monitor.windows(minimum);
                    ui.label(format!("{complete} of {windows}"));
                    ui.end_row();
                }
            });
        if let Some(column) = clicked {
            self.coverage.sort = if by == column {
                (column, !descending)
            } else {
                (column, false)
            };
        }
    }

    /// The active Coverages View's settings: what counts, the windows, the
    /// minimum, the rows' names and the monitors shown.
    pub(super) fn coverage_sidebar(&mut self, ui: &mut egui::Ui) {
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return;
        };
        let view = doc.active_view();
        let applied = doc.coverage_settings(view);
        if self
            .coverage
            .draft
            .as_ref()
            .is_none_or(|(draft_view, _)| *draft_view != view)
        {
            self.coverage.draft = Some((view, applied.clone()));
        }
        let revision = Arc::clone(revision);
        let Some((_, draft)) = &mut self.coverage.draft else {
            return;
        };
        egui::ScrollArea::vertical()
            .id_salt("coverage_settings")
            .show(ui, |ui| {
                ui.strong("Coverage");
                ui.label("Measurement");
                egui::ComboBox::from_id_salt("coverage_measurement")
                    .selected_text(measurement_label(&draft.measurement))
                    .width(ui.available_width() - 8.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut draft.measurement, String::new(), "Any reading")
                            .on_hover_text("A row logged, whatever it holds");
                        for field in measurements(&revision) {
                            let label = heading(&field).to_owned();
                            ui.selectable_value(&mut draft.measurement, field, label);
                        }
                    });
                ui.label("Window");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut draft.window_amount).range(1..=1000));
                    egui::ComboBox::from_id_salt("coverage_unit")
                        .selected_text(draft.window_unit.label())
                        .show_ui(ui, |ui| {
                            for unit in TimeUnit::ALL {
                                ui.selectable_value(&mut draft.window_unit, unit, unit.label());
                            }
                        });
                });
                ui.label("Minimum completeness");
                ui.add(
                    egui::DragValue::new(&mut draft.minimum_percent)
                        .range(0..=100)
                        .suffix(" %"),
                );
                ui.horizontal(|ui| {
                    ui.label("Clock");
                    egui::ComboBox::from_id_salt("coverage_clock")
                        .selected_text(draft.time_basis.label())
                        .show_ui(ui, |ui| {
                            for basis in [TimeBasis::SourceLocal, TimeBasis::Utc] {
                                ui.selectable_value(&mut draft.time_basis, basis, basis.label());
                            }
                        });
                });
                let tags = revision.ordered_tags();
                ui.separator();
                ui.label("Name rows by");
                for tag in &tags {
                    let mut chosen = draft.label_by.contains(tag);
                    if ui.checkbox(&mut chosen, heading(tag)).changed() {
                        if chosen {
                            draft.label_by.push(tag.clone());
                        } else {
                            draft.label_by.retain(|label| label != tag);
                        }
                    }
                }
                if draft.label_by.is_empty() {
                    ui.weak("None: rows are named by identifier.");
                }
                ui.separator();
                ui.label("Monitors");
                let all = "All monitors";
                egui::ComboBox::from_id_salt("coverage_filter")
                    .selected_text(if draft.filter_column.is_empty() {
                        all.to_owned()
                    } else {
                        format!("By {}", heading(&draft.filter_column))
                    })
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(draft.filter_column.is_empty(), all)
                            .clicked()
                        {
                            draft.filter_column.clear();
                            draft.filter_values.clear();
                        }
                        for tag in &tags {
                            if ui
                                .selectable_label(draft.filter_column == *tag, heading(tag))
                                .clicked()
                                && draft.filter_column != *tag
                            {
                                draft.filter_column.clone_from(tag);
                                draft.filter_values.clear();
                            }
                        }
                    });
                if !draft.filter_column.is_empty() {
                    let values: BTreeSet<&String> = revision
                        .sources
                        .iter()
                        .filter_map(|source| source.tags.get(&draft.filter_column))
                        .filter(|value| !value.is_empty())
                        .collect();
                    for value in values {
                        let mut chosen = draft.filter_values.contains(value);
                        if ui.checkbox(&mut chosen, value.as_str()).changed() {
                            if chosen {
                                draft.filter_values.push(value.clone());
                            } else {
                                draft.filter_values.retain(|kept| kept != value);
                            }
                        }
                    }
                    if draft.filter_values.is_empty() {
                        ui.weak("None ticked: every monitor.");
                    }
                }
                ui.separator();
                let changed = *draft != applied;
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(changed, egui::Button::new("Apply coverage settings"))
                        .clicked()
                    {
                        let settings = draft.clone();
                        if let Some(doc) = &mut self.document {
                            if let Err(error) = doc.set_coverage_settings(view, settings) {
                                self.status = format!("{error:#}");
                                self.error = true;
                            }
                        }
                    }
                    if ui
                        .add_enabled(changed, egui::Button::new("Revert"))
                        .clicked()
                    {
                        *draft = applied.clone();
                    }
                });
                ui.weak(
                    "Each monitor is expected to read once per cadence of the measurement \
                     (its sampling_seconds, else measured at scan, else the monitor's) from its \
                     first reading to its last; a blank value is not a reading.",
                );
            });
    }
}

/// Export the map at its canvas size, as PNG at the export DPI or as SVG.
fn export_map(coverage: &Coverage, plot: &PreparedPlot, format: ExportFormat) -> String {
    let extension = format.extension();
    let Some(mut path) = rfd::FileDialog::new()
        .set_title("Export coverage map")
        .add_filter(extension.to_uppercase(), &[extension])
        .set_file_name(format!("coverage.{extension}"))
        .save_file()
    else {
        return String::new();
    };
    if path
        .extension()
        .is_none_or(|current| !current.eq_ignore_ascii_case(extension))
    {
        path.set_extension(extension);
    }
    let (settings, style) = map_settings(coverage, 960);
    let written = series_colors(plot, &[], &mut SeriesColors::default()).and_then(|colors| {
        export(
            &Figure {
                plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout::default(),
                colors: &colors,
                components: &settings.components,
                axes: &settings.axes,
                references: &settings.references,
                style: &style,
            },
            format,
            &path,
        )
    });
    match written {
        Ok(()) => format!("Saved the map to {}.", path.display()),
        Err(error) => format!("Could not export the map. {error:#}"),
    }
}

fn save_csv(text: Result<String>, name: &str) -> String {
    let Some(mut path): Option<PathBuf> = rfd::FileDialog::new()
        .set_title("Export coverage")
        .add_filter("CSV", &["csv"])
        .set_file_name(name)
        .save_file()
    else {
        return String::new();
    };
    if path
        .extension()
        .is_none_or(|current| !current.eq_ignore_ascii_case("csv"))
    {
        path.set_extension("csv");
    }
    let written = text.and_then(|text| {
        std::fs::write(&path, text).with_context(|| format!("Could not write {}", path.display()))
    });
    match written {
        Ok(()) => format!("Saved {}.", path.display()),
        Err(error) => format!("{error:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sensor_workbench::{ingest, model::Config};
    use std::path::Path;

    #[test]
    fn the_map_outlines_incomplete_windows_and_finds_cells() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        // Two monitors every ten minutes from 09:00 to 11:50: the hall's
        // missing the whole of 10:00, the kitchen's complete.
        for (room, skip) in [("hall", true), ("kitchen", false)] {
            std::fs::create_dir_all(root.join("home").join(room))?;
            let mut body = String::from("timestamp,pm25\n");
            for minute in (540..=710).step_by(10) {
                if skip && (600..660).contains(&minute) {
                    continue;
                }
                body.push_str(&format!(
                    "2026-01-05T{:02}:{:02}:00Z,10\n",
                    minute / 60,
                    minute % 60
                ));
            }
            std::fs::write(root.join("home").join(room).join("monitor.csv"), body)?;
        }
        let workspace = temp.path().join("workspace");
        let revision = ingest::scan(
            &root,
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let coverage = compute(
            &workspace,
            &revision,
            &CoverageSettings {
                measurement: "particle-monitor_PM2.5".into(),
                window_unit: TimeUnit::Hour,
                label_by: vec!["room".into()],
                time_basis: TimeBasis::Utc,
                ..CoverageSettings::default()
            },
        )?;
        let plot = PreparedPlot::new(
            vec![coverage.heatmap_series()],
            map_general(),
            vec![Some("%".into())],
        );
        let (settings, style) = map_settings(&coverage, 720);
        let grid = std::cell::Cell::new(None);
        let colors = series_colors(&plot, &[], &mut SeriesColors::default())?;
        let image = render_bitmap(
            &Figure {
                plot: &plot,
                legend: &settings.legend,
                visual: &settings.visual,
                canvas: &settings.canvas,
                panel_variables: &[],
                panel_layout: PanelLayout {
                    grid: Some(&grid),
                    ..PanelLayout::default()
                },
                colors: &colors,
                components: &settings.components,
                axes: &settings.axes,
                references: &settings.references,
                style: &style,
            },
            96.0,
        )?;
        if let Some(out) = std::env::var_os("REVIEW_OUT") {
            let [width, height] = image.size;
            let bytes: Vec<u8> = image
                .pixels
                .iter()
                .flat_map(|p| [p.r(), p.g(), p.b()])
                .collect();
            let file =
                std::fs::File::create(std::path::PathBuf::from(out).join("coverage-map.png"))?;
            let mut encoder = png::Encoder::new(file, width as u32, height as u32);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(&bytes)?;
        }
        let grid = grid.get().expect("the map reports its cells");
        assert_eq!((grid.columns, grid.rows), (3, 2));
        let [width, height] = image.size;
        // A cell's middle, as shares of the drawing, finds it.
        let middle = |column: usize, row: usize| {
            (
                grid.left + (grid.right - grid.left) * (column as f64 + 0.5) / 3.0,
                grid.top + (grid.bottom - grid.top) * (row as f64 + 0.5) / 2.0,
            )
        };
        assert_eq!(grid.cell_at(middle(1, 0)), Some((1, 0)));
        assert_eq!(grid.cell_at((0.0, 0.0)), None);
        // Red outlines only in the hall's empty hour, the first row.
        let red_in = |column: usize, row: usize| {
            let (x0, y0) = (
                grid.left + (grid.right - grid.left) * column as f64 / 3.0,
                grid.top + (grid.bottom - grid.top) * row as f64 / 2.0,
            );
            let (x1, y1) = (
                x0 + (grid.right - grid.left) / 3.0,
                y0 + (grid.bottom - grid.top) / 2.0,
            );
            // A pixel in from the cell's edges, which neighbours share.
            let mut count = 0;
            for y in (y0 * height as f64) as usize + 1..(y1 * height as f64) as usize - 1 {
                for x in (x0 * width as f64) as usize + 1..(x1 * width as f64) as usize - 1 {
                    let pixel = image.pixels[y * width + x];
                    if pixel.r() > 180 && pixel.g() < 90 && pixel.b() < 90 {
                        count += 1;
                    }
                }
            }
            count
        };
        assert_eq!(coverage.monitors[0].label, "hall");
        assert!(red_in(1, 0) > 100, "{}", red_in(1, 0));
        for (column, row) in [(0, 0), (2, 0), (0, 1), (1, 1), (2, 1)] {
            assert_eq!(red_in(column, row), 0, "cell {column},{row}");
        }
        Ok(())
    }
}
