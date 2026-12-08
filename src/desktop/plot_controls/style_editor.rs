//! The Style section: every component the plot draws, listed by area, and
//! the colour, text, line and number settings of the one selected. A
//! setting left alone keeps the automatic look; changed components are
//! marked, and each can be reset.
use crate::desktop::plot_fonts;
use eframe::egui;
use sensor_workbench::{
    colormap::Colormap,
    plot_style::{
        check_date_format, AxisStyle, BoxStyle, Color, ColorBarStyle, Dash, HeatmapStyle,
        LegendStyle, LineLook, Marker, NumberFormat, Palette, PlotStyle, PointLook, ReferenceStyle,
        Rotation, ScatterStyle, SeriesLook, SeriesStyle, TextLook, Width,
    },
    plot_view::{PlotFont, PlotType},
};

/// A component of the plot, as the Style section lists it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::desktop) enum StyleItem {
    #[default]
    AllText,
    FigureBackground,
    PlotArea,
    Frame,
    MajorGrid,
    MinorGrid,
    Title,
    XAxis,
    XTickLabels,
    YAxis,
    YTickLabels,
    DateOffset,
    LegendBox,
    LegendEntries,
    LegendLabels,
    PanelTitles,
    AllSeries,
    /// The series at this place in the legend's automatic order.
    EachSeries(usize),
    LegendOrder,
    PartLabels,
    BoxParts,
    ScatterLines,
    HeatmapCells,
    ColorBar,
    ReferenceLines,
}

impl StyleItem {
    fn label(self) -> &'static str {
        match self {
            Self::AllText => "All text",
            Self::FigureBackground => "Figure background",
            Self::PlotArea => "Plot area background",
            Self::Frame => "Plot frame",
            Self::MajorGrid => "Major grid",
            Self::MinorGrid => "Minor grid",
            Self::Title => "Plot title",
            Self::XAxis => "X axis",
            Self::XTickLabels => "X tick labels",
            Self::YAxis => "Y axis",
            Self::YTickLabels => "Y tick labels",
            Self::DateOffset => "Shared date",
            Self::LegendBox => "Legend box",
            Self::LegendEntries => "Legend entries",
            Self::LegendLabels => "Legend labels",
            Self::PanelTitles => "Panel titles",
            Self::AllSeries => "All series",
            Self::EachSeries(_) => "Each series",
            Self::LegendOrder => "Legend order",
            Self::PartLabels => "Part labels",
            Self::BoxParts => "Box parts",
            Self::ScatterLines => "Fit and agreement lines",
            Self::HeatmapCells => "Heatmap cells",
            Self::ColorBar => "Colour bar",
            Self::ReferenceLines => "Reference lines",
        }
    }

    /// The item, whichever series it picks.
    fn kind(self) -> Self {
        match self {
            Self::EachSeries(_) => Self::EachSeries(0),
            item => item,
        }
    }

    /// Whether the style changes this component from its automatic look.
    fn changed(self, style: &PlotStyle) -> bool {
        match self {
            Self::AllText => style.text != Default::default(),
            Self::FigureBackground => style.canvas.figure.is_some(),
            Self::PlotArea => style.canvas.plot_area.is_some(),
            Self::Frame => style.canvas.frame != LineLook::default(),
            Self::MajorGrid => style.canvas.major_grid != LineLook::default(),
            Self::MinorGrid => style.canvas.minor_grid != LineLook::default(),
            Self::Title => style.title != Default::default(),
            // An axis's tick labels' wordings are an item of their own.
            Self::XAxis => !without_tick_labels(&style.x_axis).eq(&AxisStyle::default()),
            Self::XTickLabels => !style.x_axis.tick_labels.is_empty(),
            Self::YAxis => !without_tick_labels(&style.y_axis).eq(&AxisStyle::default()),
            Self::YTickLabels => !style.y_axis.tick_labels.is_empty(),
            Self::DateOffset => style.date_offset != TextLook::default(),
            Self::LegendBox => {
                style.legend.fill.is_some() || style.legend.border != LineLook::default()
            }
            Self::LegendEntries => {
                style.legend.entries != TextLook::default() || style.legend.key_length.is_some()
            }
            Self::LegendLabels => style
                .series
                .each
                .values()
                .any(|look| !look.label.trim().is_empty()),
            Self::PanelTitles => style.panel_titles != TextLook::default(),
            Self::AllSeries => {
                let SeriesStyle {
                    palette,
                    all,
                    band_opacity,
                    outline,
                    ..
                } = &style.series;
                *palette != Palette::default()
                    || *all != SeriesLook::default()
                    || band_opacity.is_some()
                    || *outline != LineLook::default()
            }
            Self::EachSeries(_) => !style.series.each.is_empty(),
            Self::LegendOrder => !style.series.order.is_empty(),
            Self::PartLabels => style.part_labels != TextLook::default(),
            Self::BoxParts => style.boxes != BoxStyle::default(),
            Self::ScatterLines => style.scatter != ScatterStyle::default(),
            Self::HeatmapCells => {
                let HeatmapStyle {
                    colormap,
                    edges,
                    values,
                    ..
                } = &style.heatmap;
                colormap.is_some()
                    || *edges != LineLook::default()
                    || *values != TextLook::default()
            }
            Self::ColorBar => style.heatmap.color_bar != ColorBarStyle::default(),
            Self::ReferenceLines => style.references != ReferenceStyle::default(),
        }
    }

    /// Put this component back to its automatic look.
    fn reset(self, style: &mut PlotStyle) {
        match self {
            Self::AllText => style.text = Default::default(),
            Self::FigureBackground => style.canvas.figure = None,
            Self::PlotArea => style.canvas.plot_area = None,
            Self::Frame => style.canvas.frame = LineLook::default(),
            Self::MajorGrid => style.canvas.major_grid = LineLook::default(),
            Self::MinorGrid => style.canvas.minor_grid = LineLook::default(),
            Self::Title => style.title = Default::default(),
            Self::XAxis => style.x_axis = keep_tick_labels(&style.x_axis),
            Self::XTickLabels => style.x_axis.tick_labels.clear(),
            Self::YAxis => style.y_axis = keep_tick_labels(&style.y_axis),
            Self::YTickLabels => style.y_axis.tick_labels.clear(),
            Self::DateOffset => style.date_offset = TextLook::default(),
            Self::LegendBox => {
                style.legend.fill = None;
                style.legend.border = LineLook::default();
            }
            Self::LegendEntries => {
                style.legend.entries = TextLook::default();
                style.legend.key_length = None;
            }
            Self::LegendLabels => {
                for look in style.series.each.values_mut() {
                    look.label.clear();
                }
                style
                    .series
                    .each
                    .retain(|_, look| *look != SeriesLook::default());
            }
            Self::PanelTitles => style.panel_titles = TextLook::default(),
            Self::AllSeries => {
                style.series = SeriesStyle {
                    each: std::mem::take(&mut style.series.each),
                    order: std::mem::take(&mut style.series.order),
                    ..SeriesStyle::default()
                };
            }
            Self::EachSeries(_) => style.series.each.clear(),
            Self::LegendOrder => style.series.order.clear(),
            Self::PartLabels => style.part_labels = TextLook::default(),
            Self::BoxParts => style.boxes = BoxStyle::default(),
            Self::ScatterLines => style.scatter = ScatterStyle::default(),
            Self::HeatmapCells => {
                style.heatmap = HeatmapStyle {
                    color_bar: std::mem::take(&mut style.heatmap.color_bar),
                    ..HeatmapStyle::default()
                };
            }
            Self::ColorBar => style.heatmap.color_bar = ColorBarStyle::default(),
            Self::ReferenceLines => style.references = ReferenceStyle::default(),
        }
    }
}

