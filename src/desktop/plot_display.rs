use super::{
    background::{Kept, Part, Prepared},
    plot_render::{
        combined::prepare_view_plot, export, render_bitmap, series_colors, DrawnTicks,
        ExportFormat, Figure, LayoutSpace, MapWindow, PanelLayout, PreparedPlot, SeriesColors,
    },
    shared_plots::PlotData,
    Desktop,
};
use crate::{
    line_plot::validate_plot,
    plot_view::{
        PlotAxes, PlotCanvas, PlotComponents, PlotLegend, PlotReferences, PlotSettings, PlotVisual,
    },
    records::ReadCancellation,
};
use anyhow::Result;
use eframe::egui;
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
    /// The room the panels were laid out in.
    space: Option<LayoutSpace>,
    /// The tick labels drawn.
    ticks: DrawnTicks,
    /// The area a map shows.
    map_window: Option<MapWindow>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Appearance {
    legend: PlotLegend,
    visual: PlotVisual,
    canvas: PlotCanvas,
    panel_variables: Vec<String>,
    panel_columns: Option<u32>,
    panel_order: Vec<Option<crate::plot_view::PanelRef>>,
    components: PlotComponents,
    axes: PlotAxes,
    references: PlotReferences,
    style: crate::plot_style::PlotStyle,
}

impl Appearance {
    fn figure<'a>(
        &'a self,
        plot: &'a PreparedPlot,
        colors: &'a [plotters::style::RGBColor],
        space: Option<&'a std::cell::Cell<Option<LayoutSpace>>>,
        ticks: Option<&'a std::cell::RefCell<DrawnTicks>>,
        map_window: Option<&'a std::cell::Cell<Option<MapWindow>>>,
    ) -> Figure<'a> {
        Figure {
            plot,
            legend: &self.legend,
            visual: &self.visual,
            canvas: &self.canvas,
            panel_variables: &self.panel_variables,
            panel_layout: PanelLayout {
                columns: self.panel_columns,
                order: &self.panel_order,
                space,
                ticks,
                map_window,
                ..PanelLayout::default()
            },
            colors,
            components: &self.components,
            axes: &self.axes,
            references: &self.references,
            style: &self.style,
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
        let space = std::cell::Cell::new(None);
        let ticks = std::cell::RefCell::new(DrawnTicks::default());
        let map_window = std::cell::Cell::new(None);
        let image = render_bitmap(
            &self.figure(
                &data,
                &assigned,
                Some(&space),
                Some(&ticks),
                Some(&map_window),
            ),
            dpi,
        );
        Ok(Some(PlotFrame {
            data,
            image,
            colors: Some(colors),
            space: space.get(),
            ticks: ticks.into_inner(),
            map_window: map_window.get(),
        }))
    }
}

/// Draw a view's plot at `dpi`, at its canvas size, as the plot view would:
/// for the help pages' figures.
#[cfg(test)]
pub(super) fn draw_view(
    workspace: &std::path::Path,
    revision: &crate::model::Revision,
    history: &crate::table_view::TableHistory,
    dpi: f64,
) -> Result<egui::ColorImage> {
    let view = crate::render::ViewPlot::prepare(workspace, revision, history)?;
    super::plot_render::render_bitmap(&view.figure(), dpi)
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
    /// What `data`, or the plot being prepared, was prepared from.
    prepared: Option<Prepared>,
    /// The room the shown plot's panels were laid out in, so the panel
    /// designer previews them as drawn.
    panel_space: Option<LayoutSpace>,
    /// The tick labels the shown plot drew, for rewording under Style.
    ticks: DrawnTicks,
    /// The area the shown map shows, for fetching a background for it.
    map_window: Option<MapWindow>,
}

/// A plot kept for a view in the background, with its drawn preview.
pub(super) struct KeptPlot {
    data: Arc<PreparedPlot>,
    chart: Option<egui::TextureHandle>,
    chart_dpi: f64,
    appearance: Appearance,
    panel_space: Option<LayoutSpace>,
    ticks: DrawnTicks,
    map_window: Option<MapWindow>,
}

