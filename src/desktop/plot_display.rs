use super::{
    plot_render::{
        export, render_bitmap, series_colors, ExportFormat, Figure, PreparedPlot, SeriesColors,
    },
    Desktop,
};
use anyhow::Result;
use eframe::egui;
use sensor_workbench::{
    line_plot::{column_unit, prepare_plot, validate_plot},
    plot_view::{
        PlotAxes, PlotCanvas, PlotComponents, PlotLegend, PlotReferences, PlotSettings, PlotVisual,
    },
    records::ReadCancellation,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{mpsc, Arc},
    thread,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct PlotKey {
    view: u64,
    table: u64,
    settings: u64,
}

struct PlotFrame {
    data: Arc<PreparedPlot>,
    image: Result<egui::ColorImage>,
    colors: Option<SeriesColors>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Appearance {
    legend: PlotLegend,
    visual: PlotVisual,
    canvas: PlotCanvas,
    panel_variables: Vec<String>,
    components: PlotComponents,
    axes: PlotAxes,
    references: PlotReferences,
}

impl Appearance {
    fn figure<'a>(
        &'a self,
        plot: &'a PreparedPlot,
        colors: &'a [plotters::style::RGBColor],
    ) -> Figure<'a> {
        Figure {
            plot,
            legend: &self.legend,
            visual: &self.visual,
            canvas: &self.canvas,
            panel_variables: &self.panel_variables,
            colors,
            components: &self.components,
            axes: &self.axes,
            references: &self.references,
        }
    }

    /// Colour the series for this appearance, then draw them.
    fn draw(
        &self,
        data: Arc<PreparedPlot>,
        mut colors: SeriesColors,
        dpi: f64,
    ) -> Result<Option<PlotFrame>> {
        let assigned = series_colors(&data, &self.panel_variables, &mut colors)?;
        let image = render_bitmap(&self.figure(&data, &assigned), dpi);
        Ok(Some(PlotFrame {
            data,
            image,
            colors: Some(colors),
        }))
    }
}

struct Pending {
    cancel: Arc<ReadCancellation>,
    appearance: Appearance,
    /// The resolution of the preview being drawn.
    dpi: f64,
    result: mpsc::Receiver<Result<Option<PlotFrame>>>,
}

impl Pending {
    fn start(
        ctx: &egui::Context,
        appearance: Appearance,
        dpi: f64,
        work: impl FnOnce(&Appearance) -> Result<Option<PlotFrame>> + Send + 'static,
    ) -> Self {
        let cancel = Arc::new(ReadCancellation::default());
        let token = Arc::clone(&cancel);
        let ctx = ctx.clone();
        let (send, result) = mpsc::channel();
        let snapshot = appearance.clone();
        thread::spawn(move || {
            let outcome = token.run(|| work(&snapshot));
            let _ = send.send(outcome);
            ctx.request_repaint();
        });
        Self {
            cancel,
            appearance,
            dpi,
            result,
        }
    }
}

struct Export {
    path: PathBuf,
    result: mpsc::Receiver<Result<()>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub(super) struct PlotDisplay {
    key: Option<PlotKey>,
    pending: Option<Pending>,
    data: Option<Arc<PreparedPlot>>,
    chart: Option<egui::TextureHandle>,
    /// The resolution `chart` was drawn at.
    chart_dpi: f64,
    message: String,
    export: Option<Export>,
    pub(super) export_message: String,
    appearance: Appearance,
    fixed_preview: bool,
    colors: BTreeMap<u64, SeriesColors>,
}

impl PlotDisplay {
    /// Drop a plot prepared for other table or plot settings.
    pub(super) fn forget_stale(&mut self, table: u64, settings: u64) {
        if self
            .key
            .is_some_and(|key| key.table != table || key.settings != settings)
        {
            self.hide();
        }
    }

    pub(super) fn hide(&mut self) {
        self.key = None;
        self.pending = None;
        self.data = None;
        self.chart = None;
        self.message.clear();
    }

    pub(super) fn remove_view(&mut self, view: u64) {
        if self.key.is_some_and(|key| key.view == view) {
            self.hide();
        }
        self.colors.remove(&view);
    }

