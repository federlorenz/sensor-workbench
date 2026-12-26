use crate::{
    dataset::{FieldKind, SourceEdit},
    ingest, metadata,
    model::*,
    project, records, upas, Dataset,
};
use anyhow::{Context, Result};
use eframe::egui::{self, Color32, TextStyle};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver},
        Arc, Mutex,
    },
    thread,
};

/// The window and taskbar icon from a PNG; the installers' icon is
/// `assets/icon/icon.png`.
fn window_icon(png_bytes: &[u8]) -> Option<egui::IconData> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    (info.color_type == png::ColorType::Rgba).then(|| {
        rgba.truncate(info.buffer_size());
        egui::IconData {
            rgba,
            width: info.width,
            height: info.height,
        }
    })
}

/// Open SWBench.
pub fn launch() -> eframe::Result {
    launch_app(App::sensor_workbench())
}

/// Open `app`: the workbench with its name, icon and words, and its
/// extension's menus, tabs and windows. Names the running app first
/// ([`crate::set_app`]), so its settings and data are its own.
pub fn launch_app(app: App) -> eframe::Result {
    let App {
        identity,
        icon_png,
        tagline,
        welcome,
        extension,
    } = app;
    crate::set_app(identity).map_err(|error| eframe::Error::AppCreation(error.into()))?;
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1260.0, 800.0])
        .with_min_inner_size([870.0, 560.0])
        .with_app_id(identity.slug);
    if let Some(icon) = window_icon(icon_png) {
        viewport = viewport.with_icon(icon);
    }
    eframe::run_native(
        identity.name,
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
        Box::new(|cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            cc.egui_ctx.set_style(workbench_style(true));
            cc.egui_ctx.set_zoom_factor(1.1);
            let settings = app_settings::AppSettings::load();
            let mut desktop = Desktop {
                background: background::KeptViews::new(settings.background_limit()),
                app_settings: settings,
                style_presets: style_presets::StylePresets::load(),
                words: AppWords { tagline, welcome },
                extension,
                ..Desktop::default()
            };
            desktop.use_user_folders();
            Ok(Box::new(desktop))
        }),
    )
}

fn workbench_style(dark: bool) -> egui::Style {
    let mut style = egui::Style {
        visuals: if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        },
        ..Default::default()
    };
    let rgb = Color32::from_rgb;
    let visuals = &mut style.visuals;
    if dark {
        visuals.panel_fill = rgb(27, 30, 36);
        visuals.window_fill = rgb(33, 37, 45);
        visuals.extreme_bg_color = rgb(18, 21, 26);
        visuals.faint_bg_color = rgb(33, 37, 44);
        visuals.hyperlink_color = rgb(120, 207, 219);
        visuals.widgets.noninteractive.fg_stroke.color = rgb(199, 207, 218);
        visuals.error_fg_color = rgb(255, 146, 129);
        visuals.selection.bg_fill = rgb(30, 79, 90);
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, rgb(219, 248, 250));
        visuals.widgets.inactive.bg_fill = rgb(39, 44, 54);
        visuals.widgets.inactive.weak_bg_fill = rgb(39, 44, 54);
        visuals.widgets.hovered.bg_fill = rgb(49, 59, 70);
        visuals.widgets.hovered.weak_bg_fill = rgb(49, 59, 70);
        visuals.widgets.active.bg_fill = rgb(35, 92, 104);
        visuals.widgets.active.weak_bg_fill = rgb(35, 92, 104);
        visuals.window_stroke = egui::Stroke::new(1.0_f32, rgb(55, 62, 73));
    } else {
        visuals.panel_fill = rgb(244, 247, 250);
        visuals.extreme_bg_color = Color32::WHITE;
        visuals.selection.bg_fill = rgb(203, 234, 238);
        visuals.error_fg_color = rgb(153, 48, 30);
    }
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(9.0, 4.0);
    style.spacing.interact_size.y = 24.0;
    style.text_styles.get_mut(&TextStyle::Body).unwrap().size = 13.0;
    style.text_styles.get_mut(&TextStyle::Button).unwrap().size = 13.0;
    style.text_styles.get_mut(&TextStyle::Heading).unwrap().size = 17.0;
    style
}

fn rail_heading(ui: &mut egui::Ui, label: &str) {
    ui.label(egui::RichText::new(label).strong().size(15.0));
    ui.separator();
}

const SIDEBAR_MIN_WIDTH: f32 = 42.0;
const SIDEBAR_BUTTON_WIDTH: f32 = 19.0;
const COLLAPSED_SIDEBAR_PADDING: i8 = 2;
const COLLAPSED_SIDEBAR_WIDTH: f32 = SIDEBAR_BUTTON_WIDTH + 2.0 * COLLAPSED_SIDEBAR_PADDING as f32;
const CENTRAL_MARGIN: i8 = 12;
const CENTRAL_MIN_WIDTH: f32 = 2.0 * CENTRAL_MARGIN as f32 + 8.0;

/// What a sidebar's frame did: whether its arrow was pressed, and its width
/// when open.
struct SidebarFrame {
    toggled: bool,
    width: f32,
}

/// A sidebar: its arrow, and `content` with whether it is open. Collapsed,
/// `content` draws its rail of sections and returns whether one was chosen,
/// which opens the sidebar.
fn show_sidebar(
    ctx: &egui::Context,
    left: bool,
    open: bool,
    width: f32,
    modal_open: bool,
    content: impl FnOnce(&mut egui::Ui, bool) -> bool,
) -> SidebarFrame {
    // Using distinct IDs preserves the expanded width when the narrow rail is shown.
    let side = if left { "left" } else { "right" };
    let id = egui::Id::new(("sidebar", side, open));
    let panel = if left {
        egui::SidePanel::left(id)
    } else {
        egui::SidePanel::right(id)
    }
    .default_width(width);
    // Leave space for the other arrow and the central frame even at maximum width.
    let reserved = CENTRAL_MIN_WIDTH + if left { SIDEBAR_MIN_WIDTH } else { 0.0 };
    let max_width = (ctx.available_rect().width() - reserved).max(SIDEBAR_MIN_WIDTH);
    let panel = if open {
        panel.width_range(SIDEBAR_MIN_WIDTH..=max_width)
    } else {
        panel.exact_width(COLLAPSED_SIDEBAR_WIDTH).frame(
            egui::Frame::side_top_panel(&ctx.style()).inner_margin(COLLAPSED_SIDEBAR_PADDING),
        )
    };
    let shown = panel.resizable(open && !modal_open).show(ctx, |ui| {
        ui.set_min_width(ui.available_width());
        let arrow = if left == open { "◀" } else { "▶" };
        let action = if open { "Collapse" } else { "Expand" };
        let toggled = ui
            .scope(|ui| {
                ui.spacing_mut().button_padding.x = 4.0;
                let arrow = egui::RichText::new(arrow).size(10.0);
                let button = egui::Button::new(arrow)
                    .small()
                    .min_size(egui::vec2(SIDEBAR_BUTTON_WIDTH, 0.0));
                let shortcut = if left {
                    &shortcuts::TOGGLE_LEFT_SIDEBAR
                } else {
                    &shortcuts::TOGGLE_RIGHT_SIDEBAR
                };
                ui.add_enabled(!modal_open, button)
                    .on_hover_text(shortcuts::with_shortcut(
                        ui.ctx(),
                        &format!("{action} {side} sidebar"),
                        shortcut,
                    ))
                    .clicked()
            })
            .inner;
        if open {
            // Keep wide controls from expanding the panel past the dragged divider.
            let bounds = ui.available_rect_before_wrap();
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
            body.set_clip_rect(ui.clip_rect().intersect(bounds));
            content(&mut body, true);
            toggled
        } else {
            let chosen = ui
                .add_enabled_ui(!modal_open, |ui| content(ui, false))
                .inner;
            toggled || chosen
        }
    });
    SidebarFrame {
        toggled: shown.inner,
        width: shown.response.rect.width(),
    }
}

#[derive(Clone, Copy)]
enum SidebarTabColor {
    Teal,
    Purple,
    Green,
    Amber,
    Blue,
    Red,
}

/// A search field at the top of a list of columns in a drop-down. It is
/// empty and takes the keyboard each time the list opens. Returns the
/// search, in lower case.
fn column_search(ui: &mut egui::Ui, id: impl std::hash::Hash) -> String {
    let id = egui::Id::new(("column_search", id));
    let pass = ui.ctx().cumulative_pass_nr();
    // The list was not drawn in the last pass: it has just opened.
    let opened = ui
        .data(|data| data.get_temp::<u64>(id.with("pass")))
        .is_none_or(|last| last + 2 < pass);
    let mut search = if opened {
        String::new()
    } else {
        ui.data(|data| data.get_temp::<String>(id).unwrap_or_default())
    };
    let response = ui.add(
        egui::TextEdit::singleline(&mut search)
            .hint_text("Search columns")
            .desired_width(f32::INFINITY),
    );
    if opened {
        response.request_focus();
    }
    ui.data_mut(|data| {
        data.insert_temp(id.with("pass"), pass);
        data.insert_temp(id, search.clone());
    });
    search.trim().to_lowercase()
}

/// Whether column `field`, shown as `shown`, matches a [`column_search`].
fn column_matches(search: &str, field: &str, shown: &str) -> bool {
    search.is_empty()
        || field.to_lowercase().contains(search)
        || shown.to_lowercase().contains(search)
}

/// A sidebar section's header: its name and colour, what it holds, and
/// whether its inputs have changes not yet applied.
struct SidebarSection<T> {
    id: T,
    label: &'static str,
    color: SidebarTabColor,
    /// Shown after the name, as in "Filters · 2".
    note: Option<String>,
    unapplied: bool,
    /// The heading of the group it starts or belongs to, shown above the
    /// group's first section.
    group: Option<&'static str>,
}

impl<T> From<(T, &'static str, SidebarTabColor)> for SidebarSection<T> {
    fn from((id, label, color): (T, &'static str, SidebarTabColor)) -> Self {
        Self {
            id,
            label,
            color,
            note: None,
            unapplied: false,
            group: None,
        }
    }
}

impl<T> SidebarSection<T> {
    fn note(mut self, note: Option<String>) -> Self {
        self.note = note;
        self
    }

    fn unapplied(mut self, unapplied: bool) -> Self {
        self.unapplied = unapplied;
        self
    }

    fn group(mut self, group: &'static str) -> Self {
        self.group = Some(group);
        self
    }
}

/// How many: `None` for none, so a header shows a count only when there is one.
fn count_note(count: usize) -> Option<String> {
    (count > 0).then(|| count.to_string())
}

/// The bar at the bottom of a sidebar while sections have changes not yet
/// applied: a button for each, which opens it to apply there, and Discard,
/// which puts them back as applied. Returns the section to open and whether
/// Discard was pressed.
fn unapplied_bar<T: Copy>(
    ui: &mut egui::Ui,
    id: &str,
    unapplied: &[(T, &str)],
) -> (Option<T>, bool) {
    let mut open = None;
    let mut discard = false;
    if unapplied.is_empty() {
        return (open, discard);
    }
    egui::TopBottomPanel::bottom(egui::Id::new(("unapplied_bar", id)))
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(0, 6)))
        .show_inside(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // The sections' dot, drawn: the fonts have no bullet.
                let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter()
                    .circle_filled(dot.center(), 3.5, ui.visuals().warn_fg_color);
                ui.colored_label(ui.visuals().warn_fg_color, "Not applied:");
                for (section, label) in unapplied {
                    if ui
                        .small_button(*label)
                        .on_hover_text("Open the section to apply its changes")
                        .clicked()
                    {
                        open = Some(*section);
                    }
                }
                discard = ui
                    .small_button("Discard")
                    .on_hover_text("Put these sections back as applied")
                    .clicked();
            });
        });
    (open, discard)
}