/// The axis's settings apart from its tick labels' wordings.
fn without_tick_labels(axis: &AxisStyle) -> AxisStyle {
    AxisStyle {
        tick_labels: Default::default(),
        ..axis.clone()
    }
}

/// The axis's automatic look, keeping its tick labels' wordings.
fn keep_tick_labels(axis: &AxisStyle) -> AxisStyle {
    AxisStyle {
        tick_labels: axis.tick_labels.clone(),
        ..AxisStyle::default()
    }
}

/// How typed text writes what a keyboard does not: shown beside text that
/// takes escapes.
pub(in crate::desktop) const ESCAPES: &str =
    "Escapes: \\n a new line, \\t a tab, \\\\ a backslash, \\u00B2 or \\u{B2} a character by its code (²).";

/// What the plot draws, and its automatic look, to list its components and
/// show the settings they start from.
pub(in crate::desktop) struct StyleContext<'a> {
    pub plot_type: PlotType,
    pub time_x: bool,
    pub shared_date: bool,
    pub legend: bool,
    pub panels: bool,
    pub background: [u8; 3],
    pub font: PlotFont,
    pub axis_label_size: u32,
    pub tick_label_size: u32,
    pub legend_size: u32,
    /// The axis titles typed under Axes in older views.
    pub x_title: &'a str,
    pub y_title: &'a str,
    /// The legend's series in their automatic order, with the colour each
    /// takes from the palette.
    pub series: Vec<(String, [u8; 3])>,
    /// Marker size and opacity, and band opacity, as set under Components
    /// in older views.
    pub marker_size: u32,
    pub marker_opacity: u32,
    pub band_opacity: u32,
    /// Whether lines have bands around them.
    pub band: bool,
    /// Whether histograms are drawn as step outlines, or overlaid.
    pub step: bool,
    pub overlaid: bool,
    /// Whether this is a combined figure's style, laid over its plots'.
    pub figure: bool,
    /// Whether the figure labels its parts (a), (b).
    pub part_labels: bool,
    /// The plot's type, or each of the figure's plots' types.
    pub part_types: Vec<PlotType>,
    /// Whether the plot, or any of the figure's, has reference lines.
    pub references: bool,
    /// The colour map set under Components in older views.
    pub colormap: Colormap,
    /// A bar plot on its side, with values along X.
    pub horizontal: bool,
    /// A bar plot of points, which take the series' markers.
    pub bar_points: bool,
    /// Whether a map (or a figure's maps) draws points, or tracks: points
    /// take markers, tracks lines.
    pub map_points: bool,
    pub map_tracks: bool,
    /// The tick labels the plot last drew along X and Y, before any wording
    /// of their own, for rewording; empty until it is drawn.
    pub x_ticks: &'a [String],
    pub y_ticks: &'a [String],
}

impl StyleContext<'_> {
    /// The groups of components this plot draws.
    fn groups(&self) -> Vec<(&'static str, Vec<StyleItem>)> {
        use StyleItem::*;
        let has = |plot_type: PlotType| self.part_types.contains(&plot_type);
        // Only heatmaps: no gridlines, series or legend.
        let heatmap = self
            .part_types
            .iter()
            .all(|plot_type| *plot_type == PlotType::Heatmap);
        let mut canvas = vec![FigureBackground, PlotArea, Frame];
        if !heatmap {
            canvas.extend([MajorGrid, MinorGrid]);
        }
        let mut text = vec![AllText, Title];
        if self.figure && self.part_labels {
            text.push(PartLabels);
        }
        text.extend([XAxis, XTickLabels, YAxis, YTickLabels]);
        if self.time_x && self.shared_date {
            text.push(DateOffset);
        }
        let mut groups = vec![("Canvas", canvas), ("Text and axes", text)];
        if !heatmap && !self.series.is_empty() {
            let mut series = vec![AllSeries, EachSeries(0)];
            if self.legend && self.series.len() > 1 {
                series.push(LegendOrder);
            }
            groups.push(("Series", series));
        }
        if self.legend && !heatmap {
            groups.push(("Legend", vec![LegendBox, LegendEntries, LegendLabels]));
        }
        let mut parts = Vec::new();
        if has(PlotType::Box) {
            parts.push(BoxParts);
        }
        if has(PlotType::Scatter) {
            parts.push(ScatterLines);
        }
        // A map coloured by value takes its colour map and colour bar from
        // the heatmap's.
        if has(PlotType::Heatmap) || has(PlotType::Map) {
            parts.extend([HeatmapCells, ColorBar]);
        }
        if self.references {
            parts.push(ReferenceLines);
        }
        if !parts.is_empty() {
            groups.push(("Plot parts", parts));
        }
        if self.panels {
            groups.push(("Panels", vec![PanelTitles]));
        }
        groups
    }

    fn foreground(&self, style: &PlotStyle) -> [u8; 3] {
        let [r, g, b] = style
            .canvas
            .figure
            .map_or(self.background, |color| color.rgb);
        if 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) < 128_000 {
            [255; 3]
        } else {
            [0; 3]
        }
    }
}