impl PlotDisplay {
    /// Hand over the shown plot to keep in the background, with its view,
    /// what it was prepared from and its size in bytes. Only a finished plot
    /// is handed over; the display is left empty either way.
    pub(super) fn take_for_background(&mut self) -> Option<(u64, Prepared, KeptPlot, usize)> {
        let kept = match (self.key, self.prepared.take(), self.data.take()) {
            (Some(key), Some(prepared), Some(data)) if self.pending.is_none() => {
                let chart_bytes = self
                    .chart
                    .as_ref()
                    .map_or(0, |chart| chart.size().into_iter().product::<usize>() * 4);
                let bytes = data.memory_bytes() + chart_bytes;
                Some((
                    key.view,
                    prepared,
                    KeptPlot {
                        data,
                        chart: self.chart.take(),
                        chart_dpi: self.chart_dpi,
                        appearance: self.appearance.clone(),
                        panel_space: self.panel_space.take(),
                        ticks: std::mem::take(&mut self.ticks),
                        map_window: self.map_window.take(),
                    },
                    bytes,
                ))
            }
            _ => None,
        };
        self.hide();
        kept
    }

    /// Show a plot kept in the background.
    fn restore(&mut self, prepared: Prepared, kept: KeptPlot) {
        self.pending = None;
        self.data = Some(kept.data);
        self.chart = kept.chart;
        self.chart_dpi = kept.chart_dpi;
        self.appearance = kept.appearance;
        self.panel_space = kept.panel_space;
        self.ticks = kept.ticks;
        self.map_window = kept.map_window;
        self.message.clear();
        self.prepared = Some(prepared);
    }

    /// The view whose plot is held, if any.
    pub(super) fn view(&self) -> Option<u64> {
        self.key.map(|key| key.view)
    }