fn sidebar_tab(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    selected: bool,
    color: SidebarTabColor,
    unapplied: bool,
) -> bool {
    let (inactive, active, accent) = tab_palette(ui.visuals().dark_mode, color);
    let rgb = |(r, g, b)| Color32::from_rgb(r, g, b);
    let fill = rgb(if selected { active } else { inactive });
    let accent = rgb(accent);
    sidebar_tab_drawn(ui, width, label, selected, fill, accent, unapplied)
}

type Rgb = (u8, u8, u8);

/// A section colour's fill when closed, when open, and its text.
fn tab_palette(dark: bool, color: SidebarTabColor) -> (Rgb, Rgb, Rgb) {
    use SidebarTabColor::*;
    match (dark, color) {
        (true, Teal) => ((34, 55, 61), (30, 79, 90), (120, 207, 219)),
        (true, Purple) => ((57, 44, 69), (82, 56, 102), (211, 172, 237)),
        (true, Green) => ((41, 57, 46), (45, 81, 57), (161, 221, 173)),
        (true, Amber) => ((63, 50, 37), (88, 62, 35), (241, 198, 145)),
        (true, Red) => ((67, 38, 43), (86, 49, 56), (242, 167, 172)),
        (true, Blue) => ((40, 50, 76), (45, 67, 108), (160, 190, 243)),
        (false, Teal) => ((225, 241, 243), (194, 227, 232), (28, 94, 106)),
        (false, Purple) => ((242, 234, 249), (229, 210, 243), (104, 62, 136)),
        (false, Green) => ((229, 243, 233), (198, 230, 208), (38, 95, 57)),
        (false, Amber) => ((249, 238, 222), (239, 219, 191), (117, 72, 31)),
        (false, Red) => ((251, 228, 231), (250, 211, 217), (143, 53, 67)),
        (false, Blue) => ((230, 237, 250), (204, 220, 247), (45, 75, 134)),
    }
}

fn sidebar_tab_drawn(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    selected: bool,
    fill: Color32,
    accent: Color32,
    unapplied: bool,
) -> bool {
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding.x = 16.0;
            ui.add(
                egui::Button::new(egui::RichText::new(label).strong().color(accent))
                    .min_size(egui::vec2(width, 23.0))
                    .truncate()
                    .fill(fill)
                    .stroke(egui::Stroke::new(
                        1.0_f32,
                        if selected { accent } else { fill },
                    )),
            )
        })
        .inner;
    let center = egui::pos2(response.rect.left() + 8.0, response.rect.center().y);
    let points = if selected {
        [
            egui::vec2(-3.0, -1.5),
            egui::vec2(0.0, 1.5),
            egui::vec2(3.0, -1.5),
        ]
    } else {
        [
            egui::vec2(-1.5, -3.0),
            egui::vec2(1.5, 0.0),
            egui::vec2(-1.5, 3.0),
        ]
    };
    ui.painter().add(egui::Shape::line(
        points.into_iter().map(|point| center + point).collect(),
        egui::Stroke::new(1.0_f32, accent),
    ));
    if unapplied {
        let dot = egui::pos2(response.rect.right() - 10.0, response.rect.center().y);
        ui.painter()
            .circle_filled(dot, 3.5, ui.visuals().warn_fg_color);
    }
    let response = if unapplied {
        response.on_hover_text("Changes in this section are not applied yet")
    } else {
        response
    };
    response.clicked()
}

/// A section's two letters on a collapsed sidebar.
fn rail_label(label: &str) -> String {
    match label {
        "Map column values" => "Mp",
        "Cast column values" => "Cs",
        "Values over time" => "Vt",
        "Match readings" => "Mr",
        "Highlights" => "Hl",
        "History" => "Hi",
        "Reference lines" => "Rl",
        "Canvas" => "Cv",
        "Components" => "Cp",
        "Plots and layout" => "Pl",
        _ => return label.chars().take(2).collect(),
    }
    .to_owned()
}

/// A collapsed sidebar's sections: a small button for each, in its colour,
/// with two letters and its name on hover, and the dot of changes not yet
/// applied. Returns the section clicked, to open the sidebar at.
fn section_rail<T: Copy>(
    ui: &mut egui::Ui,
    sections: &[(T, &'static str, SidebarTabColor)],
    unapplied: impl Fn(T) -> bool,
) -> Option<T> {
    let mut chosen = None;
    ui.add_space(6.0);
    ui.spacing_mut().item_spacing.y = 3.0;
    for &(section, label, color) in sections {
        let (inactive, _, accent) = tab_palette(ui.visuals().dark_mode, color);
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(SIDEBAR_BUTTON_WIDTH, 21.0), egui::Sense::click());
        let fill = Color32::from_rgb(inactive.0, inactive.1, inactive.2);
        let text = Color32::from_rgb(accent.0, accent.1, accent.2);
        let painter = ui.painter();
        painter.rect_filled(rect, 3.0, fill);
        if response.hovered() {
            painter.rect_stroke(
                rect,
                3.0,
                egui::Stroke::new(1.0_f32, text),
                egui::StrokeKind::Inside,
            );
        }
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            rail_label(label),
            egui::FontId::proportional(9.5),
            text,
        );
        if unapplied(section) {
            painter.circle_filled(
                rect.right_top() + egui::vec2(-3.0, 3.0),
                2.5,
                ui.visuals().warn_fg_color,
            );
        }
        if response.on_hover_text(label).clicked() {
            chosen = Some(section);
        }
    }
    chosen
}

/// A section's header clicked: open it and close the others, or with
/// `several` (Ctrl or Cmd held) open it beside them; close it if open.
fn toggle_section<T: Copy + PartialEq>(
    expanded: &mut Option<T>,
    kept: &mut Vec<T>,
    section: T,
    several: bool,
) {
    let open = *expanded == Some(section) || kept.contains(&section);
    match (open, several) {
        (false, true) => {
            if let Some(current) = expanded.replace(section) {
                if !kept.contains(&current) {
                    kept.push(current);
                }
            }
        }
        (false, false) => {
            *expanded = Some(section);
            kept.clear();
        }
        (true, _) => {
            kept.retain(|&kept| kept != section);
            if *expanded == Some(section) {
                *expanded = kept.pop();
            }
        }
    }
}

