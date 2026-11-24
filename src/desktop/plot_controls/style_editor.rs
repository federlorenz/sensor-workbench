//! The Style section: every component the plot draws, listed by area, and
//! the colour, text, line and number settings of the one selected. A
//! setting left alone keeps the automatic look; changed components are
//! marked, and each can be reset.
use crate::desktop::plot_fonts;
use eframe::egui;
use sensor_workbench::{
    plot_style::{
        check_date_format, AxisStyle, Color, Dash, LegendStyle, LineLook, NumberFormat, PlotStyle,
        Rotation, TextLook, Width,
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
    YAxis,
    DateOffset,
    LegendBox,
    LegendEntries,
    PanelTitles,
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
            Self::YAxis => "Y axis",
            Self::DateOffset => "Shared date",
            Self::LegendBox => "Legend box",
            Self::LegendEntries => "Legend entries",
            Self::PanelTitles => "Panel titles",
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
            Self::XAxis => style.x_axis != AxisStyle::default(),
            Self::YAxis => style.y_axis != AxisStyle::default(),
            Self::DateOffset => style.date_offset != TextLook::default(),
            Self::LegendBox => {
                style.legend.fill.is_some() || style.legend.border != LineLook::default()
            }
            Self::LegendEntries => {
                style.legend.entries != TextLook::default() || style.legend.key_length.is_some()
            }
            Self::PanelTitles => style.panel_titles != TextLook::default(),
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
            Self::XAxis => style.x_axis = AxisStyle::default(),
            Self::YAxis => style.y_axis = AxisStyle::default(),
            Self::DateOffset => style.date_offset = TextLook::default(),
            Self::LegendBox => {
                style.legend.fill = None;
                style.legend.border = LineLook::default();
            }
            Self::LegendEntries => {
                style.legend.entries = TextLook::default();
                style.legend.key_length = None;
            }
            Self::PanelTitles => style.panel_titles = TextLook::default(),
        }
    }
}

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
}

impl StyleContext<'_> {
    /// The groups of components this plot draws.
    fn groups(&self) -> Vec<(&'static str, Vec<StyleItem>)> {
        use StyleItem::*;
        let heatmap = self.plot_type == PlotType::Heatmap;
        let mut canvas = vec![FigureBackground, PlotArea, Frame];
        if !heatmap {
            canvas.extend([MajorGrid, MinorGrid]);
        }
        let mut text = vec![AllText, Title, XAxis, YAxis];
        if self.time_x && self.shared_date {
            text.push(DateOffset);
        }
        let mut groups = vec![("Canvas", canvas), ("Text and axes", text)];
        if self.legend && !heatmap {
            groups.push(("Legend", vec![LegendBox, LegendEntries]));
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
    if !groups.iter().any(|(_, items)| items.contains(selected)) {
        *selected = StyleItem::AllText;
    }
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (group, items) in &groups {
            ui.label(egui::RichText::new(*group).small().strong());
            for item in items {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.selectable_value(selected, *item, item.label());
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
        ui.strong(selected.label());
        if selected.changed(style) && ui.small_button("Reset").clicked() {
            selected.reset(style);
        }
    });
    let foreground = context.foreground(style);
    let text_color = style.text.color.unwrap_or(Color::opaque(foreground));
    let font = style.text.font.unwrap_or(context.font);
    let id = format!("{selected:?}");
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
                    );
                    ui.end_row();
                });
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
                    numbers: x && !context.plot_type.categorical_x() && !context.time_x
                        || !x && context.plot_type != PlotType::Heatmap,
                    line: axis_line,
                    labels: (font, context.tick_label_size, text_color),
                    title: (font, context.axis_label_size, text_color),
                    legacy_title,
                },
            );
        }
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
    }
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
    ui.label("Width");
    ui.horizontal(|ui| {
        let mut pixels = look.width.map_or(automatic.width, Width::pixels);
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
            look.width = Some(Width::from_pixels(pixels));
        }
        reset_button(ui, &mut look.width);
    });
    ui.end_row();
    ui.label("Dash");
    ui.horizontal(|ui| {
        let mut dash = look.dash.unwrap_or(automatic.dash);
        egui::ComboBox::from_id_salt(("style_dash", id))
            .selected_text(dash.label())
            .show_ui(ui, |ui| {
                for option in Dash::ALL {
                    if ui
                        .selectable_value(&mut dash, *option, option.label())
                        .changed()
                    {
                        look.dash = Some(dash);
                    }
                }
            });
        reset_button(ui, &mut look.dash);
    });
    ui.end_row();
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
    line: AutoLine,
    labels: AutoText,
    title: AutoText,
    legacy_title: &'a str,
}

fn axis_editor(ui: &mut egui::Ui, id: &str, axis: &mut AxisStyle, defaults: AxisDefaults<'_>) {
    let heading = |ui: &mut egui::Ui, text: &str| {
        ui.add_space(4.0);
        ui.label(egui::RichText::new(text).small().strong());
    };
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
    }
}