    /// Whether `forget_stale` would drop the plot.
    pub(super) fn is_stale(&self, table: u64, settings: u64) -> bool {
        self.key
            .is_some_and(|key| key.table != table || key.settings != settings)
    }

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
        self.prepared = None;
        self.panel_space = None;
        self.ticks = DrawnTicks::default();
        self.map_window = None;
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
            let written = series_colors(&data, &appearance.panel_variables, &mut colors).and_then(
                |assigned| {
                    export(
                        &appearance.figure(&data, &assigned, None, None, None),
                        format,
                        &target,
                    )
                },
            );
            let _ = send.send(written);
            ctx.request_repaint();
        });
        self.export_message = format!("Exporting {}…", path.display());
        self.export = Some(Export { path, result });
    }

    /// The titles of the panels `view`'s plot shows, in sorted order, for
    /// designing their layout; empty while it has fewer than two or is not
    /// prepared.
    /// The room the shown plot's panels were laid out in, if it is `view`'s.
    pub(super) fn panel_space(&self, view: u64) -> Option<LayoutSpace> {
        self.panel_space
            .filter(|_| self.key.is_some_and(|key| key.view == view))
    }

    /// The area `view`'s shown map shows, and its width on screen.
    pub(super) fn map_window(&self, view: u64) -> Option<MapWindow> {
        self.map_window
            .filter(|_| self.key.is_some_and(|key| key.view == view))
    }

    /// The tick labels `view`'s shown plot drew, before any wording of their
    /// own; empty while it is not shown.
    pub(super) fn drawn_ticks(&self, view: u64) -> DrawnTicks {
        if self.key.is_some_and(|key| key.view == view) {
            self.ticks.clone()
        } else {
            DrawnTicks::default()
        }
    }

    pub(super) fn panel_keys(&self, view: u64) -> Vec<crate::plot_view::PanelKey> {
        match (&self.key, &self.data) {
            (Some(key), Some(data)) if key.view == view => {
                super::plot_render::panel_keys(data, &self.appearance.panel_variables)
            }
            _ => Vec::new(),
        }
    }

    /// The X columns `view`'s shown plot was prepared with and the names of
    /// its box or bar categories, in their own order; `None` while it is
    /// not shown.
    pub(super) fn plot_categories(&self, view: u64) -> Option<(Vec<String>, Vec<String>)> {
        match (&self.key, &self.data) {
            (Some(key), Some(data)) if key.view == view => {
                Some(super::plot_render::plot_categories(data))
            }
            _ => None,
        }
    }

    /// The legend's series of `view`'s shown plot, in their automatic order,
    /// with the colour each takes from `palette`; empty while it is not
    /// shown.
    pub(super) fn legend_series(
        &self,
        view: u64,
        palette: crate::plot_style::Palette,
    ) -> Vec<(String, [u8; 3])> {
        let (Some(key), Some(data)) = (&self.key, &self.data) else {
            return Vec::new();
        };
        if key.view != view {
            return Vec::new();
        }
        let panel_variables = &self.appearance.panel_variables;
        series_colors(data, panel_variables, &mut self.view_colors())
            .map(|colors| {
                super::plot_render::legend_series(data, &colors, panel_variables, palette)
                    .into_iter()
                    .map(|(key, color)| (key, [color.0, color.1, color.2]))
                    .collect()
            })
            .unwrap_or_default()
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
            panel_columns: settings.panel.columns,
            panel_order: settings.panel.order.clone(),
            components: settings.components.clone(),
            axes: settings.axes.clone(),
            references: settings.references.clone(),
            style: settings.style.clone(),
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
                if current {
                    self.panel_space = frame.space.or(self.panel_space);
                    self.ticks = frame.ticks;
                    self.map_window = frame.map_window;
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
    /// Keep the shown plot in the background, if it is finished.
    pub(super) fn keep_plot_in_background(&mut self) {
        if let Some((view, prepared, kept, bytes)) = self.open.plot_display.take_for_background() {
            self.background.keep(
                (self.open.id, view),
                Part::Plot,
                prepared,
                Kept::Plot(Box::new(kept)),
                bytes,
            );
        }
    }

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
        if self.open.plot_display.key != Some(key) {
            // Another view's plot is kept in the background.
            if self
                .open
                .plot_display
                .view()
                .is_some_and(|shown| shown != view)
            {
                self.keep_plot_in_background();
            }
            self.open.plot_display.hide();
            self.open.plot_display.key = Some(key);
            if let Err(error) = self.start_line_plot(ui.ctx(), view, available) {
                self.open.plot_display.message = format!("{error:#}");
            }
        }
        self.open.plot_display.poll(ui.ctx(), view);
        self.keep_series_colors(view);
        let plot = &mut self.open.plot_display;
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

    /// Keep the colours `view`'s plot gave its groups with the view, so it
    /// opens again, and the command line draws it, with the same colours.
    fn keep_series_colors(&mut self, view: u64) {
        let (Some(colors), Some(doc)) = (
            self.open.plot_display.colors.get(&view),
            &mut self.open.document,
        ) else {
            return;
        };
        if let Ok(history) = doc.table_history_mut(view) {
            if history.series_colors() != colors {
                history.set_series_colors(colors.clone());
            }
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
        let (Some(doc), Some(revision)) = (&self.open.document, &self.open.revision) else {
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
            self.open.plot_display.message = problems
                .general
                .into_iter()
                .chain(problems.grouping)
                .collect::<Vec<_>>()
                .join("\n");
            return Ok(());
        }
        let prepared = Prepared {
            revision: revision.id.clone(),
            table: table.settings.clone(),
            plot: Some(settings.clone()),
        };
        if let Some(Kept::Plot(kept)) =
            self.background
                .take((self.open.id, view), Part::Plot, &prepared)
        {
            self.open.plot_display.restore(prepared, *kept);
            self.open.plot_display.update_appearance(view, &settings);
            return Ok(());
        }
        self.open.plot_display.prepared = Some(prepared);
        self.open.plot_display.update_appearance(view, &settings);
        let workspace = doc.workspace.clone();
        let keep_alive = self.open.project_workspace.clone();
        let revision = Arc::clone(revision);
        // The colours the view's groups already have, this session or as
        // the view was saved.
        let colors = self
            .open
            .plot_display
            .colors
            .get(&view)
            .cloned()
            .unwrap_or_else(|| history.series_colors().clone());
        let dpi = self
            .open
            .plot_display
            .preview_dpi(available, ctx.pixels_per_point());
        let shared = self.shared_plots.clone();
        self.open.plot_display.pending = Some(Pending::start(
            ctx,
            self.open.plot_display.appearance.clone(),
            dpi,
            move |style| {
                let _keep_alive = keep_alive;
                // A figure, or another tab, may have prepared this already.
                let data = PlotData::new(&revision.id, &table.settings, &settings);
                let prepared = shared.get_or_prepare(data, || {
                    prepare_view_plot(&workspace, &revision, &table.settings, &settings)
                })?;
                match prepared {
                    Some(data) => style.draw(data, colors, dpi),
                    // Say why when it isn't plain: the rows have no times.
                    None => match crate::line_plot::untimed_plot(&revision, &settings) {
                        Some(reason) => anyhow::bail!("No data to plot: {reason}."),
                        None => Ok(None),
                    },
                }
            },
        ));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::DatasetState;
    use crate::table_view::TableSettings;

    #[test]
    fn a_finished_plot_moves_to_the_background_and_back() {
        let prepared = Prepared {
            revision: "r".into(),
            table: TableSettings::default(),
            plot: Some(PlotSettings::default()),
        };
        let mut display = PlotDisplay {
            key: Some(PlotKey {
                view: 7,
                table: 1,
                settings: 2,
            }),
            prepared: Some(prepared.clone()),
            data: Some(Arc::new(PreparedPlot::new(
                Vec::new(),
                Default::default(),
                Vec::new(),
            ))),
            chart_dpi: 120.0,
            ..PlotDisplay::default()
        };
        assert_eq!(display.view(), Some(7));
        assert!(display.is_stale(1, 3) && !display.is_stale(1, 2));
        let (view, kept_from, kept, bytes) = display.take_for_background().unwrap();
        assert!(view == 7 && kept_from == prepared && bytes == 0);
        // The display is empty afterwards, and an empty one hands over nothing.
        assert!(display.data.is_none() && display.key.is_none());
        assert!(display.take_for_background().is_none());

        display.restore(kept_from, kept);
        assert!(display.data.is_some() && display.prepared.is_some());
        assert_eq!(display.chart_dpi, 120.0);
    }

    /// The colours a view's plot gives its groups are kept with the view,
    /// and only written when they change.
    #[test]
    fn views_keep_the_colours_their_plot_gave() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut document, revision) = crate::demo::open(temp.path())?;
        let view = document.load_view("Help: PM2.5 by site")?;
        let history = document.table_history(view).unwrap();
        assert!(history.series_colors().is_empty());
        let picked = crate::render::ViewPlot::prepare(&document.workspace, &revision, history)?
            .series_colors()
            .clone();
        assert!(!picked.is_empty());
        let mut app = Desktop {
            open: DatasetState {
                document: Some(document),
                ..Default::default()
            },
            ..Desktop::default()
        };
        // Nothing drawn yet: nothing to keep.
        app.keep_series_colors(view);
        let kept = |app: &Desktop| {
            app.open
                .document
                .as_ref()
                .unwrap()
                .table_history(view)
                .unwrap()
                .series_colors()
                .clone()
        };
        assert!(kept(&app).is_empty());
        // Drawn: the view keeps them, and saving it keeps them too.
        app.open.plot_display.colors.insert(view, picked.clone());
        app.keep_series_colors(view);
        assert_eq!(kept(&app), picked);
        let doc = app.open.document.as_mut().unwrap();
        doc.save_view(view, "Kept", false)?;
        assert_eq!(doc.saved_table("Kept").unwrap().series_colors(), &picked);
        Ok(())
    }
}