/// The sections of a sidebar, each under its header, with the group
/// headings between them. A click opens a section and closes the others;
/// Ctrl-click (Cmd-click on a Mac) opens or closes one and leaves the rest.
/// `expanded` is the section opened last; the others kept open are in the
/// sidebar's memory.
fn sidebar_sections<T: Copy + Eq + std::hash::Hash + Send + Sync + 'static>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    expanded: &mut Option<T>,
    sections: impl IntoIterator<Item = impl Into<SidebarSection<T>>>,
    mut body: impl FnMut(&mut egui::Ui, T),
) {
    let width = ui.available_width();
    let id = egui::Id::new(id);
    let kept_id = id.with("kept_open");
    let mut kept: Vec<T> = ui.data(|data| data.get_temp(kept_id).unwrap_or_default());
    egui::ScrollArea::vertical().id_salt(id).show(ui, |ui| {
        let mut group = None;
        for header in sections {
            let header = header.into();
            if header.group.is_some() && header.group != group {
                group = header.group;
                ui.add_space(if ui.min_rect().height() > 0.0 {
                    6.0
                } else {
                    0.0
                });
                ui.label(
                    egui::RichText::new(header.group.unwrap_or_default().to_uppercase())
                        .small()
                        .weak(),
                );
            }
            let section = header.id;
            let open = *expanded == Some(section) || kept.contains(&section);
            let label = match &header.note {
                Some(note) => format!("{} · {note}", header.label),
                None => header.label.to_owned(),
            };
            if sidebar_tab(ui, width, &label, open, header.color, header.unapplied) {
                let several = ui.input(|input| input.modifiers.command);
                toggle_section(expanded, &mut kept, section, several);
            }
            if *expanded == Some(section) || kept.contains(&section) {
                ui.push_id(section, |ui| body(ui, section));
                ui.add_space(4.0);
            }
        }
    });
    ui.data_mut(|data| data.insert_temp(kept_id, kept));
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tab {
    Empty,
    Table,
    Figure,
    /// A combined figure of several plots.
    Combined,
    Coverage,
    Sources,
    ScanReport,
    /// The help pages, while Help → Help… has them open.
    Help,
    /// The dataset's info text, while New view → Info View has it open.
    Info,
    /// The app's own tab, by its index in [`Extension::tabs`].
    Extension(usize),
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum ViewDisplay {
    /// Not a Full or Simplified view's tab, so neither is shown. Not a
    /// choice on the display switch.
    Nothing,
    /// What a view shows first.
    #[default]
    Table,
    Plot,
}

impl ViewDisplay {
    /// The display switch toggles a view between its table and its plot.
    fn next(self) -> Self {
        match self {
            Self::Table => Self::Plot,
            Self::Plot | Self::Nothing => Self::Table,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Nothing => "Nothing",
            Self::Table => "Table",
            Self::Plot => "Plot",
        }
    }
}

/// What a view tab was asked to do.
enum TabAction {
    StartRename(u64, String),
    CancelRename,
    Rename(u64, String),
    Duplicate(u64),
    Save(u64),
    /// Keep the view in the project.
    SaveInProject(u64),
    Close(u64),
    /// Open Combine plots with this view ticked.
    Combine(u64),
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum SourcesSidebar {
    Summary,
    DeleteSources,
    AddColumn,
    MapColumnValues,
}

/// What waits for an answer to “Save changes?”: something that would lose
/// the shown dataset's unsaved changes.
#[derive(Clone, Copy)]
enum Unsaved {
    Close,
    /// Read its file, at `Desktop::open_path`, again.
    Reload,
    /// Close the project with its datasets.
    Project,
    Quit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DatasetDialog {
    Scan,
    Import,
    Open,
    Save,
    OpenDataset,
    SaveDataset,
    Merge,
}

impl DatasetDialog {
    fn label(self) -> &'static str {
        match self {
            Self::Scan => "Scan folder",
            Self::Import => "Import CSV or Excel…",
            Self::Open => "Open view",
            Self::Save => "Save view",
            Self::OpenDataset => "Open dataset",
            Self::SaveDataset => "Save dataset",
            Self::Merge => "Merge datasets…",
        }
    }
}

#[derive(Clone, Copy)]
enum MetadataRequest {
    Export,
    Import,
    Evaluate,
}

enum Finished {
    // Revisions are large, so the finished jobs that carry them box them.
    Scanned {
        workspace: PathBuf,
        scan: Box<Revision>,
        repaired: bool,
        appended: Option<Box<Revision>>,
    },
    Inspected(Vec<Vec<String>>),
    SchemasChecked(Vec<ingest::SchemaCheck>),
    ImportDraft(String),
    /// The file read for the import screen, with the first choices, or
    /// without when only the grouping changed.
    ImportRead(
        Box<ingest::table_import::Inspection>,
        Option<Box<ingest::table_import::ImportPlan>>,
    ),
    Opened(Document, Box<Revision>, Option<project::ProjectWorkspace>),
    /// A project's datasets, each opened or why not.
    ProjectOpened(Vec<project_view::OpenedDataset>),
    /// A project's datasets were copied into its folder.
    ProjectCollected(crate::projects::Collected),
    Merged(Dataset),
    DatasetSaved(PathBuf),
    Proposed(String),
    Saved,
    /// A table exported to a CSV file.
    Exported(PathBuf),
    TablePrepared(
        table_controls::TableVersion,
        Result<crate::query::ViewIndex>,
    ),
    TableEdited(
        table_controls::TableVersion,
        crate::table_view::TableHistory,
        crate::query::ViewIndex,
    ),
    TableCategories(
        table_controls::TableVersion,
        String,
        Result<Vec<crate::dataset::Value>>,
    ),
    UpasLoaded(BTreeMap<String, upas::FilterSummary>),
    UpasSaved(usize),
    ColumnsEvaluated {
        revision: String,
        evaluation: crate::calculated::Evaluation,
        unread: Option<String>,
    },
}

mod app_settings;
mod background;
mod bundled_schemas;
mod combined_view;
mod coverage_view;
mod dataset_dialogs;
mod dataset_state;
use dataset_state::DatasetState;
mod datasets;
mod exports;
mod extension;
mod link_rule;
mod linked_columns;
mod project_links;
mod project_map;
mod project_view;
mod project_views;
pub use extension::{
    App, CellLink, ColumnReader, Extension, NewDataset, RowAction, TableReader, Workbench,
};
mod help;
mod import_form;
mod info_tab;
mod local_models_panel;
mod main_window;
mod plot_controls;
mod plot_display;
mod plot_render;
#[cfg(test)]
mod reference_renders;
mod scan_dialogs;
mod shared_filters;
mod shared_plots;
mod shortcuts;
mod source_table;
mod sources_summary;
mod style_presets;
mod table_controls;
mod table_grid;
mod table_rows;
use table_rows::*;
mod analysis_window;
mod view_tabs;
mod views_file;
// The renderer lives in the library, so the command line can draw plots
// too; the app reaches its parts under their old names.
use crate::render::plot_fonts;

struct AttentionForm {
    input: ScanInput,
    schema: Option<(String, u32)>,
    offset: String,
    zone: String,
    checks: Vec<ingest::SchemaCheck>,
    draft_timestamp: String,
    draft_delimiter: String,
    draft_header_row: u32,
    draft_data_row: u32,
    draft_toml: Option<String>,
    clock_unset: bool,
    accept_unset_clock: bool,
    preview: Option<Vec<Vec<String>>>,
}

impl AttentionForm {
    fn time_settings(&self) -> Result<(Option<i32>, Option<chrono_tz::Tz>)> {
        let offset = self.offset.trim();
        let zone = self.zone.trim();
        anyhow::ensure!(
            offset.is_empty() || zone.is_empty(),
            "Choose a time zone or a fixed UTC offset"
        );
        let offset = if offset.is_empty() {
            None
        } else {
            Some(
                offset
                    .parse::<i32>()
                    .ok()
                    .filter(|offset| (-1439..=1439).contains(offset))
                    .context("Enter a UTC offset in minutes from -1439 to 1439")?,
            )
        };
        let zone = if zone.is_empty() {
            None
        } else {
            Some(
                zone.parse()
                    .ok()
                    .with_context(|| format!("Unknown IANA time zone {zone:?}"))?,
            )
        };
        Ok((offset, zone))
    }
}

/// A scan waiting for the choice of event processors in a SUMs export.
struct ProcessorChoice {
    question: ingest::ProcessorQuestion,
    selected: Vec<bool>,
    /// The chosen processors, or `None` to cancel the scan.
    reply: mpsc::Sender<Option<Vec<String>>>,
}

/// The running app's words: [`App::tagline`] and [`App::welcome`].
struct AppWords {
    tagline: &'static str,
    welcome: &'static str,
}

impl Default for AppWords {
    fn default() -> Self {
        let app = App::sensor_workbench();
        Self {
            tagline: app.tagline,
            welcome: app.welcome,
        }
    }
}

struct Desktop {
    /// The dataset shown in the window; empty when none is open.
    open: DatasetState,
    /// The other datasets open, in the order of their row, and the place of
    /// the one shown in it.
    others: Vec<DatasetState>,
    /// The open project, if any.
    projects: project_view::ProjectState,
    place: usize,
    /// Whether a scan or import adds to the dataset shown.
    add_to_open: bool,
    /// The dataset the app's extension was last told is shown.
    told: Option<u64>,
    /// What the dataset being made is made from, for its name until saved.
    making_from: String,
    /// The files chosen under Open dataset and Open view.
    open_path: String,
    open_view_path: String,
    /// Whether the dataset being opened takes the place of the one shown.
    opening_replaces: bool,
    /// The running app's words, and its menus, tabs and windows.
    words: AppWords,
    extension: Option<Box<dyn Extension>>,
    /// Whether the sidebars' widths changed since the settings were saved.
    sidebars_changed: bool,
    scan_progress: Option<Receiver<ingest::ScanProgress>>,
    scan_cancellation: Option<Arc<ingest::ScanCancellation>>,
    /// Set by a running scan that asks which processors to use.
    processor_choice: Arc<Mutex<Option<ProcessorChoice>>>,
    scan_log: Option<ScanLog>,
    root: String,
    dataset_dialog: Option<DatasetDialog>,
    /// What waits for the answer to “Save changes?”, and what waits for the
    /// save it chose.
    unsaved_prompt: Option<Unsaved>,
    after_save: Option<Unsaved>,
    /// What a save in progress keeps, and what waits for it once saved.
    saving_form: Option<serde_json::Value>,
    resume: Option<Unsaved>,
    /// Set once the person chose to quit without saving.
    quit_confirmed: bool,
    merge_paths: Vec<PathBuf>,
    show_about: bool,
    cache: String,
    schemas: String,
    schema_folder: bool,
    include_bundled_schemas: bool,
    use_custom_schemas: bool,
    scan_metadata: Vec<(String, String)>,
    source_time_zone: String,
    localize_source_time: bool,
    all_variables: bool,
    median_gap_length: bool,
    verify_scan_contents: bool,
    /// Import files the open dataset already has when appending a scan.
    import_again: bool,
    /// The help page shown, while the help window is open.
    /// The help pages are open as a tab, at `help_page`.
    help_open: bool,
    help_page: usize,
    import_form: import_form::ImportForm,
    /// The demo view to show once the demo dataset has opened.
    demo_view: Option<String>,
    table_path: String,
    tags: String,
    folder_tag_levels: String,
    sample: String,
    timestamp: String,
    sample_sheet: String,
    sample_delimiter: String,
    proposal: String,
    proposal_path: String,
    upas_path: String,
    metadata_path: String,
    metadata_request: Option<MetadataRequest>,
    /// Dataset → Export views… / Import views…, to run with the window.
    views_request: Option<views_file::ViewsRequest>,
    /// The table views offered by Export views, while it is open.
    views_export: Option<Vec<views_file::ExportChoice>>,
    /// What became of each imported view, until closed.
    views_report: Option<Vec<views_file::ImportedView>>,
    views_path: String,
    /// Columns an app shows as links, and the links clicked since it last
    /// looked.
    link_columns: BTreeSet<String>,
    cell_links: Vec<extension::CellLink>,
    /// The app's items in the tables' right-click menu, and those chosen.
    row_actions: Vec<String>,
    chosen_actions: Vec<extension::RowAction>,
    /// What the app says each column holds, with the name of the setting
    /// that shows it under the columns' names.
    column_notes: Option<(String, std::collections::BTreeMap<String, String>)>,
    /// The table drawn last, for an app with row actions.
    shown_table: Option<extension::TableReader>,
    preparing_table: bool,
    table_session: u64,
    loading_table_categories: bool,
    status: String,
    error: bool,
    job: Option<Receiver<Result<Finished>>>,
    operation_started: Option<(String, std::time::Instant)>,
    operation_log: VecDeque<String>,
    query_job: Option<Arc<records::ReadCancellation>>,
    plot_generation: u64,
    /// Tables and plots of views not on screen, kept to show them at once.
    background: background::KeptViews<background::Kept>,
    app_settings: app_settings::AppSettings,
    /// A map background being fetched from a tile server, and what the last
    /// fetch came to.
    map_tiles: plot_controls::MapTiles,
    /// Looks saved to give plots and figures, kept with the app.
    style_presets: style_presets::StylePresets,
    preset_form: style_presets::PresetForm,
    show_memory_settings: bool,
    show_assistant_settings: bool,
    /// Models on this computer, and the server running one.
    local_models: local_models_panel::LocalModels,
    /// An API key for the assistant's model, kept only while the app runs.
    assistant_key: String,
    /// Whether a view's next step to redo fits, for its history and the
    /// source revision; checked once per change, not every frame.
    redo_check: std::cell::RefCell<Option<(u64, table_controls::RedoBlock)>>,
    /// Whether a change applied after undoing is inserted before the next
    /// undone step, rather than replacing it. Shared by both History sections.
    insert_steps: bool,
    /// Where a change being applied in the background went, for the status
    /// bar once it finishes.
    placed: Option<String>,
    show_activity: bool,
    show_dataset_tools: bool,
    show_table_export: bool,
    /// The scan form's list of bundled schemas is open.
    show_bundled_schemas: bool,
    /// The toolbar's export button was clicked: ask where, then export.
    export_table_requested: bool,
    /// Prepared plots shared by view tabs and combined figures.
    shared_plots: shared_plots::SharedPlots,
}

fn imported_row_count(revision: &Revision) -> usize {
    revision
        .sources
        .iter()
        .flat_map(|source| &source.shards)
        .map(|shard| shard.rows)
        .sum()
}

#[derive(Default)]
struct ScanLog {
    total: Option<usize>,
    completed: usize,
    active_files: Vec<String>,
    /// Missions done and in all, for SUMs export zips being imported.
    missions: BTreeMap<String, (usize, usize)>,
    lines: VecDeque<String>,
    omitted: usize,
}

impl ScanLog {
    fn push(&mut self, line: String) {
        if self.lines.len() == 1_000 {
            self.lines.pop_front();
            self.omitted += 1;
        }
        self.lines.push_back(line);
    }

    fn record(&mut self, event: ingest::ScanProgress) {
        use ingest::ScanProgress::*;
        match event {
            Discovered { total } => {
                self.total = Some(total);
                self.push(format!("Found {total} supported files."));
            }
            Started { path } => self.active_files.push(path),
            Processed {
                path,
                sources,
                issues,
            } => {
                self.completed += 1;
                self.active_files.retain(|active| active != &path);
                self.missions.remove(&path);
                self.push(format!(
                    "{path} · {sources} sources accepted · {issues} issues"
                ));
            }
            Issue { path, detail } => self.push(format!("{path} · {detail}")),
            Missions { path, done, total } => {
                if self.active_files.contains(&path) {
                    self.missions.insert(path, (done, total));
                }
            }
        }
    }
}

impl Default for Desktop {
    fn default() -> Self {
        Self {
            open: DatasetState::default(),
            others: Vec::new(),
            projects: Default::default(),
            place: 0,
            add_to_open: false,
            told: None,
            making_from: String::new(),
            open_path: "sensor-dataset.swb".into(),
            open_view_path: "sensor-view.json".into(),
            opening_replaces: false,
            words: AppWords::default(),
            extension: None,
            sidebars_changed: false,
            scan_progress: None,
            scan_cancellation: None,
            processor_choice: Arc::default(),
            scan_log: None,
            root: "demo/logs".into(),
            dataset_dialog: None,
            unsaved_prompt: None,
            after_save: None,
            saving_form: None,
            resume: None,
            quit_confirmed: false,
            merge_paths: Vec::new(),
            show_about: false,
            cache: "sensor-cache".into(),
            schemas: "demo/schemas".into(),
            schema_folder: true,
            include_bundled_schemas: false,
            use_custom_schemas: true,
            scan_metadata: Vec::new(),
            source_time_zone: String::new(),
            localize_source_time: false,
            all_variables: false,
            median_gap_length: false,
            verify_scan_contents: false,
            import_again: false,
            help_open: false,
            help_page: 0,
            import_form: Default::default(),
            demo_view: None,
            table_path: "sensor-table.csv".into(),
            tags: "site, room".into(),
            folder_tag_levels: String::new(),
            sample: String::new(),
            timestamp: "timestamp".into(),
            sample_sheet: String::new(),
            sample_delimiter: ",".into(),
            proposal: String::new(),
            proposal_path: "proposed-schemas.toml".into(),
            upas_path: "filter_summary.csv".into(),
            metadata_path: "sensor-metadata.csv".into(),
            metadata_request: None,
            views_request: None,
            views_export: None,
            views_report: None,
            views_path: "sensor-views.json".into(),
            preparing_table: false,
            table_session: 0,
            link_columns: BTreeSet::new(),
            cell_links: Vec::new(),
            row_actions: Vec::new(),
            chosen_actions: Vec::new(),
            column_notes: None,
            shown_table: None,
            loading_table_categories: false,
            status: "Make a dataset, or open a saved one.".into(),
            error: false,
            job: None,
            operation_started: None,
            operation_log: VecDeque::new(),
            query_job: None,
            plot_generation: 0,
            background: background::KeptViews::new(
                app_settings::AppSettings::default().background_limit(),
            ),
            app_settings: app_settings::AppSettings::default(),
            map_tiles: Default::default(),
            style_presets: Default::default(),
            preset_form: Default::default(),
            show_memory_settings: false,
            show_assistant_settings: false,
            local_models: Default::default(),
            assistant_key: String::new(),
            redo_check: Default::default(),
            insert_steps: false,
            placed: None,
            show_activity: false,
            show_dataset_tools: false,
            show_table_export: false,
            show_bundled_schemas: false,
            export_table_requested: false,
            shared_plots: shared_plots::SharedPlots::default(),
        }
    }
}

impl Desktop {
    fn run_query(
        &mut self,
        ctx: &egui::Context,
        status: &str,
        work: impl FnOnce() -> Result<Finished> + Send + 'static,
    ) {
        let token = Arc::new(records::ReadCancellation::default());
        self.query_job = Some(Arc::clone(&token));
        self.run(ctx, status, move || token.run(work));
    }

    fn run(
        &mut self,
        ctx: &egui::Context,
        status: &str,
        work: impl FnOnce() -> Result<Finished> + Send + 'static,
    ) {
        let (send, recv) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = send.send(work());
            ctx.request_repaint();
        });
        self.operation_started = Some((
            status.trim_end_matches('…').into(),
            std::time::Instant::now(),
        ));
        self.status = status.into();
        self.error = false;
        self.job = Some(recv);
        self.loading_table_categories = false;
    }

    fn start_document(&mut self, doc: Document, revision: Revision) {
        if self
            .open
            .revision
            .as_ref()
            .is_none_or(|open| open.id != revision.id)
        {
            crate::query::forget_cached_aggregations();
        }
        self.open.latest_scan = None;
        self.open.plot_section = None;
        self.discard_table_display();
        self.open.table_state = None;
        self.open.table_controls = table_controls::Controls::default();
        self.open.sources_sidebar = Some(SourcesSidebar::Summary);
        self.open.source_table = source_table::SourcesTable::default();
        if self.open.project_workspace.is_some() && self.open.revision_cache != doc.workspace {
            self.open.project_workspace = None;
        }
        self.open.sources_open = true;
        if self
            .open
            .document
            .as_ref()
            .is_none_or(|open| open.workspace != doc.workspace)
        {
            self.close_info();
        }
        self.open.revision_cache = doc.workspace.clone();
        self.open.document = Some(doc);
        self.status = format!("{} imported records", imported_row_count(&revision));
        self.table_session = self.table_session.wrapping_add(1);
        self.open.revision = Some(Arc::new(revision));
        self.activate_view();
    }

    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.open.has_unsaved_changes()
    }

    /// Go on with what would lose unsaved changes, or ask first.
    fn unless_unsaved(&mut self, ctx: &egui::Context, action: Unsaved) {
        if self.ask_about_views_before(action) {
            return;
        }
        if self.has_unsaved_changes() {
            self.unsaved_prompt = Some(action);
        } else {
            self.proceed(ctx, action);
        }
    }

    fn proceed(&mut self, ctx: &egui::Context, action: Unsaved) {
        match action {
            Unsaved::Close => self.close_dataset(),
            Unsaved::Reload => self.start_opening(ctx, true),
            Unsaved::Project => self.close_project(ctx),
            Unsaved::Quit => self.quit(ctx),
        }
    }

    /// Whether the dataset shown is the built-in demo.
    fn demo_is_open(&self) -> bool {
        self.demo_place() == Some(self.place)
    }

    /// The built-in demo's place among the open datasets.
    fn demo_place(&self) -> Option<usize> {
        let cache = crate::demo::folder().join("cache").canonicalize().ok()?;
        self.datasets().position(|dataset| {
            dataset
                .document
                .as_ref()
                .is_some_and(|doc| doc.workspace == cache)
        })
    }

    /// Open the demo dataset, at one of its saved views if `view` is given.
    /// If the demo is open, show the view: its tab if one is open, else a
    /// new one.
    fn open_demo(&mut self, ctx: &egui::Context, view: Option<String>) {
        if let Some(place) = self.demo_place() {
            self.show_dataset(place);
            if let Some(view) = view.filter(|_| self.demo_is_open()) {
                self.show_demo_view(&view);
            }
            return;
        }
        self.demo_view = view;
        let folder = crate::demo::folder();
        self.opening_replaces = false;
        self.run(ctx, "Opening the demo dataset…", move || {
            let (doc, revision) = crate::demo::open(&folder)?;
            Ok(Finished::Opened(doc, Box::new(revision), None))
        });
    }

    /// Show a dataset read from the file `path`.
    fn open_from_file(
        &mut self,
        document: Document,
        revision: Revision,
        workspace: project::ProjectWorkspace,
        path: &Path,
    ) {
        self.open_document(document, revision, Some(workspace));
        self.open.project_path = path.display().to_string();
        self.note_saved_form();
    }

    /// Take the dataset as saved as it is, after the tabs it opens with.
    fn note_saved_form(&mut self) {
        self.open.saved_form = self
            .open
            .document
            .as_ref()
            .zip(self.open.revision.as_ref())
            .and_then(|(doc, revision)| project::saved_form(doc, revision).ok());
    }

    fn show_demo_view(&mut self, view: &str) {
        let Some(doc) = self.open.document.as_mut() else {
            return;
        };
        let open = doc
            .views()
            .into_iter()
            .find(|(_, name, _)| name == view)
            .map(|(id, _, _)| id);
        let shown = match open {
            Some(id) => {
                self.open.hidden_views.remove(&id);
                doc.select_view(id);
                Ok(())
            }
            // A view with a plot shows it, as the help page that opens it does.
            None => doc.load_view(view).map(|id| {
                let plotted = doc
                    .table_history(id)
                    .is_some_and(|history| !history.plot_settings().general.y.is_empty());
                if plotted {
                    self.open.view_displays.insert(id, ViewDisplay::Plot);
                }
            }),
        };
        match shown {
            Ok(()) => {
                self.activate_view();
                self.status = format!("Demo dataset · {view}");
                self.error = false;
            }
            Err(error) => self.show_error(error),
        }
    }

    fn visible_views(&self) -> Vec<(u64, String, ViewPane)> {
        self.open.document.as_ref().map_or_else(Vec::new, |doc| {
            doc.views()
                .into_iter()
                .filter(|(id, _, _)| !self.open.hidden_views.contains(id))
                .collect()
        })
    }

    fn activate_view(&mut self) {
        let views = self.visible_views();
        let Some(doc) = &mut self.open.document else {
            return;
        };
        let current = views
            .iter()
            .find(|view| view.0 == doc.active_view())
            .or_else(|| views.first());
        self.open.tab = match current {
            Some((id, name, pane)) => {
                doc.select_view(*id);
                self.open.view_name.clone_from(name);
                match pane {
                    ViewPane::Table => Tab::Table,
                    ViewPane::Figure => Tab::Figure,
                    ViewPane::Coverage => Tab::Coverage,
                    ViewPane::Combined => Tab::Combined,
                }
            }
            None => {
                self.open.view_name.clear();
                if self.open.sources_open {
                    Tab::Sources
                } else if self.open.info_open {
                    Tab::Info
                } else {
                    Tab::Empty
                }
            }
        };
        self.error = false;
    }

    fn poll(&mut self) {
        let Some(job) = &self.job else { return };
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("The background task stopped unexpectedly"))
            }
        };
        let result = if matches!(&result, Ok(Finished::TableEdited(..)))
            && self
                .query_job
                .as_ref()
                .is_some_and(|token| token.requested())
        {
            Err(records::ReadCancelled.into())
        } else {
            result
        };
        self.job = None;
        self.preparing_table = false;
        self.loading_table_categories = false;
        self.query_job = None;
        self.scan_cancellation = None;
        let replaces = std::mem::take(&mut self.opening_replaces);
        self.poll_scan_progress();
        if self.scan_progress.take().is_some() {
            if let Some(log) = &mut self.scan_log {
                let message = match &result {
                    Ok(Finished::Scanned { scan, .. }) => format!(
                        "Scan finished · {} logical sources · {} issues",
                        scan.sources.len(),
                        scan.issues.len()
                    ),
                    Err(error) if error.is::<ingest::ScanCancelled>() => "Scan cancelled.".into(),
                    Err(error) => format!("Scan failed · {error:#}"),
                    _ => String::new(),
                };
                log.active_files.clear();
                log.push(message);
            }
        }
        if let Some((name, started)) = self.operation_started.take() {
            let outcome = match &result {
                Ok(Finished::Scanned { scan, .. }) if scan.sources.is_empty() => {
                    "No files passed validation".into()
                }
                Err(error)
                | Ok(Finished::TablePrepared(_, Err(error)))
                | Ok(Finished::TableCategories(_, _, Err(error)))
                    if error.is::<records::ReadCancelled>()
                        || error.is::<ingest::ScanCancelled>() =>
                {
                    "Cancelled".into()
                }
                Err(error)
                | Ok(Finished::TablePrepared(_, Err(error)))
                | Ok(Finished::TableCategories(_, _, Err(error))) => {
                    format!("Failed · {error:#}")
                }
                Ok(_) => "Completed".into(),
            };
            if self.operation_log.len() == 200 {
                self.operation_log.pop_front();
            }
            self.operation_log.push_back(format!(
                "{name} · {outcome} · {:.2} s",
                started.elapsed().as_secs_f64()
            ));
        }
        match result {
            Ok(Finished::Scanned {
                workspace,
                scan,
                repaired,
                appended,
            }) => {
                self.projects.shown = false;
                let (scan, appended) = (*scan, appended.map(|revision| *revision));
                if !repaired && appended.is_none() && !scan.sources.is_empty() {
                    self.add_dataset();
                }
                if matches!(self.dataset_dialog, Some(DatasetDialog::Import)) {
                    self.dataset_dialog = None;
                }
                self.open.attention = None;
                self.open.sources_open = true;
                if repaired && self.open.document.is_some() {
                    self.status = if scan.sources.is_empty() {
                        "Import settings updated. No files passed validation in the repaired scan."
                    } else {
                        "Import settings updated. The repaired scan is ready to open."
                    }
                    .into();
                    self.open.repaired_revision = Some((workspace, Arc::new(scan)));
                    self.open.tab = Tab::ScanReport;
                    return;
                }
                self.open.repaired_revision = None;
                if let Some(revision) = appended {
                    let mut doc = self
                        .open
                        .document
                        .take()
                        .expect("append requires an open dataset");
                    doc.revision.clone_from(&revision.id);
                    let (before, earlier_issues) =
                        self.open.revision.as_ref().map_or((0, 0), |current| {
                            (current.sources.len(), current.issues.len())
                        });
                    // The scan report shows the sources added, and what the
                    // append found too: files skipped or changed, and values
                    // that can't be read.
                    let mut scan = scan;
                    let mut added = revision.sources.iter().skip(before).peekable();
                    let scanned = scan.sources.len();
                    scan.sources.retain(|source| {
                        let kept = added.peek().is_some_and(|next| {
                            next.path == source.path
                                && next.sheet == source.sheet
                                && next.content_hash == source.content_hash
                        });
                        if kept {
                            added.next();
                        }
                        kept
                    });
                    let skipped = scanned - scan.sources.len();
                    scan.issues.extend(
                        revision
                            .issues
                            .iter()
                            .skip(earlier_issues + scan.issues.len())
                            .cloned(),
                    );
                    let added = revision.sources.len().saturating_sub(before);
                    self.start_document(doc, revision);
                    self.open.latest_scan = Some((workspace, Arc::new(scan)));
                    self.status = match skipped {
                        0 => format!("Added {added} sources. Save dataset to keep the changes."),
                        _ => format!(
                            "Added {added} sources; skipped {skipped} already in the dataset \
                             (see Needs attention). Save dataset to keep the changes."
                        ),
                    };
                } else if !scan.sources.is_empty() {
                    self.open.saved_form = None;
                    self.open.made_from = std::mem::take(&mut self.making_from);
                    let doc = Document::new(workspace, scan.id.clone());
                    self.open.view_displays.clear();
                    self.open.plot_controls.clear();
                    self.open.plot_display = plot_display::PlotDisplay::default();
                    self.open.hidden_views.clear();
                    self.start_document(doc, scan);
                } else if self.open.document.is_some() {
                    self.open.latest_scan = Some((workspace, Arc::new(scan)));
                    self.status =
                        "No files passed schema validation. No sources were added.".into();
                    self.error = true;
                } else {
                    self.status = "No files passed schema validation.".into();
                    self.open.project_workspace = None;
                    self.open.revision_cache = workspace;
                    self.open.revision = Some(Arc::new(scan));
                    self.open.document = None;
                    self.open.table = None;
                    self.error = true;
                }
                self.open.tab = Tab::Sources;
            }
            Ok(Finished::ProjectOpened(datasets)) => self.finish_opening_project(datasets),
            Ok(Finished::ProjectCollected(collected)) => self.finish_collecting(collected),
            Ok(Finished::Opened(doc, revision, workspace)) => {
                self.projects.shown = false;
                if !replaces {
                    self.add_dataset();
                }
                if let Some(workspace) = workspace {
                    let path = PathBuf::from(self.open_path.trim());
                    self.open_from_file(doc, *revision, workspace, &path);
                } else {
                    self.open_document(doc, *revision, None);
                    self.open.document_path = self.open_view_path.trim().to_owned();
                    self.note_saved_form();
                }
                if self.demo_is_open() {
                    self.open.project_path = "demo-dataset.swb".into();
                    self.status =
                        "Opened the demo dataset. Load view lists its saved views.".into();
                    if let Some(view) = self.demo_view.take() {
                        self.show_demo_view(&view);
                    }
                }
            }
            Ok(Finished::Merged(dataset)) => {
                self.projects.shown = false;
                let (doc, revision, workspace) = dataset.into_parts();
                self.add_dataset();
                self.open.made_from = "Merged dataset".into();
                self.open_document(doc, revision, workspace);
                self.open.saved_form = None;
                self.open.project_path = "merged-dataset.swb".into();
                self.status = format!(
                    "Merged {} sources. Save dataset to keep the result.",
                    self.open
                        .revision
                        .as_ref()
                        .map_or(0, |revision| revision.sources.len())
                );
            }
            Ok(Finished::Inspected(rows)) => {
                if let Some(attention) = &mut self.open.attention {
                    attention.preview = Some(rows);
                }
                self.status = "Source preview ready.".into();
            }
            Ok(Finished::ImportDraft(toml)) => {
                if let Some(attention) = &mut self.open.attention {
                    attention.draft_toml = Some(toml);
                }
                self.status = "Schema draft ready.".into();
            }
            Ok(Finished::SchemasChecked(checks)) => {
                if let Some(attention) = &mut self.open.attention {
                    attention.checks = checks;
                }
                self.status = "Schema checks complete.".into();
            }
            Ok(Finished::ImportRead(inspection, plan)) => {
                self.import_form.read(*inspection, plan.map(|plan| *plan));
                self.status = "Read the file. Check each column, then import it.".into();
            }
            Ok(Finished::Proposed(proposal)) => {
                self.proposal = proposal;
                self.status = "Schema proposal ready to review.".into();
            }
            Ok(Finished::TablePrepared(version, result)) => self.finish_table(version, result),
            Ok(Finished::TableEdited(version, history, index)) => {
                self.finish_table_edit(version, history, index);
            }
            Ok(Finished::TableCategories(version, field, result)) => {
                self.finish_table_categories(version, field, result);
            }
            Ok(Finished::Saved) => {
                self.open.saved_form = self.saving_form.take();
                self.status = "Saved.".into();
            }
            Ok(Finished::Exported(path)) => {
                self.status = format!("Exported the table to {}.", path.display());
            }
            Ok(Finished::DatasetSaved(path)) => {
                self.open.saved_form = self.saving_form.take();
                self.resume = self.after_save.take();
                self.open.project_path = path.to_string_lossy().into_owned();
                self.status = format!("Dataset saved to {}.", path.display());
            }
            Ok(Finished::UpasLoaded(updates)) => {
                let count = updates.len();
                if let Some(doc) = &mut self.open.document {
                    if let Err(error) = doc.set_upas_filters(updates) {
                        self.show_error(error);
                        return;
                    }
                }
                self.status =
                    format!("Loaded {count} UPAS filter rows. Save the dataset to keep them.");
            }
            Ok(Finished::UpasSaved(count)) => {
                self.status = format!("Saved {count} UPAS filter rows.")
            }
            Ok(Finished::ColumnsEvaluated {
                revision,
                evaluation,
                unread,
            }) => self.finish_evaluation(&revision, evaluation, unread),
            Err(error) if error.is::<records::ReadCancelled>() => {
                self.status = "Operation cancelled.".into();
            }
            Err(error) if error.is::<ingest::ScanCancelled>() => {
                self.status = "Scan cancelled.".into();
            }
            Err(error) => self.show_error(error),
        }
    }

    fn show_error(&mut self, error: anyhow::Error) {
        self.error = true;
        self.status = format!("{error:#}");
    }

    fn open_document(
        &mut self,
        doc: Document,
        revision: Revision,
        workspace: Option<project::ProjectWorkspace>,
    ) {
        self.open.attention = None;
        self.open.repaired_revision = None;
        self.open.view_displays.clear();
        self.open.plot_controls.clear();
        self.open.plot_display = plot_display::PlotDisplay::default();
        self.open.hidden_views.clear();
        self.open.project_views.clear();
        if workspace.is_some() {
            // Keep the document's view history intact. Only Sources opens
            // initially, and explicitly loaded views get fresh tab IDs.
            self.open
                .hidden_views
                .extend(doc.views().into_iter().map(|(id, _, _)| id));
        }
        self.start_document(doc, revision);
        self.open.project_workspace = workspace.map(Arc::new);
    }

    fn selectable_display_view(&self) -> Option<u64> {
        if self.open.tab != Tab::Table {
            return None;
        }
        let doc = self.open.document.as_ref()?;
        let view = doc.active_view();
        matches!(
            doc.table_history(view)?.layout(),
            crate::table_view::TableLayout::Full | crate::table_view::TableLayout::Simplified
        )
        .then_some(view)
    }

    fn table_display(&self) -> ViewDisplay {
        if self.open.tab != Tab::Table {
            return ViewDisplay::Nothing;
        }
        self.selectable_display_view()
            .map_or(ViewDisplay::Table, |view| {
                self.open
                    .view_displays
                    .get(&view)
                    .copied()
                    .unwrap_or_default()
            })
    }

    fn cycle_view_display(&mut self, view: u64) {
        let next = self.table_display().next();
        self.open.view_displays.insert(view, next);
        if next != ViewDisplay::Table {
            self.hide_table_display();
        }
    }

    /// Prepare tables and plots again when a dataset they link to changed.
    fn follow_linked_datasets(&mut self, ctx: &egui::Context) {
        const EVERY: std::time::Duration = std::time::Duration::from_secs(2);
        let Some(doc) = &self.open.document else {
            return;
        };
        let (watch, looked) = &mut self.open.linked;
        if self.job.is_some() || looked.is_some_and(|looked| looked.elapsed() < EVERY) {
            return;
        }
        *looked = Some(std::time::Instant::now());
        if watch.changed(doc) {
            self.background.clear();
            self.shared_plots.lock().clear();
            self.open.figures.forget_prepared();
            self.table_session = self.table_session.wrapping_add(1);
            ctx.request_repaint();
        }
    }

    /// Move other views' prepared tables and plots to the background, and
    /// drop this view's plot once it is out of date.
    fn keep_hidden_views_in_background(&mut self, display: ViewDisplay) {
        let active_view = self.open.document.as_ref().map(|doc| doc.active_view());
        if display != ViewDisplay::Plot
            && self
                .open
                .plot_display
                .is_stale(self.table_session, self.plot_generation)
        {
            if self.open.plot_display.view() != active_view {
                self.keep_plot_in_background();
            }
            self.open
                .plot_display
                .forget_stale(self.table_session, self.plot_generation);
        }
        if self
            .open
            .prepared_table
            .as_ref()
            .is_some_and(|prepared| Some(prepared.version.view) != active_view)
        {
            self.keep_table_in_background();
        }
    }

    /// Forget the prepared table, as when the dataset changes.
    fn discard_table_display(&mut self) {
        self.hide_table_display();
        self.open.prepared_table = None;
        // The sources changed or the dataset closed, so nothing kept fits.
        self.background.forget_dataset(self.open.id);
        self.shared_plots.lock().clear();
    }

    /// Stop showing the table. A finished preparation is kept, so switching
    /// back to the table shows it at once while its settings are unchanged;
    /// one still running is cancelled, so it does not hold up the plot.
    fn hide_table_display(&mut self) {
        // Dropping the raw grid cancels its in-flight viewport read and
        // releases its cache. It is quick to open again.
        self.open.table = None;
        if std::mem::take(&mut self.preparing_table) {
            if let Some(token) = self.query_job.take() {
                token.cancel();
            }
            self.job = None;
            self.operation_started = None;
            self.status.clear();
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let ready = self.prepared_for_current_view().is_some();
        let configured = ready
            || self
                .open
                .revision
                .as_ref()
                .is_some_and(|revision| revision.has_local_time())
            || self
                .active_table_state()
                .is_some_and(|state| state.settings != Default::default());
        if configured {
            self.open.table = None;
        }
        let ready = ready || (configured && self.restore_table_from_background());
        if configured && !ready {
            if ui.is_enabled() && self.job.is_none() {
                self.prepare_table(ctx);
            }
            ui.weak("Preparing table…");
        }
        if let Some(error) = self
            .prepared_for_current_view()
            .and_then(|table| table.result.as_ref().err())
        {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button("Retry").clicked() {
                self.open.prepared_table = None;
            }
            return;
        }
        let (Some(doc), Some(revision)) = (&self.open.document, &self.open.revision) else {
            return;
        };
        let (table, session) = if configured {
            let Some(previous) = self
                .open
                .prepared_table
                .as_mut()
                .filter(|prepared| prepared.version.view == doc.active_view())
            else {
                return;
            };
            if !ready && previous.result.is_ok() {
                ui.weak("Showing the previous result while the table updates.");
            }
            (previous.result.as_mut().ok(), previous.version.generation)
        } else {
            if self.open.table.is_none() {
                self.open.table = records::TableIndex::new(revision).ok().map(RawTable::new);
            }
            (self.open.table.as_mut(), self.table_session)
        };
        let Some(table) = table else {
            return;
        };
        table.poll();
        if let Some(error) = &table.error {
            let retry = ui
                .horizontal(|ui| {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                    ui.button("Retry").clicked()
                })
                .inner;
            if retry {
                table.error = None;
            }
        }

        // A view's highlights, from its history; raw records have none.
        let highlights = if configured {
            doc.table_history(doc.active_view())
                .map(|history| history.highlights())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let painted = table_grid::Highlights::new(&highlights, ui.visuals());
        table.set_highlights(highlights);
        let names = table.index.fields();
        let column_count = names.len();
        let (drawn, visible_columns, clicked) = table.grid.show(
            ui,
            egui::Id::new(("records", session, doc.active_view())),
            &names,
            table.index.row_count(),
            &table.cache,
            &painted,
            &self.link_columns,
            &self.row_actions,
            self.column_notes
                .as_ref()
                .filter(|_| self.app_settings.column_notes)
                .map(|(_, notes)| notes),
        );
        if !self.row_actions.is_empty() {
            let shown = extension::TableReader::new(
                names.iter().map(|name| (*name).to_owned()).collect(),
                extension::ColumnReader::new(
                    Arc::clone(&table.index),
                    0,
                    doc.workspace.clone(),
                    Arc::clone(revision),
                    self.open.project_workspace.clone(),
                ),
            );
            if let Some((row, column, action)) = clicked.action {
                self.chosen_actions.push(extension::RowAction {
                    action,
                    row,
                    column: names[column].to_owned(),
                    table: shown.clone(),
                });
            }
            self.shown_table = Some(shown);
        }
        if let Some((row, column)) = clicked.link {
            let value = table
                .cache
                .row(row)
                .and_then(|(start, cached)| cached.cells.get(column.checked_sub(start)?))
                .cloned()
                .unwrap_or_default();
            let view = if configured {
                self.open.view_name.clone()
            } else {
                String::new()
            };
            self.cell_links.push(extension::CellLink::new(
                names[column].to_owned(),
                value,
                row,
                view,
                extension::ColumnReader::new(
                    Arc::clone(&table.index),
                    column,
                    doc.workspace.clone(),
                    Arc::clone(revision),
                    self.open.project_workspace.clone(),
                ),
            ));
        }
        if !drawn.is_empty() && !visible_columns.is_empty() && ui.is_enabled() {
            table.prefetch(
                drawn,
                visible_columns,
                column_count,
                ReadTarget {
                    workspace: &doc.workspace,
                    revision,
                    project_workspace: &self.open.project_workspace,
                },
                ctx,
            );
        }
    }

    fn sources_sidebar(&mut self, ui: &mut egui::Ui) {
        use SidebarTabColor::*;
        use SourcesSidebar::*;
        let mut expanded = self.open.sources_sidebar;
        sidebar_sections(
            ui,
            "sources_sections",
            &mut expanded,
            [
                (Summary, "Summary", Teal),
                (DeleteSources, "Delete sources", Purple),
                (AddColumn, "Add column", Green),
                (MapColumnValues, "Map column values", Amber),
            ],
            |ui, section| match section {
                DeleteSources => self.open.source_table.delete_sidebar(ui),
                AddColumn => self.add_column_sidebar(ui),
                MapColumnValues => self.map_column_sidebar(ui),
                Summary => self.sources_summary(ui),
            },
        );
        self.open.sources_sidebar = expanded;
    }
}

#[derive(Clone, Copy)]
enum PathDialog {
    Folder,
    Open(&'static [&'static str]),
    Save(&'static str),
    /// Save a table: CSV or Parquet, by the name's extension.
    SaveTable,
}

fn browse_path(parent: &eframe::Frame, value: &mut String, title: &str, mode: PathDialog) {
    if let Some(mut path) = choose_path(parent, value, title, mode) {
        let extension = match mode {
            PathDialog::Save(extension) => Some(extension),
            PathDialog::SaveTable => Some("csv"),
            _ => None,
        };
        if let Some(extension) = extension {
            if path.extension().is_none() {
                path.set_extension(extension);
            }
        }
        *value = path.to_string_lossy().into_owned();
    }
}

fn choose_path(
    parent: &eframe::Frame,
    value: &str,
    title: &str,
    mode: PathDialog,
) -> Option<PathBuf> {
    let current = Path::new(value.trim());
    let mut dialog = rfd::FileDialog::new().set_parent(parent).set_title(title);
    if let Ok(absolute) = std::path::absolute(if current.as_os_str().is_empty() {
        Path::new(".")
    } else {
        current
    }) {
        if let Some(directory) = absolute.ancestors().find(|path| path.is_dir()) {
            dialog = dialog.set_directory(directory);
        }
        if matches!(mode, PathDialog::Save(_) | PathDialog::SaveTable) && !absolute.is_dir() {
            if let Some(name) = absolute.file_name().and_then(|name| name.to_str()) {
                dialog = dialog.set_file_name(name);
            }
        }
    }

    match mode {
        PathDialog::Folder => dialog.pick_folder(),
        PathDialog::Open(extensions) => dialog
            .add_filter(extensions.join(" / ").to_uppercase(), extensions)
            .pick_file(),
        PathDialog::Save(extension) => dialog
            .add_filter(extension.to_uppercase(), &[extension])
            .save_file(),
        PathDialog::SaveTable => dialog
            .add_filter("CSV", &["csv"])
            .add_filter("Parquet", &["parquet"])
            .save_file(),
    }
}

fn path_field(
    parent: &eframe::Frame,
    ui: &mut egui::Ui,
    value: &mut String,
    title: &str,
    mode: PathDialog,
) {
    let width = (ui.available_width() - 100.0).clamp(75.0, 200.0);
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(value).desired_width(width));
        if ui.button("Browse…").clicked() {
            browse_path(parent, value, title, mode);
        }
    });
}