/// The Style section's list and the selected component's settings.
pub(in crate::desktop) fn style_controls(
    ui: &mut egui::Ui,
    style: &mut PlotStyle,
    selected: &mut StyleItem,
    context: &StyleContext<'_>,
) {
    let groups = context.groups();
    // A component the plot does not draw, such as the series while the plot
    // redraws, stays selected for when it returns; meanwhile all text shows.
    let mut shown = *selected;
    if !groups
        .iter()
        .any(|(_, items)| items.contains(&shown.kind()))
    {
        shown = StyleItem::AllText;
    }
    let initial = shown;
    let selected_item = selected;
    let selected = &mut shown;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (group, items) in &groups {
            ui.label(egui::RichText::new(*group).small().strong());
            for item in items {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    if ui
                        .selectable_label(
                            selected.kind() == *item,
                            match item {
                                StyleItem::Title if context.figure => "Figure title",
                                item => item.label(),
                            },
                        )
                        .clicked()
                        && selected.kind() != *item
                    {
                        *selected = *item;
                    }
                    if item.changed(style) {
                        ui.label(
                            egui::RichText::new("changed")
                                .small()
                                .color(ui.visuals().warn_fg_color),
                        )
                        .on_hover_text("Changed from the automatic look");
                    }
                });
            }
        }
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.strong(match *selected {
            StyleItem::Title if context.figure => "Figure title",
            item => item.label(),
        });
        if selected.changed(style) && ui.small_button("Reset").clicked() {
            selected.reset(style);
        }
    });
    let foreground = context.foreground(style);
    let background = style
        .canvas
        .figure
        .map_or(context.background, |color| color.rgb);
    let text_color = style.text.color.unwrap_or(Color::opaque(foreground));
    let font = style.text.font.unwrap_or(context.font);
    let id = format!("{:?}", selected.kind());
    let frame_line = AutoLine::new(Color::opaque(foreground), 1.0);
    match *selected {
        StyleItem::AllText => {
            egui::Grid::new("style_all_text")
                .num_columns(2)
                .show(ui, |ui| {
                    font_row(ui, "Font", &mut style.text.font, context.font);
                    color_row(
                        ui,
                        "Colour",
                        &mut style.text.color,
                        Color::opaque(foreground),
                        true,
                    );
                });
            ui.weak("Every piece of text uses these unless it sets its own.");
        }
        StyleItem::FigureBackground => {
            egui::Grid::new("style_figure")
                .num_columns(2)
                .show(ui, |ui| {
                    color_row(
                        ui,
                        "Colour",
                        &mut style.canvas.figure,
                        Color::opaque(context.background),
                        false,
                    );
                });
            ui.weak("Text and lines left automatic turn light on a dark background.");
        }
        StyleItem::PlotArea => {
            let figure = style
                .canvas
                .figure
                .unwrap_or(Color::opaque(context.background));
            egui::Grid::new("style_plot_area")
                .num_columns(2)
                .show(ui, |ui| {
                    color_row(ui, "Colour", &mut style.canvas.plot_area, figure, true);
                });
            ui.weak("Inside the axes. Left automatic, the figure's background shows through.");
        }
        StyleItem::Frame => {
            line_editor(ui, &id, &mut style.canvas.frame, frame_line);
            ui.weak("The top and right edges, and the axes unless they set their own.");
        }
        StyleItem::MajorGrid => {
            let grid = AutoLine::new(
                Color {
                    rgb: foreground,
                    alpha: 51,
                },
                1.0,
            );
            line_editor(ui, &id, &mut style.canvas.major_grid, grid);
            ui.weak("Shown or hidden under Canvas.");
        }
        StyleItem::MinorGrid => {
            let grid = AutoLine::new(
                Color {
                    rgb: foreground,
                    alpha: 26,
                },
                1.0,
            );
            line_editor(ui, &id, &mut style.canvas.minor_grid, grid);
            ui.weak("Shown or hidden under Canvas.");
        }
        StyleItem::Title => {
            egui::Grid::new("style_title")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Text");
                    ui.add(
                        egui::TextEdit::singleline(&mut style.title.text)
                            .hint_text("none")
                            .desired_width(field_width(ui)),
                    )
                    .on_hover_text(ESCAPES);
                    ui.end_row();
                });
            ui.weak(ESCAPES);
            text_editor(
                ui,
                &id,
                &mut style.title.look,
                (font, context.axis_label_size + 3, text_color),
            );
        }
        StyleItem::XAxis | StyleItem::YAxis => {
            let x = *selected == StyleItem::XAxis;
            let (axis, legacy_title) = if x {
                (&mut style.x_axis, context.x_title)
            } else {
                (&mut style.y_axis, context.y_title)
            };
            let axis_line = AutoLine::from_look(&style.canvas.frame, frame_line);
            axis_editor(
                ui,
                &id,
                axis,
                AxisDefaults {
                    x,
                    time: x && context.time_x,
                    numbers: context.figure
                        || context.horizontal && x
                        || !context.horizontal
                            && (x && !context.plot_type.categorical_x() && !context.time_x
                                || !x && context.plot_type != PlotType::Heatmap),
                    title_text: !context.figure,
                    line: axis_line,
                    labels: (font, context.tick_label_size, text_color),
                    title: (font, context.axis_label_size, text_color),
                    legacy_title,
                },
            );
        }
        StyleItem::XTickLabels => {
            tick_labels_editor(ui, "x", &mut style.x_axis.tick_labels, context.x_ticks)
        }
        StyleItem::YTickLabels => {
            tick_labels_editor(ui, "y", &mut style.y_axis.tick_labels, context.y_ticks)
        }
        StyleItem::LegendLabels => legend_labels_editor(ui, &mut style.series, context),
        StyleItem::DateOffset => text_editor(
            ui,
            &id,
            &mut style.date_offset,
            (font, context.tick_label_size, text_color),
        ),
        StyleItem::LegendBox => {
            let LegendStyle { fill, border, .. } = &mut style.legend;
            egui::Grid::new("style_legend_box")
                .num_columns(2)
                .show(ui, |ui| {
                    color_row(ui, "Fill", fill, Color::opaque(context.background), true);
                });
            ui.label("Border");
            line_editor(
                ui,
                &id,
                border,
                AutoLine::new(
                    Color {
                        rgb: foreground,
                        alpha: 77,
                    },
                    1.0,
                ),
            );
        }
        StyleItem::LegendEntries => {
            text_editor(
                ui,
                &id,
                &mut style.legend.entries,
                (font, context.legend_size, text_color),
            );
            egui::Grid::new("style_legend_key")
                .num_columns(2)
                .show(ui, |ui| {
                    let automatic = (1.5
                        * f64::from(style.legend.entries.size.unwrap_or(context.legend_size)))
                    .round() as u32;
                    number_row(
                        ui,
                        "Key length",
                        &mut style.legend.key_length,
                        automatic,
                        LegendStyle::KEY_LENGTH,
                    );
                });
        }
        StyleItem::PanelTitles => text_editor(
            ui,
            &id,
            &mut style.panel_titles,
            (font, context.axis_label_size, text_color),
        ),
        StyleItem::AllSeries => all_series_editor(ui, &mut style.series, context, foreground),
        StyleItem::EachSeries(index) => {
            let index = index.min(context.series.len().saturating_sub(1));
            *selected =
                StyleItem::EachSeries(each_series_editor(ui, &mut style.series, context, index));
        }
        StyleItem::LegendOrder => legend_order_editor(ui, &mut style.series, context),
        StyleItem::PartLabels => text_editor(
            ui,
            &id,
            &mut style.part_labels,
            (font, context.axis_label_size, text_color),
        ),
        StyleItem::BoxParts => {
            let parts = &mut style.boxes;
            let edge = Color::opaque(foreground);
            heading(ui, "Whiskers and caps");
            line_editor(
                ui,
                "box_whiskers",
                &mut parts.whiskers,
                AutoLine::new(edge, 1.0),
            );
            heading(ui, "Median");
            line_editor(
                ui,
                "box_median",
                &mut parts.median,
                AutoLine::new(edge, 2.0),
            );
            heading(ui, "Outliers");
            point_editor(ui, "box_outliers", &mut parts.outliers, (edge, None));
            heading(ui, "Means");
            point_editor(
                ui,
                "box_means",
                &mut parts.means,
                (edge, Some(Color::opaque(background))),
            );
            ui.weak("Outliers and means show when ticked under Components.");
        }
        StyleItem::ScatterLines => {
            let lines = &mut style.scatter;
            let series_color = Color::opaque(
                context
                    .series
                    .first()
                    .map_or(foreground, |(_, color)| *color),
            );
            heading(ui, "Fit line");
            line_editor(
                ui,
                "scatter_fit",
                &mut lines.fit,
                AutoLine::new(series_color, 2.0),
            );
            heading(ui, "Y = X, or no difference");
            let identity = Color {
                rgb: foreground,
                alpha: 178,
            };
            line_editor(
                ui,
                "scatter_identity",
                &mut lines.identity,
                AutoLine {
                    dash: Dash::Dashed,
                    ..AutoLine::new(identity, 2.0)
                },
            );
            heading(ui, "Mean difference");
            line_editor(
                ui,
                "scatter_bias",
                &mut lines.bias,
                AutoLine::new(series_color, 2.0),
            );
            heading(ui, "Limits of agreement");
            line_editor(
                ui,
                "scatter_limits",
                &mut lines.limits,
                AutoLine {
                    dash: Dash::Dashed,
                    ..AutoLine::new(series_color, 2.0)
                },
            );
            heading(ui, "Fit summary");
            text_editor(
                ui,
                "scatter_summary",
                &mut lines.summary,
                (font, context.legend_size, series_color),
            );
            ui.weak(
                "Lines and summary rows left without a colour take their series' colour. \
                 Each shows when chosen under Components.",
            );
        }
        StyleItem::HeatmapCells => {
            let heatmap = &mut style.heatmap;
            egui::Grid::new("style_heatmap_cells")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label("Colour map");
                    ui.horizontal(|ui| {
                        let mut colormap = heatmap.colormap.unwrap_or(context.colormap);
                        egui::ComboBox::from_id_salt("style_colormap")
                            .selected_text(colormap.label())
                            .show_ui(ui, |ui| {
                                for option in Colormap::ALL {
                                    if ui
                                        .selectable_value(&mut colormap, *option, option.label())
                                        .changed()
                                    {
                                        heatmap.colormap = Some(colormap);
                                    }
                                }
                            });
                        reset_button(ui, &mut heatmap.colormap);
                    });
                    ui.end_row();
                });
            heading(ui, "Edges");
            line_editor(
                ui,
                "heatmap_edges",
                &mut heatmap.edges,
                AutoLine::new(Color::opaque(foreground), 1.0),
            );
            ui.weak("Left automatic, cells have no edges.");
            heading(ui, "Values");
            text_editor(
                ui,
                "heatmap_values",
                &mut heatmap.values,
                (font, context.tick_label_size, Color::opaque([0; 3])),
            );
            ui.weak("Left without a colour, values are dark on light cells and light on dark.");
        }
        StyleItem::ColorBar => {
            let bar = &mut style.heatmap.color_bar;
            heading(ui, "Frame and ticks");
            line_editor(
                ui,
                "color_bar_frame",
                &mut bar.frame,
                AutoLine::new(Color::opaque(foreground), 1.0),
            );
            heading(ui, "Labels");
            egui::Grid::new("style_color_bar_labels")
                .num_columns(2)
                .show(ui, |ui| {
                    text_rows(
                        ui,
                        &mut bar.labels,
                        (font, context.tick_label_size, text_color),
                    );
                    number_format_rows(ui, &mut bar.numbers);
                });
            heading(ui, "Title");
            text_editor(
                ui,
                "color_bar_title",
                &mut bar.title,
                (font, context.axis_label_size, text_color),
            );
        }
        StyleItem::ReferenceLines => {
            let references = &mut style.references;
            egui::Grid::new("style_references")
                .num_columns(2)
                .show(ui, |ui| {
                    width_row(ui, &mut references.width, 2.0);
                    percent_row(ui, "Range shading", &mut references.range_opacity, 20);
                });
            heading(ui, "Labels");
            text_editor(
                ui,
                "reference_labels",
                &mut references.labels,
                (font, context.tick_label_size, Color::opaque([214, 39, 40])),
            );
            ui.weak(
                "Each line's colour and dash are set with its value under References; labels \
                 left without a colour take their line's.",
            );
        }
    }
    if *selected != initial {
        *selected_item = *selected;
    }
}

