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
    LongestGap,
    Gaps,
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

fn unit_name(amount: u32, unit: TimeUnit) -> String {
    let unit = match unit {
        TimeUnit::Second => "second",
        TimeUnit::Minute => "minute",
        TimeUnit::Hour => "hour",
        TimeUnit::Day => "day",
        TimeUnit::Week => "week",
    };
    if amount == 1 {
        unit.to_owned()
    } else {
        format!("{amount} {unit}s")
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
        let window = unit_name(settings.window_amount, settings.window_unit);
        let rule = if settings.two_level {
            let inner = unit_name(settings.inner_amount, settings.inner_unit);
            format!(
                "a window is complete with {}% or more of its {inner}s complete, each at {}% \
                 or more of its expected readings",
                settings.minimum_percent, settings.inner_percent
            )
        } else {
            format!(
                "a window is complete with {}% or more of its expected readings",
                settings.minimum_percent
            )
        };
        ui.label(format!(
            "{}: {} monitors over {} windows of a {window}; {rule}.",
            measurement_label(&settings.measurement),
            shown.monitors.len(),
            shown.windows.len(),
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
            for (label, name, table) in [
                ("Summary CSV…", "coverage-summary.csv", 0),
                ("Windows CSV…", "coverage-windows.csv", 1),
                ("Gaps CSV…", "coverage-gaps.csv", 2),
            ] {
                if ui.button(label).clicked() {
                    let text = match table {
                        0 => shown.summary_csv(),
                        1 => shown.windows_csv(),
                        _ => shown.gaps_csv(),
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
                ui.add_space(8.0);
                coverage_gaps(ui, &shown);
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
                    let inner = monitor.inner.get(column).map(|(complete, spanned)| {
                        format!(
                            "\n{complete} of {spanned} {}s complete",
                            unit_name(coverage.settings.inner_amount, coverage.settings.inner_unit)
                        )
                    });
                    let text = match monitor.cells.get(column).copied().flatten() {
                        Some(_) if inner.is_some() => format!(
                            "{}\n{window}{}\n{} of {} expected readings",
                            monitor.label,
                            inner.unwrap_or_default(),
                            monitor.counts[column],
                            monitor.expected_in[column]
                        ),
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
                SortBy::LongestGap => {
                    let length = |monitor: &sensor_workbench::coverage::MonitorCoverage| {
                        monitor.longest_gap.map_or(0, |(start, end)| end - start)
                    };
                    length(a).cmp(&length(b))
                }
                SortBy::Gaps => a.gaps.cmp(&b.gaps),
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
            .num_columns(9)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                header(ui, "Monitor", SortBy::Monitor, &mut clicked);
                header(ui, "First reading", SortBy::First, &mut clicked);
                header(ui, "Last reading", SortBy::Last, &mut clicked);
                ui.label(egui::RichText::new("Cadence").strong());
                header(ui, "Readings", SortBy::Readings, &mut clicked);
                header(ui, "Completeness", SortBy::Completeness, &mut clicked);
                header(ui, "Complete windows", SortBy::Complete, &mut clicked);
                header(ui, "Longest gap", SortBy::LongestGap, &mut clicked);
                let gaps = format!(
                    "Gaps ≥ {}",
                    length(i64::from(coverage.settings.gap_minutes) * 60_000)
                );
                header(ui, &gaps, SortBy::Gaps, &mut clicked);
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
                    match monitor.longest_gap {
                        Some((start, end)) => {
                            ui.label(length(end - start)).on_hover_text(format!(
                                "From the reading at {} UTC to the next",
                                chrono::DateTime::from_timestamp_millis(start)
                                    .map_or_else(String::new, |time| {
                                        time.format("%Y-%m-%d %H:%M:%S").to_string()
                                    })
                            ));
                        }
                        None => {
                            ui.label("—");
                        }
                    }
                    ui.label(monitor.gaps.to_string());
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
                ui.checkbox(&mut draft.two_level, "Two-level rule")
                    .on_hover_text(
                        "A window counts its inner windows complete enough, such as a day with 18 \
                     of its 24 hours at 75% of their readings each",
                    );
                if draft.two_level {
                    ui.label("Inner window");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut draft.inner_amount).range(1..=1000));
                        egui::ComboBox::from_id_salt("coverage_inner_unit")
                            .selected_text(draft.inner_unit.label())
                            .show_ui(ui, |ui| {
                                for unit in TimeUnit::ALL {
                                    ui.selectable_value(&mut draft.inner_unit, unit, unit.label());
                                }
                            });
                    });
                    ui.label("Inner minimum");
                    ui.add(
                        egui::DragValue::new(&mut draft.inner_percent)
                            .range(0..=100)
                            .suffix(" %"),
                    );
                    ui.weak("The minimum completeness above is then the share of inner windows.");
                }
                ui.label("Shortest gap");
                ui.add(
                    egui::DragValue::new(&mut draft.gap_minutes)
                        .range(1..=100_000)
                        .suffix(" min"),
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

/// A length of time in days, hours, minutes and seconds, leaving out those
/// that are zero: "1 h", "5 h 10 min", "2 d 3 h".
fn length(millis: i64) -> String {
    let seconds = millis.max(0) / 1000;
    let parts = [
        (seconds / 86_400, "d"),
        (seconds / 3_600 % 24, "h"),
        (seconds / 60 % 60, "min"),
        (seconds % 60, "s"),
    ];
    let text: Vec<String> = parts
        .iter()
        .filter(|(amount, _)| *amount > 0)
        .map(|(amount, unit)| format!("{amount} {unit}"))
        .collect();
    if text.is_empty() {
        format!("{millis} ms")
    } else {
        text.join(" ")
    }
}

/// Every gap of at least the shortest gap's length: its monitor, the
/// readings either side on the map's clock, and its length.
fn coverage_gaps(ui: &mut egui::Ui, coverage: &Coverage) {
    const SHOWN: usize = 500;
    let shortest = length(i64::from(coverage.settings.gap_minutes) * 60_000);
    if coverage.gaps.is_empty() {
        ui.weak(format!("No gap of {shortest} or more between readings."));
        return;
    }
    ui.strong(format!(
        "Gaps of {shortest} or more between readings: {}",
        coverage.gaps.len()
    ));
    egui::Grid::new("coverage_gaps")
        .striped(true)
        .num_columns(4)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            for heading in ["Monitor", "Last reading before", "Next reading", "Length"] {
                ui.label(egui::RichText::new(heading).strong());
            }
            ui.end_row();
            for gap in coverage.gaps.iter().take(SHOWN) {
                let monitor = &coverage.monitors[gap.monitor];
                ui.label(&monitor.label).on_hover_text(&monitor.identifier);
                ui.label(&gap.start_shown);
                ui.label(&gap.end_shown);
                ui.label(length(gap.end - gap.start));
                ui.end_row();
            }
        });
    if coverage.gaps.len() > SHOWN {
        ui.weak(format!(
            "The first {SHOWN} are shown; Gaps CSV… exports all {}.",
            coverage.gaps.len()
        ));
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

    #[test]
    fn lengths_read_in_their_largest_units() {
        assert_eq!(length(3_600_000), "1 h");
        assert_eq!(length(18_600_000), "5 h 10 min");
        assert_eq!(length(97_200_000), "1 d 3 h");
        assert_eq!(length(45_000), "45 s");
        assert_eq!(length(400), "400 ms");
    }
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