fn browsable_path_input(
    parent: &eframe::Frame,
    ui: &mut egui::Ui,
    label: &str,
    value: &mut String,
    width: f32,
    mode: PathDialog,
) {
    ui.label(label);
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(value).desired_width(width))
            .on_hover_text(value.as_str());
        if ui.button("Browse…").clicked() {
            browse_path(parent, value, label, mode);
        }
    });
    ui.end_row();
}

impl eframe::App for Desktop {
    /// A local model's server stops with the app.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // The sidebars as left, for next time.
        if self.sidebars_changed {
            let _ = self.app_settings.save();
        }
        self.local_models = Default::default();
    }

    fn update(&mut self, ctx: &egui::Context, parent: &mut eframe::Frame) {
        self.poll_scan_progress();
        self.poll();
        self.poll_local_models();
        self.follow_linked_datasets(ctx);
        self.follow_view_datasets(ctx);
        self.follow_shared_filters(ctx);
        if self.job.is_none() {
            // A save that ended otherwise than saved leaves nothing to resume.
            self.saving_form = None;
            self.after_save = None;
        }
        self.reopen_project_datasets(ctx);
        self.open_waiting_view(ctx);
        if let Some(action) = self.resume.take() {
            self.proceed(ctx, action);
        }
        // Quitting asks first when the open dataset has unsaved changes.
        if ctx.input(|input| input.viewport().close_requested())
            && !self.quit_confirmed
            && (self.any_unsaved() || !self.changed_views(|_| true).is_empty())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.stay();
            self.quit(ctx);
        }
        // Shared prepared plots take what the background cap leaves.
        self.shared_plots.lock().set_budget(
            self.background
                .limit()
                .saturating_sub(self.background.bytes()),
        );
        let modal_open = self.dataset_dialog.is_some()
            || self.unsaved_prompt.is_some()
            || self.projects.dialog.is_some()
            || self.projects.views_prompt.is_some()
            || self.show_about
            || self.open.attention.is_some()
            || self.show_dataset_tools
            || self.show_table_export
            || self.views_export.is_some()
            || self.views_report.is_some()
            || self.open.table_controls.dialog.is_some()
            || self.open.figures.dialog.is_some()
            || self.open.source_table.modal_open();
        self.keyboard_shortcuts(ctx, modal_open);
        self.menu_bar(ctx, modal_open);
        match self.metadata_request.take() {
            Some(MetadataRequest::Export) => self.export_metadata(parent),
            Some(MetadataRequest::Import) => self.import_metadata(parent),
            Some(MetadataRequest::Evaluate) => self.evaluate_columns(ctx),
            None => {}
        }
        if let Some(request) = self.views_request.take() {
            self.run_views_request(request, parent);
        }
        self.dataset_row(ctx, modal_open);
        if self.told != Some(self.open.id) {
            self.told = Some(self.open.id);
            self.with_extension(ctx, |extension, workbench| {
                extension.dataset_shown(workbench)
            });
        }
        let project_shown = self.project_shown();
        if !project_shown {
            egui::TopBottomPanel::top("top_sidebar").show(ctx, |ui| {
                ui.add_enabled_ui(self.job.is_none() && !modal_open, |ui| self.view_tabs(ui));
            });
        }
        self.status_bar(ctx);
        self.activity_panel(ctx);
        if project_shown {
            self.project_screen(ctx, parent, modal_open);
        } else {
            self.dataset_screen(ctx, modal_open);
        }
        self.tool_dialogs(ctx, parent);
        self.views_dialogs(ctx, parent);
        self.analysis_window(ctx);
        self.view_dialog(ctx);
        self.combine_dialog(ctx);
        self.source_table_modal(ctx);
        self.dataset_popup(ctx, parent);
        self.bundled_schemas_dialog(ctx, parent);
        self.project_popup(ctx, parent);
        self.views_popup(ctx);
        self.unsaved_popup(ctx, parent);
        self.show_attention_dialog(ctx);
        self.processor_dialog(ctx);
        self.memory_settings(ctx);
        self.assistant_settings(ctx);
        self.about_dialog(ctx);
        self.with_extension(ctx, |extension, workbench| {
            extension.windows(ctx, workbench)
        });
    }
}

