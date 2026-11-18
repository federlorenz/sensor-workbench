use super::{
    plot_render::{render_line, PreparedPlot, SeriesColors},
    Desktop,
};
use anyhow::Result;
use eframe::egui;
use sensor_workbench::{
    line_plot::{prepare_lines, validate_line},
    plot_view::{PlotCanvas, PlotLegend, PlotSettings, PlotVisual},
    records::ReadCancellation,
};
use std::{
    collections::BTreeMap,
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
}

struct Pending {
    cancel: Arc<ReadCancellation>,
    appearance: Appearance,
    result: mpsc::Receiver<Result<Option<PlotFrame>>>,
}

impl Pending {
    fn start(
        ctx: &egui::Context,
        appearance: Appearance,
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
            result,
        }
    }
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
    message: String,
    appearance: Appearance,
    fixed_preview: bool,
    colors: BTreeMap<u64, SeriesColors>,
}

impl PlotDisplay {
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

    fn redraw_appearance(&mut self, ctx: &egui::Context) {
        if self.chart.is_some() || self.pending.is_some() || !self.message.is_empty() {
            return;
        }
        if let Some(data) = self.data.clone() {
            self.pending = Some(Pending::start(ctx, self.appearance.clone(), move |style| {
                let image = render_line(
                    &data,
                    &style.legend,
                    &style.visual,
                    &style.canvas,
                    &style.panel_variables,
                );
                Ok(Some(PlotFrame {
                    data,
                    image,
                    colors: None,
                }))
            }));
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
        if self.plot_display.key != Some(key) {
            self.plot_display.hide();
            self.plot_display.key = Some(key);
            if let Err(error) = self.start_line_plot(ui.ctx(), view) {
                self.plot_display.message = format!("{error:#}");
            }
        }
        let plot = &mut self.plot_display;
        plot.poll(ui.ctx(), view);
        plot.redraw_appearance(ui.ctx());
        if let Some(chart) = &plot.chart {
            let size = chart.size_vec2();
            let available = ui.available_size();
            let logical_scale =
                PlotVisual::REFERENCE_DPI as f32 / plot.appearance.visual.dpi as f32;
            if plot.fixed_preview {
                egui::ScrollArea::both()
                    .id_salt(("plot_preview", view))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(egui::Image::new(chart).fit_to_exact_size(size * logical_scale));
                    });
            } else {
                let scale = (available.x / size.x)
                    .min(available.y / size.y)
                    .min(logical_scale);
                if scale > 0.0 {
                    ui.add(egui::Image::new(chart).fit_to_exact_size(size * scale));
                }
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

    fn start_line_plot(&mut self, ctx: &egui::Context, view: u64) -> Result<()> {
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
        let problems = validate_line(fields, kinds, &settings);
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
        let mut colors = self
            .plot_display
            .colors
            .get(&view)
            .cloned()
            .unwrap_or_default();
        self.plot_display.pending = Some(Pending::start(
            ctx,
            self.plot_display.appearance.clone(),
            move |style| {
                let _keep_alive = keep_alive;
                let series = prepare_lines(&workspace, &revision, &table.settings, &settings)?;
                if series.is_empty() {
                    return Ok(None);
                }
                let data = Arc::new(PreparedPlot::new(series, settings.general, &mut colors)?);
                let image = render_line(
                    &data,
                    &style.legend,
                    &style.visual,
                    &style.canvas,
                    &style.panel_variables,
                );
                Ok(Some(PlotFrame {
                    data,
                    image,
                    colors: Some(colors),
                }))
            },
        ));
        Ok(())
    }
}