/// What a series' settings start from, for its plot type.
struct AutoSeries {
    color: Option<Color>,
    opacity: u32,
    marker_size: u32,
    /// Whether the series draws lines, or markers.
    lines: bool,
    markers: bool,
}

impl AutoSeries {
    fn new(context: &StyleContext<'_>, color: Option<Color>) -> Self {
        let plot_type = context.plot_type;
        if context.figure {
            // Each plot keeps its own type's automatic opacity.
            let has = |plot_type| context.part_types.contains(&plot_type);
            return Self {
                color,
                opacity: 100,
                marker_size: context.marker_size,
                lines: has(PlotType::Line)
                    || has(PlotType::Histogram)
                    || has(PlotType::Paired)
                    || has(PlotType::Events)
                    || context.map_tracks,
                markers: has(PlotType::Scatter)
                    || has(PlotType::Paired)
                    || context.bar_points
                    || context.map_points,
            };
        }
        Self {
            color,
            opacity: match plot_type {
                PlotType::Scatter => context.marker_opacity,
                PlotType::Box => 80,
                PlotType::Histogram if context.overlaid => 50,
                PlotType::Paired => 35,
                // An events plot's traces; the summary line stays opaque.
                PlotType::Events => 30,
                // A map's points as a scatter plot's; its grid cells let a
                // little of the background through.
                PlotType::Map if context.map_points => context.marker_opacity,
                PlotType::Map if !context.map_tracks => 85,
                _ => 100,
            },
            marker_size: if context.bar_points {
                4
            } else {
                context.marker_size
            },
            lines: matches!(
                plot_type,
                PlotType::Line | PlotType::Paired | PlotType::Events
            ) || plot_type == PlotType::Histogram && context.step
                || context.map_tracks,
            markers: matches!(plot_type, PlotType::Scatter | PlotType::Paired)
                || context.bar_points
                || context.map_points,
        }
    }
}