impl Desktop {
    /// The shown dataset's sidebars, and its view or tab between them.
    fn dataset_screen(&mut self, ctx: &egui::Context, modal_open: bool) {
        let display = self.table_display();
        self.sidebars(ctx, modal_open, display);
        // A hidden plot keeps its prepared series and bitmap, and one still
        // being prepared finishes in the background, so switching back shows
        // it at once. Once the table or plot settings change it is out of
        // date, and is dropped.
        self.keep_hidden_views_in_background(display);
        if display != ViewDisplay::Table {
            self.hide_table_display();
        }
        self.central_view(ctx, modal_open, display);
    }

    /// Help → Help…: open the help pages as a tab, beside the views.
    fn open_help(&mut self) {
        self.projects.shown = false;
        self.help_open = true;
        self.open.tab = Tab::Help;
    }

    /// Close the Help tab. Returns whether a view should be shown in its
    /// place.
    fn close_help(&mut self) -> bool {
        self.help_open = false;
        if self.open.tab != Tab::Help {
            return false;
        }
        if self.open.document.is_some() {
            return true;
        }
        self.open.tab = if self.open.sources_open {
            Tab::Sources
        } else if self.open.revision.is_some() || self.open.repaired_revision.is_some() {
            Tab::ScanReport
        } else {
            Tab::Empty
        };
        false
    }