    /// The resolution that shows the canvas at its display size with one bitmap
    /// pixel per screen pixel. Canvas sizes are reference pixels at 96 DPI, so
    /// 96 DPI times the screen's pixels per point draws it at full size; a
    /// resized preview scales that down to fit the pane.
    fn preview_dpi(&self, available: egui::Vec2, pixels_per_point: f32) -> f64 {
        let visual = &self.appearance.visual;
        let fit = if self.fixed_preview {
            1.0
        } else {
            (available.x / visual.width as f32)
                .min(available.y / visual.height as f32)
                .clamp(0.05, 1.0)
        };
        // Whole DPI keeps small layout changes from forcing a redraw.
        (f64::from(PlotVisual::REFERENCE_DPI) * f64::from(pixels_per_point * fit))
            .round()
            .max(8.0)
    }

    /// Export the plot as shown, in the background.
    pub(super) fn start_export(
        &mut self,
        ctx: &egui::Context,
        format: ExportFormat,
        path: PathBuf,
    ) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let appearance = self.appearance.clone();
        let mut colors = self.view_colors();
        let (send, result) = mpsc::channel();
        let ctx = ctx.clone();
        let target = path.clone();
        thread::spawn(move || {
            let written = series_colors(&data, &appearance.panel_variables, &mut colors)
                .and_then(|assigned| export(&appearance.figure(&data, &assigned), format, &target));
            let _ = send.send(written);
            ctx.request_repaint();
        });
        self.export_message = format!("Exporting {}…", path.display());
        self.export = Some(Export { path, result });
    }

    /// The colours already given to the shown view's groups.
    fn view_colors(&self) -> SeriesColors {
        self.key
            .and_then(|key| self.colors.get(&key.view).cloned())
            .unwrap_or_default()
    }

    pub(super) fn can_export(&self) -> bool {
        self.data.is_some() && self.chart.is_some() && self.export.is_none()
    }

    fn poll_export(&mut self) {
        let Some(job) = &self.export else {
            return;
        };
        let outcome = match job.result.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Export stopped unexpectedly."))
            }
        };
        self.export_message = match outcome {
            Ok(()) => format!("Saved {}", job.path.display()),
            Err(error) => format!("Could not export the plot. {error:#}"),
        };
        self.export = None;
    }

    pub(super) fn update_appearance(&mut self, view: u64, settings: &PlotSettings) {
        if !self.key.is_some_and(|key| key.view == view) {
            return;
        }
        self.fixed_preview = !settings.visual.resize_preview;
        // Preview sizing belongs to egui. It does not affect the rendered bitmap.
        let appearance = Appearance {
            legend: settings.legend.clone(),
            canvas: settings.canvas.clone(),
            panel_variables: settings.panel_variables().cloned().collect(),
            components: settings.components.clone(),
            axes: settings.axes.clone(),
            references: settings.references.clone(),
            visual: PlotVisual {
                resize_preview: true,
                ..settings.visual.clone()
            },
        };
        if self.appearance != appearance {
            self.appearance = appearance;
            self.chart = None;
            if self.data.is_some() {
                self.message.clear();
            }
        }
    }

    fn poll(&mut self, ctx: &egui::Context, view: u64) {
        let Some(job) = self.pending.as_ref() else {
            return;
        };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Plot rendering stopped unexpectedly."))
            }
        };
        let current = job.appearance == self.appearance;
        let dpi = job.dpi;
        self.pending = None;
        match result {
            Ok(Some(frame)) => {
                if let Some(colors) = frame.colors {
                    self.colors.insert(view, colors);
                }
                self.data = Some(frame.data);
                if current {
                    match frame.image {
                        Ok(image)
                            if image
                                .size
                                .into_iter()
                                .all(|side| side <= ctx.input(|i| i.max_texture_side)) =>
                        {
                            self.chart = Some(ctx.load_texture(
                                "line_plot",
                                image,
                                egui::TextureOptions::LINEAR,
                            ));
                            self.chart_dpi = dpi;
                        }
                        Ok(_) => {
                            self.message =
                                "Reduce the canvas size or DPI to fit your graphics device.".into()
                        }
                        Err(error) => self.message = format!("Could not draw plot. {error:#}"),
                    }
                }
            }
            Ok(None) => self.message = "No data to plot".into(),
            Err(error) => self.message = format!("Could not draw plot. {error:#}"),
        }
    }

    /// Redraw the prepared series when the appearance changed, or when the
    /// preview needs another resolution. A redraw at most runs at a time, and
    /// the next one starts when it finishes, so resizing the window stays smooth.
    fn redraw_appearance(&mut self, ctx: &egui::Context, dpi: f64) {
        let sharp = self.chart.is_some() && self.chart_dpi == dpi;
        if sharp || self.pending.is_some() || !self.message.is_empty() {
            return;
        }
        if let Some(data) = self.data.clone() {
            let colors = self.view_colors();
            self.pending = Some(Pending::start(
                ctx,
                self.appearance.clone(),
                dpi,
                move |style| style.draw(data, colors, dpi),
            ));
        }
    }
}