fn series_rows(ui: &mut egui::Ui, id: &str, look: &mut SeriesLook, automatic: &AutoSeries) {
    if let Some(color) = automatic.color {
        color_row(ui, "Colour", &mut look.color, color, true);
    }
    if automatic.lines {
        width_row(ui, &mut look.width, 2.0);
        dash_row(ui, id, &mut look.dash, Dash::Solid);
    }
    if automatic.markers {
        ui.label("Marker");
        ui.horizontal(|ui| {
            let mut marker = look.marker.unwrap_or_default();
            egui::ComboBox::from_id_salt(("style_marker", id))
                .selected_text(marker.label())
                .show_ui(ui, |ui| {
                    for option in Marker::ALL {
                        if ui
                            .selectable_value(&mut marker, *option, option.label())
                            .changed()
                        {
                            look.marker = Some(marker);
                        }
                    }
                });
            reset_button(ui, &mut look.marker);
        });
        ui.end_row();
        number_row(
            ui,
            "Marker size",
            &mut look.marker_size,
            automatic.marker_size,
            SeriesLook::MARKER_SIZE,
        );
    }
    percent_row(ui, "Opacity", &mut look.opacity, automatic.opacity);
}

fn palette_swatches(ui: &mut egui::Ui, palette: Palette) {
    let colors: Vec<[u8; 3]> = if palette.sequential() {
        (0..6).map(|rank| palette.along(rank, 6)).collect()
    } else {
        palette.cycle().iter().take(8).copied().collect()
    };
    let size = egui::vec2(10.0, 10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for [r, g, b] in colors {
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            ui.painter()
                .rect_filled(rect, 1.0, egui::Color32::from_rgb(r, g, b));
        }
    });
}

fn all_series_editor(
    ui: &mut egui::Ui,
    series: &mut SeriesStyle,
    context: &StyleContext<'_>,
    foreground: [u8; 3],
) {
    egui::Grid::new("style_all_series")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Palette");
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("style_palette")
                    .selected_text(series.palette.label())
                    .show_ui(ui, |ui| {
                        for option in Palette::ALL {
                            ui.selectable_value(&mut series.palette, *option, option.label());
                        }
                    });
            });
            ui.end_row();
            ui.label("");
            palette_swatches(ui, series.palette);
            ui.end_row();
            series_rows(
                ui,
                "all_series",
                &mut series.all,
                &AutoSeries::new(context, None),
            );
            if context.part_types.contains(&PlotType::Line) {
                ui.add_enabled_ui(context.band, |ui| ui.label("Band opacity"));
                ui.add_enabled_ui(context.band, |ui| {
                    ui.horizontal(|ui| {
                        percent_value(ui, &mut series.band_opacity, context.band_opacity);
                    });
                });
                ui.end_row();
            }
        });
    if series.palette.sequential() {
        ui.weak("Colours run along the scale in legend order, however many series there are.");
    }
    if context.part_types.iter().any(|plot_type| {
        matches!(
            plot_type,
            PlotType::Bar | PlotType::Histogram | PlotType::Box
        )
    }) {
        ui.add_space(4.0);
        ui.label(egui::RichText::new("Outline").small().strong());
        line_editor(
            ui,
            "series_outline",
            &mut series.outline,
            AutoLine::new(Color::opaque(foreground), 1.0),
        );
        ui.weak(if context.part_types == [PlotType::Box] {
            "The edge of each box."
        } else {
            "Left automatic, bars and bins have no edge."
        });
    }
    let gone = series
        .each
        .keys()
        .filter(|key| !context.series.iter().any(|(shown, _)| shown == *key))
        .count();
    if gone > 0 {
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!(
                "Styles are kept for {gone} series this plot does not draw."
            ));
            if ui.small_button("Remove them").clicked() {
                series
                    .each
                    .retain(|key, _| context.series.iter().any(|(shown, _)| shown == key));
                series
                    .order
                    .retain(|key| context.series.iter().any(|(shown, _)| shown == key));
            }
        });
    }
}

/// Pick a series and set how it looks; returns the series picked.
fn each_series_editor(
    ui: &mut egui::Ui,
    series: &mut SeriesStyle,
    context: &StyleContext<'_>,
    mut index: usize,
) -> usize {
    let Some((key, _)) = context.series.get(index) else {
        ui.weak("The plot draws no series.");
        return index;
    };
    let name = |key: &str| {
        let own = series.each.get(key).map_or("", |look| look.label.trim());
        let changed = series
            .each
            .get(key)
            .is_some_and(|look| *look != SeriesLook::default());
        let mut text = if own.is_empty() {
            key.to_owned()
        } else {
            format!("{own} ({key})")
        };
        if changed {
            text.push_str(" •");
        }
        text
    };
    egui::Grid::new("style_series_pick")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Series");
            egui::ComboBox::from_id_salt("style_series")
                .selected_text(name(key))
                .width(field_width(ui) - 16.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for (place, (other, _)) in context.series.iter().enumerate() {
                        ui.selectable_value(&mut index, place, name(other));
                    }
                });
            ui.end_row();
        });
    let (key, palette_color) = &context.series[index];
    let mut look = series.each.get(key).cloned().unwrap_or_default();
    let inherited = series.look(key);
    let mut automatic = AutoSeries::new(context, Some(Color::opaque(*palette_color)));
    automatic.opacity = inherited.opacity.unwrap_or(automatic.opacity);
    automatic.marker_size = inherited.marker_size.unwrap_or(automatic.marker_size);
    egui::Grid::new(("style_each_series", key))
        .num_columns(2)
        .show(ui, |ui| {
            series_rows(ui, key, &mut look, &automatic);
            ui.label("Legend name");
            ui.add(
                egui::TextEdit::singleline(&mut look.label)
                    .hint_text(key.as_str())
                    .desired_width(field_width(ui)),
            );
            ui.end_row();
        });
    ui.weak("Settings left automatic follow All series.");
    if look == SeriesLook::default() {
        series.each.remove(key);
    } else if series.each.get(key) != Some(&look) {
        series.each.insert(key.clone(), look);
    }
    index
}

fn legend_order_editor(ui: &mut egui::Ui, series: &mut SeriesStyle, context: &StyleContext<'_>) {
    let names = series.ordered(context.series.iter().map(|(key, _)| key.as_str()));
    let mut moved = None;
    let last = names.len().saturating_sub(1);
    egui::Grid::new("style_legend_order")
        .num_columns(2)
        .show(ui, |ui| {
            for (place, key) in names.iter().enumerate() {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(place > 0, egui::Button::new("⏶").small())
                        .on_hover_text("Earlier")
                        .clicked()
                    {
                        moved = Some((place, place - 1));
                    }
                    if ui
                        .add_enabled(place < last, egui::Button::new("⏷").small())
                        .on_hover_text("Later")
                        .clicked()
                    {
                        moved = Some((place, place + 1));
                    }
                });
                let own = series.each.get(*key).map_or("", |look| look.label.trim());
                ui.add(egui::Label::new(if own.is_empty() { *key } else { own }).truncate());
                ui.end_row();
            }
        });
    if let Some((from, to)) = moved {
        let mut order: Vec<String> = names.iter().map(|key| (*key).to_owned()).collect();
        order.swap(from, to);
        series.order = order;
    }
}