    /// The Help tab: the list of pages, and the page chosen.
    fn help_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut page = self.help_page.min(help::PAGES.len() - 1);
        let mut action = None;
        let busy = self.job.is_some();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(200.0);
                for (index, help_page) in help::PAGES.iter().enumerate() {
                    if ui
                        .selectable_label(page == index, help_page.title)
                        .clicked()
                    {
                        page = index;
                    }
                }
                ui.separator();
                if ui
                    .add_enabled(!busy, egui::Button::new("Open demo dataset"))
                    .clicked()
                {
                    action = Some(help::Action::OpenDemo(String::new()));
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt(("help_page", page))
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        // Clear of the scroll bar, and short enough lines to read.
                        ui.set_width((ui.available_width() - 14.0).clamp(200.0, 860.0));
                        ui.add_enabled_ui(!busy, |ui| {
                            if let Some(chosen) = help::show(ui, help::PAGES[page].text) {
                                action = Some(chosen);
                            }
                        });
                    });
                });
        });
        self.help_page = page;
        match action {
            Some(help::Action::OpenDemo(view)) => {
                self.open_demo(ctx, (!view.is_empty()).then_some(view));
            }
            Some(help::Action::ImportDemo(file)) => {
                match crate::demo::import_file(&crate::demo::folder(), &file) {
                    Ok(path) => {
                        self.import_form.path = path.to_string_lossy().into_owned();
                        self.dataset_dialog = Some(DatasetDialog::Import);
                        self.read_import_file(ctx, None, false);
                    }
                    Err(error) => self.show_error(error),
                }
            }
            None => {}
        }
    }
}