impl Desktop {
    pub(super) fn show_plot(&mut self, ui: &mut egui::Ui) {
        let Some(view) = self.selectable_display_view() else {
            return;
        };
        let key = PlotKey {
            view,
            table: self.table_session,
            settings: self.plot_generation,
        };
        let available = ui.available_size();
        let pixels_per_point = ui.ctx().pixels_per_point();
        if self.plot_display.key != Some(key) {
            self.plot_display.hide();
            self.plot_display.key = Some(key);
            if let Err(error) = self.start_line_plot(ui.ctx(), view, available) {
                self.plot_display.message = format!("{error:#}");
            }
        }
        let plot = &mut self.plot_display;
        plot.poll(ui.ctx(), view);
        plot.poll_export();
        let dpi = plot.preview_dpi(available, pixels_per_point);
        plot.redraw_appearance(ui.ctx(), dpi);
        if let Some(chart) = &plot.chart {
            // One bitmap pixel per screen pixel once the redraw at this
            // resolution arrives; until then the previous bitmap is scaled.
            let size = chart.size_vec2() * (dpi / plot.chart_dpi) as f32 / pixels_per_point;
            let paint = |ui: &mut egui::Ui| {
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                let min = egui::emath::GuiRounding::round_to_pixels(rect.min, pixels_per_point);
                egui::Image::new(chart).paint_at(ui, egui::Rect::from_min_size(min, size));
            };
            if plot.fixed_preview {
                egui::ScrollArea::both()
                    .id_salt(("plot_preview", view))
                    .auto_shrink([false, false])
                    .show(ui, paint);
            } else {
                paint(ui);
            }
        } else if plot.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Preparing plot…");
            });
        } else {
            ui.weak(&plot.message);
        }
    }

    fn start_line_plot(
        &mut self,
        ctx: &egui::Context,
        view: u64,
        available: egui::Vec2,
    ) -> Result<()> {
        let Some(table) = self.active_table_state() else {
            return Ok(());
        };
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return Ok(());
        };
        let Some(history) = doc.table_history(view) else {
            return Ok(());
        };
        let settings = history.plot_settings();
        let (fields, kinds) = table
            .selected_columns(revision)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let problems = validate_plot(fields, kinds, &settings);
        if !problems.is_empty() {
            self.plot_display.message = problems
                .general
                .into_iter()
                .chain(problems.grouping)
                .collect::<Vec<_>>()
                .join("\n");
            return Ok(());
        }
        self.plot_display.update_appearance(view, &settings);
        let workspace = doc.workspace.clone();
        let keep_alive = self.project_workspace.clone();
        let revision = Arc::clone(revision);
        let colors = self
            .plot_display
            .colors
            .get(&view)
            .cloned()
            .unwrap_or_default();
        let dpi = self
            .plot_display
            .preview_dpi(available, ctx.pixels_per_point());
        self.plot_display.pending = Some(Pending::start(
            ctx,
            self.plot_display.appearance.clone(),
            dpi,
            move |style| {
                let _keep_alive = keep_alive;
                let series = prepare_plot(&workspace, &revision, &table.settings, &settings)?;
                if series.is_empty() {
                    return Ok(None);
                }
                let y_units = settings
                    .general
                    .y
                    .iter()
                    .map(|field| column_unit(&revision, &table.settings, field))
                    .collect();
                let data = Arc::new(PreparedPlot::new(series, settings.general, y_units));
                style.draw(data, colors, dpi)
            },
        ));
        Ok(())
    }
}