/// Each series' legend label: the same wording as its own "Legend name"
/// under Each series, all in one list.
fn legend_labels_editor(ui: &mut egui::Ui, series: &mut SeriesStyle, context: &StyleContext<'_>) {
    if context.series.is_empty() {
        ui.weak("Show the plot to reword its legend.");
        return;
    }
    egui::Grid::new("style_legend_labels")
        .num_columns(2)
        .show(ui, |ui| {
            for (key, [r, g, b]) in &context.series {
                // The series' colour, named in full on hover; the field's
                // hint names it too, where long names are cut.
                ui.label(egui::RichText::new("■").color(egui::Color32::from_rgb(*r, *g, *b)))
                    .on_hover_text(key.as_str());
                let mut look = series.each.get(key).cloned().unwrap_or_default();
                let response = ui.add(
                    egui::TextEdit::singleline(&mut look.label)
                        .hint_text(key.as_str())
                        .desired_width((ui.available_width() - 8.0).max(80.0)),
                );
                if response.on_hover_text(ESCAPES).changed() {
                    if look == SeriesLook::default() {
                        series.each.remove(key);
                    } else {
                        series.each.insert(key.clone(), look);
                    }
                }
                ui.end_row();
            }
        });
    ui.weak("Left empty, a series keeps its automatic name.");
    ui.weak(ESCAPES);
}

/// Each tick label's own wording, by the label as drawn: those the plot last
/// drew, then any worded label it does not draw now, and a row to word a
/// label not drawn.
fn tick_labels_editor(
    ui: &mut egui::Ui,
    axis: &str,
    labels: &mut std::collections::BTreeMap<String, String>,
    drawn: &[String],
) {
    let mut listed: Vec<String> = drawn.to_vec();
    listed.extend(
        labels
            .keys()
            .filter(|label| !drawn.contains(label))
            .cloned(),
    );
    if listed.is_empty() {
        ui.weak("Show the plot to list its tick labels, or add one below.");
    }
    egui::Grid::new(("style_tick_labels", axis))
        .num_columns(2)
        .show(ui, |ui| {
            for label in &listed {
                let shown = drawn.contains(label);
                let name = egui::RichText::new(label.as_str());
                ui.add(egui::Label::new(if shown { name } else { name.weak() }).truncate())
                    .on_hover_text(if shown {
                        "As drawn now"
                    } else {
                        "Not drawn now: worded for when it is"
                    });
                let mut text = labels.get(label).cloned().unwrap_or_default();
                let response = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .hint_text(label.as_str())
                        .desired_width(field_width(ui)),
                );
                if response.on_hover_text(ESCAPES).changed() {
                    if text.is_empty() {
                        labels.remove(label);
                    } else {
                        labels.insert(label.clone(), text);
                    }
                }
                ui.end_row();
            }
        });
    // A label not listed, such as one a combined figure's plots draw.
    let id = ui.make_persistent_id(("new_tick_label", axis));
    let (mut label, mut text): (String, String) =
        ui.data_mut(|data| data.get_temp(id).unwrap_or_default());
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut label)
                .hint_text("label as drawn")
                .desired_width(80.0),
        );
        ui.add(
            egui::TextEdit::singleline(&mut text)
                .hint_text("its wording")
                .desired_width(80.0),
        )
        .on_hover_text(ESCAPES);
        let ready = !label.trim().is_empty() && !text.is_empty();
        if ui.add_enabled(ready, egui::Button::new("Add")).clicked() {
            labels.insert(label.trim().to_owned(), std::mem::take(&mut text));
            label.clear();
        }
    });
    ui.data_mut(|data| data.insert_temp(id, (label, text)));
    ui.weak(
        "Left empty, a label keeps its automatic text. A label is matched as drawn, so a \
         wording returns wherever that label does.",
    );
    ui.weak(ESCAPES);
}

fn field_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() - 90.0).max(80.0)
}

/// A line's automatic look, which its settings start from.
#[derive(Clone, Copy)]
struct AutoLine {
    color: Color,
    width: f64,
    dash: Dash,
}

impl AutoLine {
    fn new(color: Color, width: f64) -> Self {
        Self {
            color,
            width,
            dash: Dash::Solid,
        }
    }

    /// What a line inheriting `look` starts from.
    fn from_look(look: &LineLook, automatic: Self) -> Self {
        Self {
            color: look.color.unwrap_or(automatic.color),
            width: look.width.map_or(automatic.width, Width::pixels),
            dash: look.dash.unwrap_or(automatic.dash),
        }
    }
}

fn line_editor(ui: &mut egui::Ui, id: &str, look: &mut LineLook, automatic: AutoLine) {
    egui::Grid::new(("style_line", id))
        .num_columns(2)
        .show(ui, |ui| {
            line_rows(ui, id, look, automatic);
        });
}

fn line_rows(ui: &mut egui::Ui, id: &str, look: &mut LineLook, automatic: AutoLine) {
    color_row(ui, "Colour", &mut look.color, automatic.color, true);
    width_row(ui, &mut look.width, automatic.width);
    dash_row(ui, id, &mut look.dash, automatic.dash);
}

fn width_row(ui: &mut egui::Ui, value: &mut Option<Width>, automatic: f64) {
    ui.label("Width");
    ui.horizontal(|ui| {
        let mut pixels = value.map_or(automatic, Width::pixels);
        let changed = ui
            .add(
                egui::DragValue::new(&mut pixels)
                    .range(Width::RANGE)
                    .speed(0.05)
                    .fixed_decimals(1)
                    .suffix(" px"),
            )
            .changed();
        if changed {
            *value = Some(Width::from_pixels(pixels));
        }
        reset_button(ui, value);
    });
    ui.end_row();
}

fn dash_row(ui: &mut egui::Ui, id: &str, value: &mut Option<Dash>, automatic: Dash) {
    ui.label("Dash");
    ui.horizontal(|ui| {
        let mut dash = value.unwrap_or(automatic);
        egui::ComboBox::from_id_salt(("style_dash", id))
            .selected_text(dash.label())
            .show_ui(ui, |ui| {
                for option in Dash::ALL {
                    if ui
                        .selectable_value(&mut dash, *option, option.label())
                        .changed()
                    {
                        *value = Some(dash);
                    }
                }
            });
        reset_button(ui, value);
    });
    ui.end_row();
}

fn percent_row(ui: &mut egui::Ui, label: &str, value: &mut Option<u32>, automatic: u32) {
    ui.label(label);
    ui.horizontal(|ui| percent_value(ui, value, automatic));
    ui.end_row();
}

fn percent_value(ui: &mut egui::Ui, value: &mut Option<u32>, automatic: u32) {
    let mut percent = value.unwrap_or(automatic);
    if ui
        .add(
            egui::DragValue::new(&mut percent)
                .range(SeriesLook::OPACITY)
                .suffix(" %"),
        )
        .changed()
    {
        *value = Some(percent);
    }
    reset_button(ui, value);
}