/// How long a test waits for work in the background before it is taken to
/// hang. Datasets open many times slower on GitHub's Windows machines.
#[cfg(test)]
const TEST_LIMIT: std::time::Duration = std::time::Duration::from_secs(180);

#[cfg(test)]
mod table_tests {
    use super::*;

    #[test]
    fn tabs_rename_duplicate_and_save_from_their_menu() -> Result<()> {
        use crate::table_view::{Sort, TableEdit, TableLayout};
        let temp = tempfile::tempdir()?;
        let mut doc = Document::new(temp.path().to_path_buf(), "revision".into());
        let view = doc.add_table(TableLayout::Simplified)?;
        doc.table_history_mut(view)?.push(TableEdit::Sort {
            by: Some(Sort {
                field: "timestamp".into(),
                descending: false,
            }),
        })?;
        let mut app = Desktop {
            open: DatasetState {
                document: Some(doc),
                ..Default::default()
            },
            ..Desktop::default()
        };
        app.activate_view();
        app.open.view_displays.insert(view, ViewDisplay::Plot);

        // Double-click starts renaming; Escape keeps the old name.
        app.apply_tab_action(TabAction::StartRename(view, "Simplified Table 1".into()));
        assert!(matches!(app.open.renaming, Some((id, _, true)) if id == view));
        app.apply_tab_action(TabAction::CancelRename);
        assert!(app.open.renaming.is_none());
        app.apply_tab_action(TabAction::Rename(view, "Daily means".into()));
        assert_eq!(app.open.view_name, "Daily means");
        assert_eq!(app.status, "Renamed the view “Daily means”.");
        // A name already open is refused.
        app.apply_tab_action(TabAction::Rename(view, "Main view".into()));
        assert!(app.error);

        // Duplicating opens and selects the copy, showing what the original did.
        assert!(app.apply_tab_action(TabAction::Duplicate(view)));
        let doc = app.open.document.as_ref().unwrap();
        let copy = doc.active_view();
        assert_ne!(copy, view);
        assert_eq!(app.open.view_displays.get(&copy), Some(&ViewDisplay::Plot));
        assert_eq!(doc.table_history(copy).unwrap().edits().len(), 1);
        assert_eq!(
            app.status,
            "Opened a copy of “Daily means” as “Daily means (copy)”."
        );

        // Saving uses the tab's name, replacing a saved view of that name.
        app.apply_tab_action(TabAction::Save(view));
        assert_eq!(app.status, "Saved the view “Daily means” in this dataset.");
        app.apply_tab_action(TabAction::Save(view));
        assert_eq!(
            app.status,
            "Replaced the saved view “Daily means” in this dataset."
        );
        let doc = app.open.document.as_ref().unwrap();
        assert!(doc.saved_view_names().any(|name| name == "Daily means"));
        Ok(())
    }

    #[test]
    fn an_installed_app_suggests_the_users_folders_not_the_working_folder() {
        let data = tempfile::tempdir().unwrap();
        std::env::set_var("SENSOR_WORKBENCH_DATA", data.path());
        let mut app = Desktop::default();
        app.use_user_folders();
        std::env::remove_var("SENSOR_WORKBENCH_DATA");
        assert_eq!(Path::new(&app.cache), data.path().join("cache"));
        let demo = crate::demo::folder();
        assert_eq!(Path::new(&app.root), demo.join("logs"));
        assert_eq!(Path::new(&app.schemas), demo.join("schemas.toml"));
        assert!(!app.schema_folder);
        for path in [
            &app.open.project_path,
            &app.open.document_path,
            &app.table_path,
            &app.proposal_path,
        ] {
            assert!(Path::new(path).is_absolute(), "{path}");
        }
        assert!(app.open.project_path.ends_with("sensor-dataset.swb"));
    }