/// Text's automatic font, size and colour.
type AutoText = (PlotFont, u32, Color);

fn text_editor(ui: &mut egui::Ui, id: &str, look: &mut TextLook, automatic: AutoText) {
    egui::Grid::new(("style_text", id))
        .num_columns(2)
        .show(ui, |ui| {
            text_rows(ui, look, automatic);
        });
}

fn text_rows(ui: &mut egui::Ui, look: &mut TextLook, (font, size, color): AutoText) {
    font_row(ui, "Font", &mut look.font, font);
    number_row(ui, "Size", &mut look.size, size, TextLook::SIZE);
    color_row(ui, "Colour", &mut look.color, color, true);
    ui.label("Weight");
    ui.horizontal(|ui| {
        ui.checkbox(&mut look.bold, "Bold");
        ui.checkbox(&mut look.italic, "Italic");
    });
    ui.end_row();
}

struct AxisDefaults<'a> {
    x: bool,
    time: bool,
    numbers: bool,
    /// Whether the title's text can be set: a figure's would title every
    /// plot alike.
    title_text: bool,
    line: AutoLine,
    labels: AutoText,
    title: AutoText,
    legacy_title: &'a str,
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(text).small().strong());
}

/// A marker's edge, fill, shape and size; `automatic` is its edge colour and
/// fill, if any.
fn point_editor(
    ui: &mut egui::Ui,
    id: &str,
    look: &mut PointLook,
    automatic: (Color, Option<Color>),
) {
    egui::Grid::new(("style_point", id))
        .num_columns(2)
        .show(ui, |ui| {
            color_row(ui, "Edge", &mut look.color, automatic.0, true);
            color_row(
                ui,
                "Fill",
                &mut look.fill,
                automatic.1.unwrap_or(Color {
                    rgb: [255; 3],
                    alpha: 0,
                }),
                true,
            );
            ui.label("Marker");
            ui.horizontal(|ui| {
                let mut marker = look.marker.unwrap_or_default();
                egui::ComboBox::from_id_salt(("style_point_marker", id))
                    .selected_text(marker.label())
                    .show_ui(ui, |ui| {
                        for option in Marker::ALL {
                            if ui
                                .selectable_value(&mut marker, *option, option.label())
                                .changed()
                            {
                                look.marker = Some(marker);
                            }
                        }
                    });
                reset_button(ui, &mut look.marker);
            });
            ui.end_row();
            number_row(ui, "Size", &mut look.size, 3, SeriesLook::MARKER_SIZE);
        });
}

fn axis_editor(ui: &mut egui::Ui, id: &str, axis: &mut AxisStyle, defaults: AxisDefaults<'_>) {
    heading(ui, "Axis line");
    line_editor(ui, &format!("{id}_line"), &mut axis.line, defaults.line);
    heading(ui, "Tick marks");
    let tick_line = AutoLine::from_look(&axis.line, defaults.line);
    egui::Grid::new(("style_ticks", id))
        .num_columns(2)
        .show(ui, |ui| {
            line_rows(ui, &format!("{id}_ticks"), &mut axis.ticks, tick_line);
            number_row(
                ui,
                "Length",
                &mut axis.tick_length,
                5,
                AxisStyle::TICK_LENGTH,
            );
        });
    heading(ui, "Tick labels");
    egui::Grid::new(("style_tick_labels", id))
        .num_columns(2)
        .show(ui, |ui| {
            text_rows(ui, &mut axis.labels, defaults.labels);
            if defaults.x {
                ui.label("Direction");
                ui.horizontal(|ui| {
                    for rotation in Rotation::ALL {
                        ui.selectable_value(&mut axis.rotation, *rotation, rotation.label());
                    }
                });
                ui.end_row();
            }
            if defaults.numbers {
                number_format_rows(ui, &mut axis.numbers);
            }
            if defaults.time {
                ui.label("Date format");
                ui.add(
                    egui::TextEdit::singleline(&mut axis.date_format)
                        .hint_text("automatic")
                        .desired_width(field_width(ui)),
                )
                .on_hover_text(
                    "Codes such as %Y-%m-%d %H:%M, %d %b or %H:%M. Every tick shows the whole \
                 format, and the shared date is left out.",
                );
                ui.end_row();
            }
        });
    if let Err(error) = check_date_format(&axis.date_format) {
        ui.colored_label(ui.visuals().error_fg_color, error.to_string());
    }
    heading(ui, "Title");
    egui::Grid::new(("style_axis_title", id))
        .num_columns(2)
        .show(ui, |ui| {
            if !defaults.title_text {
                text_rows(ui, &mut axis.title, defaults.title);
                return;
            }
            ui.label("Text");
            ui.horizontal(|ui| {
                let mut text = axis
                    .title_text
                    .clone()
                    .unwrap_or_else(|| defaults.legacy_title.to_owned());
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text("automatic")
                            .desired_width(field_width(ui) - 24.0),
                    )
                    .on_hover_text(ESCAPES)
                    .changed()
                {
                    axis.title_text = Some(text);
                }
                reset_button(ui, &mut axis.title_text);
            });
            ui.end_row();
            text_rows(ui, &mut axis.title, defaults.title);
        });
}

fn number_format_rows(ui: &mut egui::Ui, format: &mut NumberFormat) {
    ui.label("Decimals");
    ui.horizontal(|ui| {
        let mut fixed = format.decimals.is_some();
        if ui.checkbox(&mut fixed, "Fixed").changed() {
            format.decimals = fixed.then_some(1);
        }
        if let Some(decimals) = &mut format.decimals {
            ui.add(egui::DragValue::new(decimals).range(NumberFormat::DECIMALS));
        } else {
            ui.weak("automatic");
        }
    });
    ui.end_row();
    ui.label("Numbers");
    ui.horizontal(|ui| {
        ui.checkbox(&mut format.thousands, "1,000s");
        ui.checkbox(&mut format.scientific, "Scientific");
    });
    ui.end_row();
}

fn reset_button<T>(ui: &mut egui::Ui, value: &mut Option<T>) {
    if value.is_some() && ui.small_button("↺").on_hover_text("Automatic").clicked() {
        *value = None;
    }
}

fn color_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<Color>,
    automatic: Color,
    alpha: bool,
) {
    ui.label(label);
    ui.horizontal(|ui| {
        let color = value.unwrap_or(automatic);
        let changed = if alpha {
            let [r, g, b] = color.rgb;
            let mut picked = egui::Color32::from_rgba_unmultiplied(r, g, b, color.alpha);
            let changed = egui::color_picker::color_edit_button_srgba(
                ui,
                &mut picked,
                egui::color_picker::Alpha::OnlyBlend,
            )
            .changed();
            let [r, g, b, a] = picked.to_srgba_unmultiplied();
            changed.then_some(Color {
                rgb: [r, g, b],
                alpha: a,
            })
        } else {
            let mut rgb = color.rgb;
            ui.color_edit_button_srgb(&mut rgb)
                .changed()
                .then_some(Color::opaque(rgb))
        };
        if let Some(color) = changed {
            *value = Some(color);
        }
        ui.weak(value.unwrap_or(automatic).hex());
        if value.is_none() {
            ui.weak("automatic");
        }
        reset_button(ui, value);
    });
    ui.end_row();
}

fn number_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<u32>,
    automatic: u32,
    range: std::ops::RangeInclusive<u32>,
) {
    ui.label(label);
    ui.horizontal(|ui| {
        let mut number = value.unwrap_or(automatic);
        if ui
            .add(egui::DragValue::new(&mut number).range(range).suffix(" px"))
            .changed()
        {
            *value = Some(number);
        }
        reset_button(ui, value);
    });
    ui.end_row();
}

fn font_row(ui: &mut egui::Ui, label: &str, value: &mut Option<PlotFont>, automatic: PlotFont) {
    ui.label(label);
    ui.horizontal(|ui| {
        let mut font = value.unwrap_or(automatic);
        egui::ComboBox::from_id_salt(("style_font", label, ui.id()))
            .selected_text(font.label())
            .show_ui(ui, |ui| {
                for option in PlotFont::ALL {
                    let available = plot_fonts::available(option);
                    ui.add_enabled_ui(available, |ui| {
                        let text = if available {
                            option.label().to_owned()
                        } else {
                            format!("{} (unavailable)", option.label())
                        };
                        if ui.selectable_value(&mut font, option, text).changed() {
                            *value = Some(font);
                        }
                    });
                }
            });
        reset_button(ui, value);
    });
    ui.end_row();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resetting_a_component_leaves_the_others() {
        let mut style = PlotStyle::default();
        style.canvas.plot_area = Some(Color::opaque([250, 250, 245]));
        style.x_axis.labels.bold = true;
        style.legend.key_length = Some(30);
        for item in [
            StyleItem::PlotArea,
            StyleItem::XAxis,
            StyleItem::LegendEntries,
        ] {
            assert!(item.changed(&style));
        }
        StyleItem::XAxis.reset(&mut style);
        assert!(!StyleItem::XAxis.changed(&style));
        assert!(StyleItem::PlotArea.changed(&style) && StyleItem::LegendEntries.changed(&style));
        StyleItem::PlotArea.reset(&mut style);
        StyleItem::LegendEntries.reset(&mut style);
        assert_eq!(style, PlotStyle::default());
    }

    #[test]
    fn components_follow_what_the_plot_draws() {
        let context = |plot_type, legend, panels| StyleContext {
            plot_type,
            time_x: true,
            shared_date: true,
            legend,
            panels,
            background: [255; 3],
            font: PlotFont::DejaVuSans,
            axis_label_size: 13,
            tick_label_size: 13,
            legend_size: 13,
            x_title: "",
            y_title: "",
            series: vec![
                ("Kitchen".into(), [31, 119, 180]),
                ("Hall".into(), [255, 127, 14]),
            ],
            marker_size: 3,
            marker_opacity: 80,
            band_opacity: 20,
            band: false,
            step: false,
            overlaid: false,
            figure: false,
            part_labels: false,
            part_types: vec![plot_type],
            references: false,
            colormap: Colormap::default(),
            horizontal: false,
            bar_points: false,
            map_points: false,
            map_tracks: false,
            x_ticks: &[],
            y_ticks: &[],
        };
        let items = |context: StyleContext<'_>| -> Vec<StyleItem> {
            context
                .groups()
                .into_iter()
                .flat_map(|(_, items)| items)
                .collect()
        };
        let line = items(context(PlotType::Line, true, false));
        assert!(line.contains(&StyleItem::MajorGrid) && line.contains(&StyleItem::LegendEntries));
        assert!(!line.contains(&StyleItem::PanelTitles));
        // A heatmap has no grid or legend, only its colour bar.
        let heatmap = items(context(PlotType::Heatmap, true, true));
        assert!(!heatmap.contains(&StyleItem::MajorGrid));
        assert!(!heatmap.contains(&StyleItem::LegendBox));
        assert!(heatmap.contains(&StyleItem::PanelTitles));
        // Series are styled in plots that have them; a heatmap's cells take
        // its colour map instead.
        for item in [
            StyleItem::AllSeries,
            StyleItem::EachSeries(0),
            StyleItem::LegendOrder,
        ] {
            assert!(line.contains(&item) && !heatmap.contains(&item));
        }
        // The order is only for a legend with several entries.
        let unlabelled = items(context(PlotType::Line, false, false));
        assert!(!unlabelled.contains(&StyleItem::LegendOrder));
        // Each plot type lists its own parts.
        for (plot_type, own) in [
            (PlotType::Box, vec![StyleItem::BoxParts]),
            (PlotType::Scatter, vec![StyleItem::ScatterLines]),
            (
                PlotType::Heatmap,
                vec![StyleItem::HeatmapCells, StyleItem::ColorBar],
            ),
            (PlotType::Line, vec![]),
        ] {
            let listed = items(context(plot_type, true, false));
            for item in [
                StyleItem::BoxParts,
                StyleItem::ScatterLines,
                StyleItem::HeatmapCells,
                StyleItem::ColorBar,
                StyleItem::ReferenceLines,
                StyleItem::PartLabels,
            ] {
                assert_eq!(
                    listed.contains(&item),
                    own.contains(&item),
                    "{plot_type:?} {item:?}"
                );
            }
        }
        let mut with_lines = context(PlotType::Line, true, false);
        with_lines.references = true;
        assert!(items(with_lines).contains(&StyleItem::ReferenceLines));
        // A figure lists the parts of each of its plots' types, and its part
        // labels when it has them.
        let mut figure = context(PlotType::Line, true, false);
        figure.figure = true;
        figure.part_labels = true;
        figure.part_types = vec![PlotType::Line, PlotType::Box];
        let listed = items(figure);
        assert!(listed.contains(&StyleItem::PartLabels) && listed.contains(&StyleItem::BoxParts));
    }

    #[test]
    fn resetting_series_styles_keeps_the_others() {
        let mut style = PlotStyle::default();
        style.series.palette = Palette::OkabeIto;
        style.series.each.insert(
            "Kitchen".into(),
            SeriesLook {
                label: "North".into(),
                ..SeriesLook::default()
            },
        );
        style.series.order = vec!["Kitchen".into()];
        assert!(StyleItem::EachSeries(3).changed(&style));
        StyleItem::AllSeries.reset(&mut style);
        assert_eq!(style.series.palette, Palette::Default);
        assert!(StyleItem::EachSeries(0).changed(&style) && StyleItem::LegendOrder.changed(&style));
        StyleItem::EachSeries(0).reset(&mut style);
        StyleItem::LegendOrder.reset(&mut style);
        assert_eq!(style, PlotStyle::default());
    }
}