    #[test]
    fn a_table_exports_to_csv_and_shows_plot_settings_beside_it() {
        use crate::demo;
        let ctx = egui::Context::default();
        let mut app = Desktop::default();
        app.open_demo(&ctx, Some(demo::TABLE_VIEW.into()));
        let wait = |app: &mut Desktop| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while app.job.is_some() && std::time::Instant::now() < deadline {
                app.poll();
                thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        wait(&mut app);
        assert!(app.demo_is_open(), "{}", app.status);
        assert_eq!(app.table_display(), ViewDisplay::Table);

        // The toolbar's export writes the view as set up.
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("table.csv");
        app.export_table(&ctx, path.clone());
        wait(&mut app);
        assert_eq!(
            app.status,
            format!("Exported the table to {}.", path.display())
        );
        let csv = std::fs::read_to_string(&path).unwrap();
        assert!(
            csv.starts_with("identifier,timestamp,Hours,site,particle-monitor_PM2.5\n"),
            "{csv}"
        );
        assert!(csv.lines().count() > 2);

        // With the table shown, the right sidebar has the plot settings.
        let view = app.selectable_display_view().unwrap();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.plot_sidebar(ui));
        });
        assert!(app.open.plot_controls.contains_key(&view));
        assert_eq!(app.table_display(), ViewDisplay::Table);
    }

    #[test]
    fn help_opens_as_a_tab_that_stays_open_beside_the_views() {
        let mut app = Desktop::default();
        app.open_help();
        assert!(app.help_open && app.open.tab == Tab::Help);
        // Without a dataset, closing it goes back to the start.
        assert!(!app.close_help());
        assert!(!app.help_open && app.open.tab == Tab::Empty);

        // A demo button leaves the tab open behind the view it opens.
        use crate::demo;
        let ctx = egui::Context::default();
        app.open_help();
        app.help_page = 3;
        app.open_demo(&ctx, Some(demo::HOURLY_VIEW.into()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.job.is_some() && std::time::Instant::now() < deadline {
            app.poll();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.demo_is_open(), "{}", app.status);
        assert!(app.help_open && app.open.tab == Tab::Table && app.help_page == 3);
        app.open_help();
        assert_eq!(app.help_page, 3);
        // With a dataset, closing it shows the active view again.
        assert!(app.close_help());
        app.activate_view();
        assert!(app.open.tab == Tab::Table && app.open.view_name == demo::HOURLY_VIEW);
        // Closing it from another tab leaves that tab.
        app.open_help();
        app.open.tab = Tab::Sources;
        assert!(!app.close_help());
        assert!(app.open.tab == Tab::Sources);
    }

    #[test]
    fn the_dataset_info_opens_as_a_tab_and_is_saved_with_the_dataset() -> Result<()> {
        use crate::demo;
        let ctx = egui::Context::default();
        let mut app = Desktop::default();
        app.open_info();
        assert!(!app.open.info_open, "Info needs an open dataset");
        app.open_demo(&ctx, Some(demo::TABLE_VIEW.into()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.job.is_some() && std::time::Instant::now() < deadline {
            app.poll();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.demo_is_open(), "{}", app.status);
        assert!(!app.has_unsaved_changes());

        app.open_info();
        assert!(app.open.info_open && app.open.tab == Tab::Info && app.open.info_text.is_empty());
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.info_tab(ui));
        });
        // Typed text is only a draft until saved.
        app.open.info_text = "  Demo logs from two sites.\nPM2.5 in µg/m³.\n\n".into();
        assert_eq!(app.open.document.as_ref().unwrap().info(), "");
        app.save_info();
        let doc = app.open.document.as_ref().unwrap();
        assert_eq!(doc.info(), "Demo logs from two sites.\nPM2.5 in µg/m³.");
        assert_eq!(app.open.info_text, doc.info());
        assert_eq!(app.status, "Dataset info saved.");
        // The info is part of what a dataset save keeps.
        assert!(app.has_unsaved_changes());
        let form = project::saved_form(doc, app.open.revision.as_ref().unwrap())?;
        assert_eq!(form[0]["info"], doc.info());

        // Closing the tab drops a draft; opening it again starts from the
        // saved text.
        app.open.info_text.push_str(" Draft");
        assert!(app.close_info());
        app.activate_view();
        assert!(app.open.tab == Tab::Table && !app.open.info_open);
        app.open_info();
        assert_eq!(
            app.open.info_text,
            "Demo logs from two sites.\nPM2.5 in µg/m³."
        );
        // Saving an empty text clears it.
        app.open.info_text.clear();
        app.save_info();
        assert_eq!(app.open.document.as_ref().unwrap().info(), "");
        assert_eq!(app.status, "Dataset info cleared.");
        // Closing the dataset closes the tab.
        app.close_dataset();
        assert!(!app.open.info_open && app.open.tab == Tab::Empty);
        Ok(())
    }

    #[test]
    fn the_demo_opens_at_a_help_view_and_shows_others_without_reopening() -> Result<()> {
        use crate::demo;
        let ctx = egui::Context::default();
        let mut app = Desktop::default();
        let wait = |app: &mut Desktop| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while app.job.is_some() && std::time::Instant::now() < deadline {
                app.poll();
                thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(app.job.is_none(), "The demo did not open");
        };
        app.open_demo(&ctx, Some(demo::HOURLY_VIEW.into()));
        wait(&mut app);
        assert!(app.demo_is_open(), "{}", app.status);
        assert_eq!(app.open.revision.as_ref().unwrap().sources.len(), 4);
        assert!(app.open.tab == Tab::Table && app.open.view_name == demo::HOURLY_VIEW);
        assert!(app.table_display() == ViewDisplay::Plot);
        assert_eq!(app.open.project_path, "demo-dataset.swb");
        // Another view opens beside it, at once; one already open is shown.
        let tabs = app.visible_views().len();
        app.open_demo(&ctx, Some(demo::LINE_VIEW.into()));
        assert!(app.job.is_none() && app.open.view_name == demo::LINE_VIEW);
        app.open_demo(&ctx, Some(demo::HOURLY_VIEW.into()));
        assert!(app.job.is_none() && app.open.view_name == demo::HOURLY_VIEW);
        assert_eq!(app.visible_views().len(), tabs + 1);
        // A view without a plot shows its table.
        app.open_demo(&ctx, Some(demo::TABLE_VIEW.into()));
        assert!(app.table_display() == ViewDisplay::Table);
        // A combined figure opens as a figure tab.
        app.open_demo(&ctx, Some(demo::GRID_FIGURE.into()));
        let doc = app.open.document.as_ref().unwrap();
        assert!(
            doc.figure_history(doc.active_view()).is_some(),
            "{}",
            app.status
        );
        assert!(!app.has_unsaved_changes());
        // It opens beside another dataset, whose changes stay.
        app.close_dataset();
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        std::fs::create_dir_all(&root)?;
        std::fs::write(
            root.join("p.csv"),
            "timestamp,pm25\n2026-01-05T07:00:00Z,10\n",
        )?;
        let cache = temp.path().join("cache");
        let revision = ingest::scan(
            &root,
            &cache,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        app.start_document(
            Document::new(cache.canonicalize()?, revision.id.clone()),
            revision,
        );
        app.open_demo(&ctx, None);
        wait(&mut app);
        assert!(app.unsaved_prompt.is_none() && app.demo_is_open());
        assert_eq!(app.dataset_count(), 2);
        // Opening it again shows the one open.
        app.show_dataset(0);
        assert!(!app.demo_is_open() && app.has_unsaved_changes());
        app.open_demo(&ctx, None);
        assert!(app.job.is_none() && app.demo_is_open());
        assert_eq!(app.dataset_count(), 2);
        Ok(())
    }

    #[test]
    fn scanning_again_keeps_views_and_opens_the_combined_sources() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = Desktop {
            cache: temp.path().join("cache").display().to_string(),
            schemas: "demo/schemas.toml".into(),
            add_to_open: true,
            ..Desktop::default()
        };
        let scan =
            |app: &mut Desktop, folder: &str, levels: &str, name: Option<&str>| -> Result<()> {
                let root = temp.path().join(folder);
                std::fs::create_dir_all(root.join("site-a/room-1"))?;
                if let Some(name) = name {
                    std::fs::write(
                        root.join("site-a/room-1").join(name),
                        "timestamp,pm25\n2026-01-05T07:00:00Z,10\n",
                    )?;
                }
                app.root = root.display().to_string();
                app.folder_tag_levels = levels.into();
                app.start_scan(&ctx);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                while app.job.is_some() && std::time::Instant::now() < deadline {
                    app.poll();
                    thread::sleep(std::time::Duration::from_millis(5));
                }
                assert!(app.job.is_none(), "Scan did not finish");
                Ok(())
            };

        scan(&mut app, "first", "site, room", Some("particles.csv"))?;
        assert!(!app.error, "{}", app.status);
        let doc = app.open.document.as_mut().unwrap();
        doc.add_view(ViewPane::Table)?;
        let views = doc.views();
        // The same file again: skipped unless asked to import it again.
        scan(&mut app, "second", "building, floor", Some("particles.csv"))?;
        assert_eq!(imported_row_count(app.open.revision.as_ref().unwrap()), 1);
        assert!(app.open.revision.as_ref().unwrap().issues[0]
            .detail
            .contains("Already in the dataset"));
        let report = &app.open.latest_scan.as_ref().unwrap().1;
        assert!(report.sources.is_empty());
        assert!(report.issues[0].detail.contains("Already in the dataset"));
        assert!(
            app.status.contains("Added 0 sources; skipped 1"),
            "{}",
            app.status
        );
        app.import_again = true;
        scan(&mut app, "second", "building, floor", Some("particles.csv"))?;
        assert!(!app.error, "{}", app.status);
        assert!(app.open.tab == Tab::Sources && app.open.sources_open);
        assert_eq!(app.open.document.as_ref().unwrap().views(), views);
        assert!(app.open.table.is_none());
        assert_eq!(imported_row_count(app.open.revision.as_ref().unwrap()), 2);
        let current = Arc::clone(app.open.revision.as_ref().unwrap());
        assert_eq!(current.sources[0].tags["site"], "site-a");
        assert_eq!(current.sources[1].tags["building"], "site-a");
        scan(&mut app, "empty", "building, floor", None)?;
        assert!(Arc::ptr_eq(app.open.revision.as_ref().unwrap(), &current));
        assert!(app.open.table.is_none());
        assert_eq!(imported_row_count(app.open.revision.as_ref().unwrap()), 2);
        Ok(())
    }

    #[test]
    fn portable_dataset_opens_only_sources_and_releases_its_workspace_on_close() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("logs");
        std::fs::create_dir_all(&root)?;
        std::fs::write(
            root.join("particles.csv"),
            "timestamp,pm25\n2026-01-05T07:00:00Z,10\n",
        )?;
        let cache = temp.path().join("cache");
        let config = Config::load(Path::new("demo/schemas.toml"))?;
        let revision = ingest::scan(&root, &cache, &config)?;
        let mut document = Document::new(cache.canonicalize()?, revision.id.clone());
        let table = document.add_table(crate::table_view::TableLayout::Full)?;
        document.save_view(table, "Measurements", false)?;
        let coverage = document.add_view(ViewPane::Coverage)?;
        document.save_view(coverage, "Saved coverage", false)?;
        let path = temp.path().join("dataset.swb");
        project::save(&path, &document, &revision)?;
        let (document, revision, workspace) = project::open(&path)?;
        let extracted = workspace.path().to_owned();
        let mut app = Desktop::default();
        app.open_document(document, revision, Some(workspace));
        assert!(app.open.tab == Tab::Sources && app.open.sources_open);
        assert!(app.visible_views().is_empty());
        assert!(app.open.view_name.is_empty());
        assert!(app.open.table.is_none());
        for (name, expected) in [
            ("Measurements", Tab::Table),
            ("Saved coverage", Tab::Coverage),
        ] {
            let id = app.open.document.as_mut().unwrap().load_view(name)?;
            app.activate_view();
            assert!(app.open.tab == expected);
            assert_eq!(app.visible_views().len(), 1);
            assert_eq!(app.open.view_name, name);
            app.open.document.as_mut().unwrap().close_view(id)?;
            app.activate_view();
            assert!(app.open.tab == Tab::Sources && app.visible_views().is_empty());
        }
        let index = records::TableIndex::new(app.open.revision.as_ref().unwrap())?;
        app.open.table = Some(RawTable::new(index));
        let cancellation = Arc::clone(&app.open.table.as_ref().unwrap().cancellation);

        app.close_dataset();

        assert!(cancellation.requested());
        assert!(
            app.open.document.is_none() && app.open.revision.is_none() && app.open.table.is_none()
        );
        assert!(app.open.tab == Tab::Empty && !app.open.sources_open);
        assert!(!extracted.exists());
        assert!(cache.is_dir() && path.is_file());
        Ok(())
    }

    #[test]
    fn row_cache_keeps_recent_blocks_for_reverse_scrolling() {
        let mut cache = RowCache::default();
        for block in 0..TABLE_CACHE_BLOCKS {
            cache.insert(
                block,
                2..3,
                vec![CachedRow {
                    cells: vec![block.to_string()],
                    marks: Vec::new(),
                }],
            );
        }
        assert!(!cache.touch(0, &(1..3)));
        assert!(cache.touch(0, &(2..3)));
        cache.insert(TABLE_CACHE_BLOCKS, 1..2, Vec::new());
        let (start, row) = cache.row(0).unwrap();
        assert_eq!(start, 2);
        assert_eq!(row.cells[0], "0");
        assert!(cache.row(TABLE_BLOCK_ROWS).is_none());
        let last = (TABLE_CACHE_BLOCKS - 1) * TABLE_BLOCK_ROWS;
        assert!(cache.row(last).is_some());
        assert_eq!(cache.blocks.len(), TABLE_CACHE_BLOCKS);
    }

    #[test]
    fn table_constructs_only_viewport_rows_at_large_offsets() {
        use egui_extras::{Column, TableBuilder};

        let ctx = egui::Context::default();
        let mut drawn = Vec::new();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 390.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    TableBuilder::new(ui)
                        .column(Column::initial(180.0).clip(true))
                        .vertical_scroll_offset(TABLE_ROW_HEIGHT * 500_000.0)
                        .body(|body| {
                            body.rows(TABLE_ROW_HEIGHT, 1_000_000, |mut row| {
                                drawn.push(row.index());
                                row.col(|ui| {
                                    ui.label("Record");
                                });
                            });
                        });
                });
            },
        );
        assert!(drawn.len() < 30);
        assert!(drawn.contains(&500_000));
        assert!(drawn[0] >= 499_999);
    }
}
