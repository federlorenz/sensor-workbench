use anyhow::{Context, Result};
use eframe::egui::{self, Color32, TextStyle};
use sensor_workbench::{
    dataset::{FieldKind, SourceEdit},
    ingest, metadata,
    model::*,
    project, records, upas, Dataset,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver},
        Arc, Mutex,
    },
    thread,
};

/// The window and taskbar icon; the installers' icon is `assets/icon/icon.png`.
fn window_icon() -> Option<egui::IconData> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(include_bytes!(
        "../assets/icon/icon-256.png"
    )));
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

pub fn launch() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1260.0, 800.0])
        .with_min_inner_size([870.0, 560.0])
        .with_app_id("sensor-workbench");
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(icon);
    }
    eframe::run_native(
        "Sensor Workbench",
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

fn show_sidebar(
    ctx: &egui::Context,
    left: bool,
    open: bool,
    modal_open: bool,
    content: impl FnOnce(&mut egui::Ui),
) -> bool {
    // Using distinct IDs preserves the expanded width when the narrow rail is shown.
    let side = if left { "left" } else { "right" };
    let id = egui::Id::new(("sidebar", side, open));
    let panel = if left {
        egui::SidePanel::left(id).default_width(195.0)
    } else {
        egui::SidePanel::right(id).default_width(325.0)
    };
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
    panel
        .resizable(open && !modal_open)
        .show(ctx, |ui| {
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
                    ui.add_enabled(!modal_open, button)
                        .on_hover_text(format!("{action} {side} sidebar"))
                        .clicked()
                })
                .inner;
            if open {
                // Keep wide controls from expanding the panel past the dragged divider.
                let bounds = ui.available_rect_before_wrap();
                let mut body = ui.new_child(egui::UiBuilder::new().max_rect(bounds));
                body.set_clip_rect(ui.clip_rect().intersect(bounds));
                content(&mut body);
            }
            toggled
        })
        .inner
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

fn sidebar_tab(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    selected: bool,
    color: SidebarTabColor,
) -> bool {
    use SidebarTabColor::*;
    let (inactive, active, accent) = match (ui.visuals().dark_mode, color) {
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
    };
    let rgb = |(r, g, b)| Color32::from_rgb(r, g, b);
    let fill = rgb(if selected { active } else { inactive });
    let accent = rgb(accent);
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
    response.clicked()
}

fn sidebar_sections<T: Copy + Eq + std::hash::Hash>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    expanded: &mut Option<T>,
    sections: impl IntoIterator<Item = (T, &'static str, SidebarTabColor)>,
    mut body: impl FnMut(&mut egui::Ui, T),
) {
    let width = ui.available_width();
    egui::ScrollArea::vertical().id_salt(id).show(ui, |ui| {
        for (section, label, color) in sections {
            let open = *expanded == Some(section);
            if sidebar_tab(ui, width, label, open, color) {
                *expanded = (!open).then_some(section);
            }
            if *expanded == Some(section) {
                ui.push_id(section, |ui| body(ui, section));
                ui.add_space(4.0);
            }
        }
    });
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
/// the open dataset's unsaved changes.
#[derive(Clone, Copy)]
enum Unsaved {
    Close,
    Dialog(DatasetDialog),
    Quit,
    /// Open the built-in demo dataset (at `Desktop::demo_view`, if set).
    OpenDemo,
}

#[derive(Clone, Copy)]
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
    Merged(Dataset),
    DatasetSaved(PathBuf),
    Proposed(String),
    Saved,
    /// A table exported to a CSV file.
    Exported(PathBuf),
    TablePrepared(
        table_controls::TableVersion,
        Result<sensor_workbench::query::ViewIndex>,
    ),
    TableEdited(
        table_controls::TableVersion,
        sensor_workbench::table_view::TableHistory,
        sensor_workbench::query::ViewIndex,
    ),
    TableCategories(
        table_controls::TableVersion,
        String,
        Result<Vec<sensor_workbench::dataset::Value>>,
    ),
    UpasLoaded(BTreeMap<String, upas::FilterSummary>),
    UpasSaved(usize),
    ColumnsEvaluated {
        revision: String,
        evaluation: sensor_workbench::calculated::Evaluation,
        unread: Option<String>,
    },
}

mod app_settings;
mod background;
mod bundled_schemas;
mod combined_view;
mod coverage_view;
mod help;
mod import_form;
mod plot_controls;
mod plot_display;
mod plot_render;
#[cfg(test)]
mod reference_renders;
mod shared_plots;
mod source_table;
mod table_controls;
mod table_grid;
// The renderer lives in the library, so the command line can draw plots
// too; the app reaches its parts under their old names.
use sensor_workbench::render::plot_fonts;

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

struct Desktop {
    scan_progress: Option<Receiver<ingest::ScanProgress>>,
    scan_cancellation: Option<Arc<ingest::ScanCancellation>>,
    /// Set by a running scan that asks which processors to use.
    processor_choice: Arc<Mutex<Option<ProcessorChoice>>>,
    scan_log: Option<ScanLog>,
    attention: Option<AttentionForm>,
    repaired_revision: Option<(PathBuf, Arc<Revision>)>,
    latest_scan: Option<(PathBuf, Arc<Revision>)>,
    root: String,
    dataset_dialog: Option<DatasetDialog>,
    /// The open dataset as last opened or saved, to tell whether it has
    /// unsaved changes; none for one never saved, such as a new scan.
    saved_form: Option<serde_json::Value>,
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
    document_path: String,
    project_path: String,
    project_workspace: Option<Arc<project::ProjectWorkspace>>,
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
    revision: Option<Arc<Revision>>,
    revision_cache: PathBuf,
    document: Option<Document>,
    view_name: String,
    table: Option<RawTable>,
    prepared_table: Option<table_controls::PreparedTable>,
    preparing_table: bool,
    view_displays: BTreeMap<u64, ViewDisplay>,
    hidden_views: BTreeSet<u64>,
    table_controls: table_controls::Controls,
    table_session: u64,
    table_state: Option<Arc<table_controls::TableState>>,
    loading_table_categories: bool,
    tab: Tab,
    status: String,
    error: bool,
    job: Option<Receiver<Result<Finished>>>,
    operation_started: Option<(String, std::time::Instant)>,
    operation_log: VecDeque<String>,
    query_job: Option<Arc<records::ReadCancellation>>,
    left_sidebar_open: bool,
    right_sidebar_open: bool,
    plot_section: Option<plot_controls::Section>,
    plot_controls: BTreeMap<u64, plot_controls::Controls>,
    plot_display: plot_display::PlotDisplay,
    plot_generation: u64,
    /// Tables and plots of views not on screen, kept to show them at once.
    background: background::KeptViews<background::Kept>,
    app_settings: app_settings::AppSettings,
    show_memory_settings: bool,
    /// Whether a view's next step to redo fits, for its history and the
    /// source revision; checked once per change, not every frame.
    redo_check: std::cell::RefCell<Option<(u64, table_controls::RedoBlock)>>,
    /// Whether a change applied after undoing is inserted before the next
    /// undone step, rather than replacing it. Shared by both History sections.
    insert_steps: bool,
    /// The tab being renamed, its name as typed, and whether its text field
    /// still needs focus.
    renaming: Option<(u64, String, bool)>,
    /// Where a change being applied in the background went, for the status
    /// bar once it finishes.
    placed: Option<String>,
    show_activity: bool,
    sources_open: bool,
    source_table: source_table::SourcesTable,
    sources_sidebar: Option<SourcesSidebar>,
    show_dataset_tools: bool,
    show_table_export: bool,
    /// The scan form's list of bundled schemas is open.
    show_bundled_schemas: bool,
    /// The toolbar's export button was clicked: ask where, then export.
    export_table_requested: bool,
    /// Combined figure tabs: their sections, drawing and the Combine plots
    /// window.
    figures: combined_view::Figures,
    /// Coverages View tabs' settings being edited and coverage worked out.
    coverage: coverage_view::CoverageViews,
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

const TABLE_ROW_HEIGHT: f32 = 18.0;
const TABLE_BLOCK_ROWS: usize = 256;
const TABLE_CACHE_BLOCKS: usize = 8;
const TABLE_COLUMN_OVERSCAN: usize = 3;

type CachedRow = Vec<String>;
type TableRange = std::ops::Range<usize>;

struct CachedBlock {
    columns: TableRange,
    rows: Vec<CachedRow>,
}

struct PendingBlock {
    block: usize,
    columns: TableRange,
    receiver: Receiver<Result<Vec<CachedRow>>>,
}

/// A table's rows: the imported records or a prepared view. Both indexes are
/// large and differ in size, so they are boxed.
enum TableRows {
    Imported(Box<records::TableIndex>),
    View(Box<sensor_workbench::query::ViewIndex>),
}

impl TableRows {
    fn row_count(&self) -> usize {
        match self {
            Self::Imported(index) => index.row_count(),
            Self::View(index) => index.row_count(),
        }
    }

    fn fields(&self) -> Vec<&str> {
        match self {
            Self::Imported(index) => ["timestamp_utc", "source"]
                .into_iter()
                .chain(index.columns().iter().map(String::as_str))
                .chain([IDENTIFIER])
                .collect(),
            Self::View(index) => index.fields().iter().map(String::as_str).collect(),
        }
    }

    fn field_kinds(&self) -> Vec<FieldKind> {
        match self {
            Self::Imported(index) => [FieldKind::Timestamp, FieldKind::Text]
                .into_iter()
                .chain(index.column_kinds().iter().copied())
                .chain([FieldKind::Text])
                .collect(),
            Self::View(index) => index.field_kinds().to_vec(),
        }
    }

    fn read(
        &self,
        workspace: &Path,
        revision: &Revision,
        range: TableRange,
        columns: TableRange,
    ) -> Result<Vec<CachedRow>> {
        Ok(match self {
            Self::Imported(index) => {
                let width = index.columns().len();
                let offset = |column: usize| column.saturating_sub(2).min(width);
                index
                    .read_columns(
                        workspace,
                        revision,
                        range,
                        offset(columns.start)..offset(columns.end),
                    )?
                    .into_iter()
                    .map(|row| {
                        let mut cells = Vec::with_capacity(columns.len());
                        if columns.contains(&0) {
                            cells.push(time_label(row.time));
                        }
                        if columns.contains(&1) {
                            cells.push(row.source);
                        }
                        cells.extend(row.values);
                        if columns.contains(&(width + 2)) {
                            cells.push(row.identifier);
                        }
                        cells
                    })
                    .collect()
            }
            Self::View(index) => index
                .read_columns(workspace, revision, range, columns.clone())?
                .into_iter()
                .map(|row| {
                    index.fields()[columns.clone()]
                        .iter()
                        .zip(row)
                        .map(|(field, value)| {
                            sensor_workbench::query::display_view_cell(field, value)
                        })
                        .collect()
                })
                .collect(),
        })
    }
}

#[derive(Default)]
struct RowCache {
    // Least recently used first. Each row block holds a horizontal window.
    blocks: VecDeque<(usize, CachedBlock)>,
}

impl RowCache {
    fn row(&self, index: usize) -> Option<(usize, &CachedRow)> {
        let block = index / TABLE_BLOCK_ROWS;
        let (_, cached) = self.blocks.iter().find(|(key, _)| *key == block)?;
        Some((
            cached.columns.start,
            cached.rows.get(index % TABLE_BLOCK_ROWS)?,
        ))
    }

    fn touch(&mut self, block: usize, columns: &TableRange) -> bool {
        let Some(pos) = self.blocks.iter().position(|(key, cached)| {
            *key == block
                && cached.columns.start <= columns.start
                && cached.columns.end >= columns.end
        }) else {
            return false;
        };
        let entry = self.blocks.remove(pos).expect("block position exists");
        self.blocks.push_back(entry);
        true
    }

    fn insert(&mut self, block: usize, columns: TableRange, rows: Vec<CachedRow>) {
        self.blocks.retain(|(key, _)| *key != block);
        self.blocks
            .push_back((block, CachedBlock { columns, rows }));
        if self.blocks.len() > TABLE_CACHE_BLOCKS {
            self.blocks.pop_front();
        }
    }
}

struct RawTable {
    index: Arc<TableRows>,
    grid: table_grid::TableGrid,
    cache: RowCache,
    pending: Option<PendingBlock>,
    cancellation: Arc<records::ReadCancellation>,
    error: Option<String>,
    last_top: usize,
    scrolling_down: bool,
}

/// The dataset a background table read works on, kept alive while it runs.
#[derive(Clone, Copy)]
struct ReadTarget<'a> {
    workspace: &'a Path,
    revision: &'a Arc<Revision>,
    project_workspace: &'a Option<Arc<project::ProjectWorkspace>>,
}

impl RawTable {
    /// Roughly how much memory the table keeps: its index and the text of
    /// the rows read for the grid.
    fn memory_bytes(&self) -> usize {
        let index = match &*self.index {
            TableRows::View(index) => index.memory_bytes(),
            TableRows::Imported(_) => 0,
        };
        let text: usize = self
            .cache
            .blocks
            .iter()
            .flat_map(|(_, block)| &block.rows)
            .flatten()
            .map(|cell| std::mem::size_of::<String>() + cell.capacity())
            .sum();
        index + text
    }

    fn new(index: records::TableIndex) -> Self {
        Self::with_index(TableRows::Imported(Box::new(index)))
    }

    fn with_index(index: TableRows) -> Self {
        Self {
            grid: table_grid::TableGrid::new(&index.fields(), index.field_kinds()),
            index: Arc::new(index),
            cache: RowCache::default(),
            pending: None,
            cancellation: Arc::default(),
            error: None,
            last_top: 0,
            scrolling_down: true,
        }
    }

    fn poll(&mut self) {
        let Some(pending) = &self.pending else {
            return;
        };
        match pending.receiver.try_recv() {
            Ok(Ok(rows)) => self
                .cache
                .insert(pending.block, pending.columns.clone(), rows),
            Ok(Err(error)) => self.error = Some(format!("{error:#}")),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some("Table reader stopped unexpectedly".into());
            }
        }
        self.pending = None;
    }

    fn prefetch(
        &mut self,
        drawn: TableRange,
        visible_columns: TableRange,
        column_count: usize,
        target: ReadTarget<'_>,
        ctx: &egui::Context,
    ) {
        let ReadTarget {
            workspace,
            revision,
            project_workspace,
        } = target;
        if drawn.start != self.last_top {
            self.scrolling_down = drawn.start > self.last_top;
            self.last_top = drawn.start;
        }

        let first_block = drawn.start / TABLE_BLOCK_ROWS;
        let last_block = (drawn.end - 1) / TABLE_BLOCK_ROWS;
        let mut missing = None;
        for block in first_block..=last_block {
            if !self.cache.touch(block, &visible_columns) {
                missing.get_or_insert(block);
            }
        }
        if self.pending.is_some() || self.error.is_some() {
            return;
        }

        let total = self.index.row_count();
        let adjacent = if self.scrolling_down {
            (last_block + 1 < total.div_ceil(TABLE_BLOCK_ROWS)).then_some(last_block + 1)
        } else {
            first_block.checked_sub(1)
        };
        let Some(block) = missing
            .or_else(|| adjacent.filter(|&block| !self.cache.touch(block, &visible_columns)))
        else {
            return;
        };
        let offset = block * TABLE_BLOCK_ROWS;
        let range = offset..offset.saturating_add(TABLE_BLOCK_ROWS).min(total);
        let (send, receiver) = mpsc::channel();
        let columns = visible_columns.start.saturating_sub(TABLE_COLUMN_OVERSCAN)
            ..(visible_columns.end + TABLE_COLUMN_OVERSCAN).min(column_count);
        self.pending = Some(PendingBlock {
            block,
            columns: columns.clone(),
            receiver,
        });
        let index = Arc::clone(&self.index);
        let revision = Arc::clone(revision);
        let workspace = workspace.to_path_buf();
        let project_workspace = project_workspace.clone();
        let cancellation = Arc::clone(&self.cancellation);
        let ctx = ctx.clone();
        thread::spawn(move || {
            // Keep the extracted portable dataset alive through any in-flight read.
            let _project_workspace = project_workspace;
            let started = std::env::var_os("SENSOR_WORKBENCH_PROFILE_TABLE")
                .map(|_| std::time::Instant::now());
            let (rows, width) = (range.len(), columns.len());
            let result = cancellation.run(|| index.read(&workspace, &revision, range, columns));
            if let Some(started) = started {
                eprintln!(
                    "Table viewport: {:.3}s ({rows} rows × {width} columns)",
                    started.elapsed().as_secs_f64()
                );
            }
            let _ = send.send(result);
            ctx.request_repaint();
        });
    }
}

impl Drop for RawTable {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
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
            scan_progress: None,
            scan_cancellation: None,
            processor_choice: Arc::default(),
            scan_log: None,
            attention: None,
            repaired_revision: None,
            latest_scan: None,
            root: "demo/logs".into(),
            dataset_dialog: None,
            saved_form: None,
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
            document_path: "sensor-view.json".into(),
            project_path: "sensor-dataset.swb".into(),
            project_workspace: None,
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
            revision: None,
            revision_cache: PathBuf::new(),
            document: None,
            view_name: String::new(),
            table: None,
            prepared_table: None,
            preparing_table: false,
            view_displays: BTreeMap::new(),
            hidden_views: BTreeSet::new(),
            table_controls: table_controls::Controls::default(),
            table_session: 0,
            table_state: None,
            loading_table_categories: false,
            tab: Tab::Empty,
            status: "Scan a folder or open a saved dataset.".into(),
            error: false,
            job: None,
            operation_started: None,
            operation_log: VecDeque::new(),
            query_job: None,
            left_sidebar_open: true,
            right_sidebar_open: true,
            plot_section: None,
            plot_controls: BTreeMap::new(),
            plot_display: plot_display::PlotDisplay::default(),
            plot_generation: 0,
            background: background::KeptViews::new(
                app_settings::AppSettings::default().background_limit(),
            ),
            app_settings: app_settings::AppSettings::default(),
            show_memory_settings: false,
            redo_check: Default::default(),
            insert_steps: false,
            renaming: None,
            placed: None,
            show_activity: false,
            sources_open: false,
            source_table: source_table::SourcesTable::default(),
            sources_sidebar: Some(SourcesSidebar::Summary),
            show_dataset_tools: false,
            show_table_export: false,
            show_bundled_schemas: false,
            export_table_requested: false,
            figures: combined_view::Figures::default(),
            coverage: coverage_view::CoverageViews::default(),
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
            .revision
            .as_ref()
            .is_none_or(|open| open.id != revision.id)
        {
            sensor_workbench::query::forget_cached_aggregations();
        }
        self.latest_scan = None;
        self.plot_section = None;
        self.discard_table_display();
        self.table_state = None;
        self.table_controls = table_controls::Controls::default();
        self.sources_sidebar = Some(SourcesSidebar::Summary);
        self.source_table = source_table::SourcesTable::default();
        if self.project_workspace.is_some() && self.revision_cache != doc.workspace {
            self.project_workspace = None;
        }
        self.sources_open = true;
        self.revision_cache = doc.workspace.clone();
        self.document = Some(doc);
        self.status = format!("{} imported records", imported_row_count(&revision));
        self.table_session = self.table_session.wrapping_add(1);
        self.revision = Some(Arc::new(revision));
        self.activate_view();
    }

    /// Whether the open dataset has changes a save would keep: none was
    /// opened or saved, or it differs from that.
    fn has_unsaved_changes(&self) -> bool {
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return false;
        };
        match (&self.saved_form, project::saved_form(doc, revision)) {
            (Some(saved), Ok(current)) => *saved != current,
            _ => true,
        }
    }

    /// Go on with what would lose unsaved changes, or ask first.
    fn unless_unsaved(&mut self, ctx: &egui::Context, action: Unsaved) {
        if self.has_unsaved_changes() {
            self.unsaved_prompt = Some(action);
        } else {
            self.proceed(ctx, action);
        }
    }

    fn proceed(&mut self, ctx: &egui::Context, action: Unsaved) {
        match action {
            Unsaved::Close => self.close_dataset(),
            Unsaved::Dialog(dialog) => self.confirm_dataset_dialog(ctx, dialog),
            Unsaved::Quit => {
                self.quit_confirmed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Unsaved::OpenDemo => {
                let folder = sensor_workbench::demo::folder();
                self.run(ctx, "Opening the demo dataset…", move || {
                    let (doc, revision) = sensor_workbench::demo::open(&folder)?;
                    Ok(Finished::Opened(doc, Box::new(revision), None))
                });
            }
        }
    }

    /// Whether the open dataset is the built-in demo.
    fn demo_is_open(&self) -> bool {
        let cache = sensor_workbench::demo::folder().join("cache");
        self.document
            .as_ref()
            .zip(cache.canonicalize().ok())
            .is_some_and(|(doc, cache)| doc.workspace == cache)
    }

    /// Open the demo dataset, at one of its saved views if `view` is given.
    /// If the demo is open, show the view: its tab if one is open, else a
    /// new one.
    fn open_demo(&mut self, ctx: &egui::Context, view: Option<String>) {
        if self.demo_is_open() {
            if let Some(view) = view {
                self.show_demo_view(&view);
            }
            return;
        }
        self.demo_view = view;
        self.unless_unsaved(ctx, Unsaved::OpenDemo);
    }

    fn show_demo_view(&mut self, view: &str) {
        let Some(doc) = self.document.as_mut() else {
            return;
        };
        let open = doc
            .views()
            .into_iter()
            .find(|(_, name, _)| name == view)
            .map(|(id, _, _)| id);
        let shown = match open {
            Some(id) => {
                self.hidden_views.remove(&id);
                doc.select_view(id);
                Ok(())
            }
            // A view with a plot shows it, as the help page that opens it does.
            None => doc.load_view(view).map(|id| {
                let plotted = doc
                    .table_history(id)
                    .is_some_and(|history| !history.plot_settings().general.y.is_empty());
                if plotted {
                    self.view_displays.insert(id, ViewDisplay::Plot);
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

    fn unsaved_popup(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let Some(action) = self.unsaved_prompt else {
            return;
        };
        let never_saved = self.saved_form.is_none();
        let response = egui::Modal::new(egui::Id::new("unsaved_changes")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Save changes?");
            ui.label(if never_saved {
                "The open dataset has not been saved to a file. Its sources, edits and \
                 saved views are lost unless you save it."
            } else {
                "The open dataset has changes since it was opened or saved, such as \
                 added sources, edits or saved views. They are lost unless you save it."
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save dataset…").clicked() {
                    Some(true)
                } else if ui.button("Don’t save").clicked() {
                    Some(false)
                } else {
                    None
                }
                .map(Some)
                .or_else(|| ui.button("Cancel").clicked().then_some(None))
            })
            .inner
        });
        let choice = if response.should_close() {
            Some(None)
        } else {
            response.inner
        };
        match choice {
            Some(Some(true)) => {
                self.unsaved_prompt = None;
                self.after_save = Some(action);
                self.save_dataset(ctx, parent);
                // No save was started, such as when the file dialog was
                // cancelled: nothing goes on.
                if self.job.is_none() {
                    self.after_save = None;
                }
            }
            Some(Some(false)) => {
                self.unsaved_prompt = None;
                self.proceed(ctx, action);
            }
            Some(None) => self.unsaved_prompt = None,
            None => {}
        }
    }

    fn close_dataset(&mut self) {
        sensor_workbench::query::forget_cached_aggregations();
        self.saved_form = None;
        // Figures and shared plots are of the closed data.
        self.figures = combined_view::Figures::default();
        self.coverage.clear();
        self.shared_plots.lock().clear();
        self.plot_section = None;
        self.discard_table_display();
        self.table_state = None;
        self.table_controls = table_controls::Controls::default();
        self.view_displays.clear();
        self.plot_controls.clear();
        self.plot_display = plot_display::PlotDisplay::default();
        self.hidden_views.clear();
        self.document = None;
        self.revision = None;
        self.repaired_revision = None;
        self.latest_scan = None;
        self.project_workspace = None;
        self.revision_cache.clear();
        self.project_path = "sensor-dataset.swb".into();
        self.document_path = "sensor-view.json".into();
        self.attention = None;
        self.scan_log = None;
        self.operation_log.clear();
        self.source_table = source_table::SourcesTable::default();
        self.sources_open = false;
        self.sources_sidebar = Some(SourcesSidebar::Summary);
        self.view_name.clear();
        self.tab = Tab::Empty;
        self.status = "Dataset closed.".into();
        self.error = false;
    }

    fn visible_views(&self) -> Vec<(u64, String, ViewPane)> {
        self.document.as_ref().map_or_else(Vec::new, |doc| {
            doc.views()
                .into_iter()
                .filter(|(id, _, _)| !self.hidden_views.contains(id))
                .collect()
        })
    }

    fn activate_view(&mut self) {
        let views = self.visible_views();
        let Some(doc) = &mut self.document else {
            return;
        };
        let current = views
            .iter()
            .find(|view| view.0 == doc.active_view())
            .or_else(|| views.first());
        self.tab = match current {
            Some((id, name, pane)) => {
                doc.select_view(*id);
                self.view_name.clone_from(name);
                match pane {
                    ViewPane::Table => Tab::Table,
                    ViewPane::Figure => Tab::Figure,
                    ViewPane::Coverage => Tab::Coverage,
                    ViewPane::Combined => Tab::Combined,
                }
            }
            None => {
                self.view_name.clear();
                if self.sources_open {
                    Tab::Sources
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
                let (scan, appended) = (*scan, appended.map(|revision| *revision));
                if matches!(self.dataset_dialog, Some(DatasetDialog::Import)) {
                    self.dataset_dialog = None;
                }
                self.attention = None;
                self.sources_open = true;
                if repaired && self.document.is_some() {
                    self.status = if scan.sources.is_empty() {
                        "Import settings updated. No files passed validation in the repaired scan."
                    } else {
                        "Import settings updated. The repaired scan is ready to open."
                    }
                    .into();
                    self.repaired_revision = Some((workspace, Arc::new(scan)));
                    self.tab = Tab::ScanReport;
                    return;
                }
                self.repaired_revision = None;
                if let Some(revision) = appended {
                    let mut doc = self
                        .document
                        .take()
                        .expect("append requires an open dataset");
                    doc.revision.clone_from(&revision.id);
                    let (before, earlier_issues) =
                        self.revision.as_ref().map_or((0, 0), |current| {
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
                    self.latest_scan = Some((workspace, Arc::new(scan)));
                    self.status = match skipped {
                        0 => format!("Added {added} sources. Save dataset to keep the changes."),
                        _ => format!(
                            "Added {added} sources; skipped {skipped} already in the dataset \
                             (see Needs attention). Save dataset to keep the changes."
                        ),
                    };
                } else if !scan.sources.is_empty() {
                    self.saved_form = None;
                    let doc = Document::new(workspace, scan.id.clone());
                    self.view_displays.clear();
                    self.plot_controls.clear();
                    self.plot_display = plot_display::PlotDisplay::default();
                    self.hidden_views.clear();
                    self.start_document(doc, scan);
                } else if self.document.is_some() {
                    self.latest_scan = Some((workspace, Arc::new(scan)));
                    self.status =
                        "No files passed schema validation. No sources were added.".into();
                    self.error = true;
                } else {
                    self.status = "No files passed schema validation.".into();
                    self.project_workspace = None;
                    self.revision_cache = workspace;
                    self.revision = Some(Arc::new(scan));
                    self.document = None;
                    self.table = None;
                    self.error = true;
                }
                self.tab = Tab::Sources;
            }
            Ok(Finished::Opened(doc, revision, workspace)) => {
                self.open_document(doc, *revision, workspace);
                // As opened, after the tabs it opens with.
                self.saved_form = self
                    .document
                    .as_ref()
                    .zip(self.revision.as_ref())
                    .and_then(|(doc, revision)| project::saved_form(doc, revision).ok());
                if self.demo_is_open() {
                    self.project_path = "demo-dataset.swb".into();
                    self.status =
                        "Opened the demo dataset. Load view lists its saved views.".into();
                    if let Some(view) = self.demo_view.take() {
                        self.show_demo_view(&view);
                    }
                }
            }
            Ok(Finished::Merged(dataset)) => {
                let (doc, revision, workspace) = dataset.into_parts();
                self.open_document(doc, revision, workspace);
                self.saved_form = None;
                self.project_path = "merged-dataset.swb".into();
                self.status = format!(
                    "Merged {} sources. Save dataset to keep the result.",
                    self.revision
                        .as_ref()
                        .map_or(0, |revision| revision.sources.len())
                );
            }
            Ok(Finished::Inspected(rows)) => {
                if let Some(attention) = &mut self.attention {
                    attention.preview = Some(rows);
                }
                self.status = "Source preview ready.".into();
            }
            Ok(Finished::ImportDraft(toml)) => {
                if let Some(attention) = &mut self.attention {
                    attention.draft_toml = Some(toml);
                }
                self.status = "Schema draft ready.".into();
            }
            Ok(Finished::SchemasChecked(checks)) => {
                if let Some(attention) = &mut self.attention {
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
                self.saved_form = self.saving_form.take();
                self.status = "Saved.".into();
            }
            Ok(Finished::Exported(path)) => {
                self.status = format!("Exported the table to {}.", path.display());
            }
            Ok(Finished::DatasetSaved(path)) => {
                self.saved_form = self.saving_form.take();
                self.resume = self.after_save.take();
                self.project_path = path.to_string_lossy().into_owned();
                self.status = format!("Dataset saved to {}.", path.display());
            }
            Ok(Finished::UpasLoaded(updates)) => {
                let count = updates.len();
                if let Some(doc) = &mut self.document {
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

    fn scan_options(&mut self, ui: &mut egui::Ui, parent: &eframe::Frame) {
        if self.document.is_some() {
            ui.label("This scan adds sources to the open dataset.");
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.include_bundled_schemas, "Bundled monitor schemas")
                .on_hover_text(format!(
                    "The schemas built into the app: {}",
                    bundled_schemas::summary()
                ));
            if ui
                .small_button("Bundled schemas…")
                .on_hover_text("List the built-in schemas and their columns, or save a copy")
                .clicked()
            {
                self.show_bundled_schemas = true;
            }
            ui.checkbox(&mut self.use_custom_schemas, "Custom schemas");
        });
        let source_width = (ui.available_width() - 220.0).clamp(100.0, 390.0);
        egui::Grid::new("project")
                .num_columns(2)
                .spacing([14.0, 7.0])
                .show(ui, |ui| {
                    browsable_path_input(parent, ui, "Source folder", &mut self.root, source_width, PathDialog::Folder);
                    if self.use_custom_schemas {
                        ui.label("Schema location");
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.schema_folder, true, "Folder");
                            ui.selectable_value(&mut self.schema_folder, false, "TOML file");
                        });
                        ui.end_row();
                        let (label, dialog) = if self.schema_folder {
                            ("Schema folder", PathDialog::Folder)
                        } else {
                            ("Schema TOML", PathDialog::Open(&["toml"]))
                        };
                        browsable_path_input(parent, ui, label, &mut self.schemas, source_width, dialog);
                    }
                    ui.label("Folder tag levels");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.folder_tag_levels)
                            .desired_width(source_width)
                            .hint_text("Use schema defaults"),
                    )
                    .on_hover_text("Enter comma-separated names from the scan root down, such as site, room. Applies on the next scan.");
                    ui.end_row();
                    ui.label("Sources time zone");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.source_time_zone)
                            .desired_width(source_width)
                            .hint_text("Use schema time zone"),
                    )
                    .on_hover_text("IANA time zone for tables and aggregation, such as Africa/Dar_es_Salaam or Europe/London.");
                    ui.end_row();
                    browsable_path_input(parent, ui, "Cache folder", &mut self.cache, source_width, PathDialog::Folder);
                });
        ui.checkbox(&mut self.all_variables, "All variables")
            .on_hover_text("Keep additional source columns as text");
        ui.checkbox(
            &mut self.median_gap_length,
            "Use median gap to calculate length",
        )
        .on_hover_text(
            "Length = distinct timestamps × median positive interval. \
                 Unchecked, Length sums the intervals that are not gaps.",
        );
        ui.checkbox(&mut self.verify_scan_contents, "Verify source contents")
            .on_hover_text("Hash every source file, including files whose size and timestamps match the scan cache.");
        if self.document.is_some() {
            ui.checkbox(
                &mut self.import_again,
                "Import files already in the dataset again",
            )
            .on_hover_text(
                "When adding to the open dataset, files whose contents (and worksheet or \
                 SUMs mission) are already in it are skipped and listed under Needs \
                 attention. Check this to import them again as new sources.",
            );
        }
        if ui.button("Add metadata tag").clicked() {
            self.scan_metadata.push((String::new(), String::new()));
        }
        if !self.scan_metadata.is_empty() {
            let mut remove = None;
            egui::ScrollArea::vertical()
                .id_salt("scan_metadata_tags")
                .max_height(140.0)
                .show(ui, |ui| {
                    for (index, (name, value)) in self.scan_metadata.iter_mut().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(name)
                                        .hint_text("Tag name")
                                        .desired_width(125.0),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(value)
                                        .hint_text("Tag value")
                                        .desired_width(200.0),
                                );
                                if ui.small_button("Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                        });
                    }
                });
            if let Some(index) = remove {
                self.scan_metadata.remove(index);
            }
        }
    }

    /// Point the default paths at the user's folders rather than the
    /// working folder, which an app started from Finder, Explorer or a
    /// desktop menu can't write to: the cache in the app's data folder,
    /// saved files in Documents, and the scan form at the unpacked demo.
    fn use_user_folders(&mut self) {
        if let Some(data) = app_settings::AppSettings::data_folder() {
            self.cache = data.join("cache").display().to_string();
        }
        if let Some(documents) = app_settings::AppSettings::documents_folder() {
            for path in [
                &mut self.project_path,
                &mut self.document_path,
                &mut self.table_path,
                &mut self.proposal_path,
            ] {
                *path = documents.join(path.as_str()).display().to_string();
            }
        }
        let demo = sensor_workbench::demo::folder();
        self.root = demo.join("logs").display().to_string();
        self.schemas = demo.join("schemas.toml").display().to_string();
        self.schema_folder = false;
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        let (root, schemas, cache) = (self.root.clone(), self.schemas.clone(), self.cache.clone());
        let metadata = self.scan_metadata.clone();
        let folder_tag_levels = self.folder_tag_levels.clone();
        let all_variables = self.all_variables;
        let source_time_zone = self.source_time_zone.trim().to_owned();
        let median_gap_length = self.median_gap_length;
        let include_bundled = self.include_bundled_schemas;
        let use_custom = self.use_custom_schemas;
        self.run_scan(ctx, PathBuf::from(cache), None, move || {
            // The scan form starts at the demo, unpacked when first scanned.
            let demo = sensor_workbench::demo::folder();
            if Path::new(&root).starts_with(&demo) || Path::new(&schemas).starts_with(&demo) {
                sensor_workbench::demo::unpack(&demo)?;
            }
            let source_time_zone = (!source_time_zone.is_empty())
                .then(|| {
                    source_time_zone
                        .parse::<chrono_tz::Tz>()
                        .with_context(|| format!("Unknown IANA time zone {source_time_zone:?}"))
                })
                .transpose()?;
            let config =
                Config::for_scan(use_custom.then(|| Path::new(&schemas)), include_bundled)?
                    .with_folder_tag_levels(&folder_tag_levels)?;
            Ok(ScanSettings {
                root: PathBuf::from(root),
                config,
                metadata,
                all_variables,
                source_time_zone,
                median_gap_length,
            })
        });
    }

    fn run_scan(
        &mut self,
        ctx: &egui::Context,
        cache: PathBuf,
        repair: Option<ImportRepair>,
        settings: impl FnOnce() -> Result<ScanSettings> + Send + 'static,
    ) {
        let verify_contents = self.verify_scan_contents;
        // Missions already in the dataset are skipped when appending.
        let known_missions: BTreeSet<String> = self
            .revision
            .as_ref()
            .filter(|_| repair.is_none() && self.document.is_some() && !self.import_again)
            .map(|revision| {
                revision
                    .sources
                    .iter()
                    .filter(|source| source.schema.sums_export.is_some())
                    .filter_map(|source| source.tags.get("mission_id"))
                    .map(|id| id.to_uppercase())
                    .collect()
            })
            .unwrap_or_default();
        let pending = Arc::clone(&self.processor_choice);
        let ask_repaint = ctx.clone();
        let repaired = repair.is_some();
        let scan_cache = cache.clone();
        self.run_scan_job(
            ctx,
            cache,
            repaired,
            "Scanning source logs…",
            move |cancellation, progress| {
                let asking = Arc::clone(cancellation);
                // Runs on the scan thread: show the question and wait for the answer.
                let choose_processors =
                    move |question: &ingest::ProcessorQuestion| -> Result<Vec<String>> {
                        let (reply, answer) = mpsc::channel();
                        *pending.lock().expect("processor choice") = Some(ProcessorChoice {
                            selected: vec![true; question.processors.len()],
                            question: question.clone(),
                            reply,
                        });
                        ask_repaint.request_repaint();
                        loop {
                            match answer.recv_timeout(std::time::Duration::from_millis(200)) {
                                Ok(Some(chosen)) => return Ok(chosen),
                                Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                                    asking.cancel()
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) if !asking.requested() => {
                                    continue
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => {}
                            }
                            pending.lock().expect("processor choice").take();
                            ask_repaint.request_repaint();
                            anyhow::bail!(ingest::ScanCancelled);
                        }
                    };
                let settings = settings()?;
                ingest::scan_with_options(
                    &settings.root,
                    &scan_cache,
                    &settings.config,
                    ingest::ScanOptions {
                        metadata: &settings.metadata,
                        all_variables: settings.all_variables,
                        source_time_zone: settings.source_time_zone,
                        median_gap_length: settings.median_gap_length,
                        repair: repair.as_ref(),
                        verify_contents,
                        choose_processors: Some(&choose_processors),
                        known_missions: Some(&known_missions),
                        mission_progress: Some(progress),
                    },
                    cancellation,
                    progress,
                )
            },
        );
    }

    /// Run a scan, or an import (`produce`) into the scan cache `cache`,
    /// with its progress and cancellation; then add the sources to the open
    /// dataset, unless `repaired`.
    fn run_scan_job(
        &mut self,
        ctx: &egui::Context,
        cache: PathBuf,
        repaired: bool,
        status: &str,
        produce: impl FnOnce(
                &Arc<ingest::ScanCancellation>,
                &(dyn Fn(ingest::ScanProgress) + Sync),
            ) -> Result<Revision>
            + Send
            + 'static,
    ) {
        let import_again = self.import_again;
        let active = if !repaired && self.document.is_some() {
            self.revision.clone().map(|revision| {
                (
                    self.revision_cache.clone(),
                    revision,
                    self.project_workspace.clone(),
                )
            })
        } else {
            None
        };
        let (send, recv) = mpsc::channel();
        self.scan_progress = Some(recv);
        self.scan_log = Some(ScanLog::default());
        let cancellation = Arc::new(ingest::ScanCancellation::default());
        self.scan_cancellation = Some(Arc::clone(&cancellation));
        let repaint = ctx.clone();
        let send = std::sync::Mutex::new(send);
        let progress = move |event: ingest::ScanProgress| {
            let _ = send.lock().expect("scan progress").send(event);
            repaint.request_repaint();
        };
        self.run(ctx, status, move || {
            let scan = produce(&cancellation, &progress)?;
            let workspace = cache.canonicalize()?;
            let appended = match active {
                Some((target, current, _keep_alive)) if !scan.sources.is_empty() => {
                    Some(sensor_workbench::dataset::append_scan(
                        &target,
                        &current,
                        &workspace,
                        &scan,
                        import_again,
                        &cancellation,
                    )?)
                }
                _ => None,
            };
            Ok(Finished::Scanned {
                workspace,
                scan: Box::new(scan),
                repaired,
                appended: appended.map(Box::new),
            })
        });
    }

    fn open_document(
        &mut self,
        doc: Document,
        revision: Revision,
        workspace: Option<project::ProjectWorkspace>,
    ) {
        self.attention = None;
        self.repaired_revision = None;
        self.view_displays.clear();
        self.plot_controls.clear();
        self.plot_display = plot_display::PlotDisplay::default();
        self.hidden_views.clear();
        if workspace.is_some() {
            // Keep the document's view history intact. Only Sources opens
            // initially, and explicitly loaded views get fresh tab IDs.
            self.hidden_views
                .extend(doc.views().into_iter().map(|(id, _, _)| id));
        }
        self.start_document(doc, revision);
        self.project_workspace = workspace.map(Arc::new);
    }

    fn merge_inputs(&mut self, ui: &mut egui::Ui, parent: &eframe::Frame) {
        ui.label("Select at least two .swb files. Records are appended in the order shown.");
        if ui.button("Add datasets…").clicked() {
            let mut picker = rfd::FileDialog::new()
                .set_parent(parent)
                .set_title("Select datasets to merge")
                .add_filter("Sensor Workbench datasets", &[project::EXTENSION]);
            if let Some(folder) = self.merge_paths.last().and_then(|path| path.parent()) {
                picker = picker.set_directory(folder);
            }
            if let Some(paths) = picker.pick_files() {
                for path in paths {
                    if project::is_project_path(&path) && !self.merge_paths.contains(&path) {
                        self.merge_paths.push(path);
                    }
                }
            }
        }
        let mut action = None;
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                for (index, path) in self.merge_paths.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .small_button("×")
                                .on_hover_text("Remove dataset")
                                .clicked()
                            {
                                action = Some((index, None));
                            }
                            if ui
                                .add_enabled(index > 0, egui::Button::new("Up").small())
                                .clicked()
                            {
                                action = Some((index, index.checked_sub(1)));
                            }
                            if ui
                                .add_enabled(
                                    index + 1 < self.merge_paths.len(),
                                    egui::Button::new("Down").small(),
                                )
                                .clicked()
                            {
                                action = Some((index, Some(index + 1)));
                            }
                            let name = path
                                .file_name()
                                .unwrap_or(path.as_os_str())
                                .to_string_lossy();
                            ui.add(egui::Label::new(name).truncate())
                                .on_hover_text(path.display().to_string());
                        });
                    });
                }
            });
        match action {
            Some((index, Some(next))) => self.merge_paths.swap(index, next),
            Some((index, None)) => {
                self.merge_paths.remove(index);
            }
            None => {}
        }
    }

    fn dataset_popup(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let Some(dialog) = self.dataset_dialog else {
            return;
        };
        if matches!(dialog, DatasetDialog::SaveDataset) {
            self.dataset_dialog = None;
            self.save_dataset(ctx, parent);
            return;
        }
        if matches!(dialog, DatasetDialog::Import) {
            self.import_dialog(ctx, parent);
            return;
        }
        let response = egui::Modal::new(egui::Id::new("dataset_dialog")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 40.0).clamp(280.0, 620.0));
            ui.heading(dialog.label());
            ui.scope(|ui| {
                match dialog {
                    DatasetDialog::Scan => {
                        egui::ScrollArea::vertical()
                            .max_height((ctx.screen_rect().height() - 155.0).max(120.0))
                            .show(ui, |ui| self.scan_options(ui, parent));
                    }
                    DatasetDialog::Merge => self.merge_inputs(ui, parent),
                    _ => {
                        let (label, input, picker) = match dialog {
                            DatasetDialog::OpenDataset => (
                                "Dataset file (.swb)",
                                &mut self.project_path,
                                PathDialog::Open(&[project::EXTENSION]),
                            ),
                            DatasetDialog::Open => (
                                "View JSON",
                                &mut self.document_path,
                                PathDialog::Open(&["json"]),
                            ),
                            DatasetDialog::Save => (
                                "View JSON",
                                &mut self.document_path,
                                PathDialog::Save("json"),
                            ),
                            DatasetDialog::Scan
                            | DatasetDialog::Import
                            | DatasetDialog::Merge
                            | DatasetDialog::SaveDataset => unreachable!(),
                        };
                        ui.label(label);
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 90.0).max(80.0);
                            ui.add(egui::TextEdit::singleline(input).desired_width(width));
                            if ui.button("Browse…").clicked() {
                                browse_path(parent, input, dialog.label(), picker);
                            }
                        });
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let enabled = match dialog {
                        DatasetDialog::Scan => {
                            self.include_bundled_schemas || self.use_custom_schemas
                        }
                        DatasetDialog::Merge => self.merge_paths.len() >= 2,
                        DatasetDialog::Open => !self.document_path.trim().is_empty(),
                        DatasetDialog::OpenDataset => {
                            project::is_project_path(Path::new(self.project_path.trim()))
                        }
                        DatasetDialog::SaveDataset | DatasetDialog::Import => unreachable!(),
                        DatasetDialog::Save => {
                            self.document.is_some()
                                && !self.document_path.trim().is_empty()
                                && !project::is_project_path(Path::new(self.document_path.trim()))
                        }
                    };
                    (
                        ui.add_enabled(
                            enabled,
                            egui::Button::new(if matches!(dialog, DatasetDialog::Merge) {
                                "Merge datasets"
                            } else {
                                dialog.label()
                            }),
                        )
                        .clicked(),
                        ui.button("Cancel").clicked(),
                    )
                })
                .inner
            })
            .inner
        });
        let (confirm, cancel) = response.inner;
        if confirm {
            self.dataset_dialog = None;
            match dialog {
                // These replace the open dataset.
                DatasetDialog::Merge | DatasetDialog::Open | DatasetDialog::OpenDataset => {
                    self.unless_unsaved(ctx, Unsaved::Dialog(dialog));
                }
                _ => self.confirm_dataset_dialog(ctx, dialog),
            }
        } else if cancel || response.should_close() {
            self.dataset_dialog = None;
        }
    }

    fn confirm_dataset_dialog(&mut self, ctx: &egui::Context, dialog: DatasetDialog) {
        {
            match dialog {
                DatasetDialog::Scan => self.start_scan(ctx),
                DatasetDialog::Merge => {
                    let paths = self.merge_paths.clone();
                    self.run(ctx, "Merging datasets…", move || {
                        Ok(Finished::Merged(Dataset::append_files(&paths)?))
                    });
                }
                DatasetDialog::Open => {
                    let path = PathBuf::from(self.document_path.trim());
                    self.run(ctx, "Opening view…", move || {
                        let (doc, revision, workspace) = project::open_document(&path)?;
                        Ok(Finished::Opened(doc, Box::new(revision), workspace))
                    });
                }
                DatasetDialog::OpenDataset => {
                    let path = PathBuf::from(self.project_path.trim());
                    self.run(ctx, "Opening dataset…", move || {
                        let (doc, revision, workspace) = project::open(&path)?;
                        Ok(Finished::Opened(doc, Box::new(revision), Some(workspace)))
                    });
                }
                DatasetDialog::SaveDataset | DatasetDialog::Import => unreachable!(),
                DatasetDialog::Save => {
                    if let Some(doc) = self.document.clone() {
                        self.saving_form = self
                            .revision
                            .as_ref()
                            .and_then(|revision| project::saved_form(&doc, revision).ok());
                        let path = PathBuf::from(self.document_path.trim());
                        self.run(ctx, "Saving view…", move || {
                            doc.save(&path)?;
                            Ok(Finished::Saved)
                        });
                    }
                }
            }
        }
    }

    fn save_dataset(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let (Some(doc), Some(revision)) = (self.document.as_ref(), self.revision.as_ref()) else {
            return;
        };
        let Some(mut path) = choose_path(
            parent,
            &self.project_path,
            "Save dataset",
            PathDialog::Save(project::EXTENSION),
        ) else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(project::EXTENSION);
            if path.exists() {
                self.show_error(anyhow::anyhow!(
                    "{} already exists. Select the .swb file explicitly to replace it.",
                    path.display()
                ));
                return;
            }
        }
        if !project::is_project_path(&path) {
            self.show_error(anyhow::anyhow!("Use a .swb filename to save a dataset"));
            return;
        }
        let doc = doc.clone();
        let revision = Arc::clone(revision);
        self.saving_form = project::saved_form(&doc, &revision).ok();
        self.run(ctx, "Saving dataset…", move || {
            project::save(&path, &doc, &revision)?;
            Ok(Finished::DatasetSaved(path))
        });
    }

    fn export_metadata(&mut self, parent: &eframe::Frame) {
        let Some(revision) = self.revision.clone() else {
            return;
        };
        let Some(mut path) = choose_path(
            parent,
            &self.metadata_path,
            "Export metadata columns",
            PathDialog::Save("csv"),
        ) else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("csv");
            if path.exists() {
                self.show_error(anyhow::anyhow!(
                    "{} already exists. Select the .csv file explicitly to replace it.",
                    path.display()
                ));
                return;
            }
        }
        self.metadata_path = path.to_string_lossy().into_owned();
        match metadata::export(&revision, &path) {
            Ok(count) => {
                self.status = format!(
                    "Exported metadata for {count} sources to {}.",
                    path.display()
                );
                self.error = false;
            }
            Err(error) => self.show_error(error),
        }
    }

    /// What evaluating calculated columns reads: the dataset, and the scan
    /// dialog's schemas if they can be read (or why not).
    #[allow(clippy::type_complexity)]
    fn evaluation_inputs(
        &self,
    ) -> Option<(PathBuf, Arc<Revision>, Option<Config>, Option<String>)> {
        let revision = self.revision.clone()?;
        let workspace = self.document.as_ref()?.workspace.clone();
        let custom = self.use_custom_schemas && !self.schemas.trim().is_empty();
        let schemas = (custom || self.include_bundled_schemas)
            .then(|| {
                let path = Path::new(self.schemas.trim());
                if custom && !path.exists() && !self.include_bundled_schemas {
                    return None;
                }
                Some(Config::for_scan(
                    (custom && path.exists()).then_some(path),
                    self.include_bundled_schemas,
                ))
            })
            .flatten();
        let (schemas, unread) = match schemas {
            Some(Ok(config)) => (Some(config), None),
            Some(Err(error)) => (None, Some(format!("{error:#}"))),
            None => (None, None),
        };
        Some((workspace, revision, schemas, unread))
    }

    /// Recompute per-source calculated columns from each source's current
    /// metadata and, for statistics such as mean(), its readings. This reads
    /// data, so it runs in the background. Calculations in the scan dialog's
    /// schemas are used too, so one added or changed after scanning applies
    /// without a rescan.
    fn evaluate_columns(&mut self, ctx: &egui::Context) {
        let Some((workspace, revision, schemas, unread)) = self.evaluation_inputs() else {
            return;
        };
        self.run_query(ctx, "Evaluating calculated columns…", move || {
            let evaluation =
                sensor_workbench::calculated::plan(&workspace, &revision, schemas.as_ref())?;
            Ok(Finished::ColumnsEvaluated {
                revision: revision.id.clone(),
                evaluation,
                unread,
            })
        });
    }

    #[cfg(test)]
    fn evaluate_columns_now(&mut self) {
        let Some((workspace, revision, schemas, unread)) = self.evaluation_inputs() else {
            return;
        };
        match sensor_workbench::calculated::plan(&workspace, &revision, schemas.as_ref()) {
            Ok(evaluation) => self.finish_evaluation(&revision.id, evaluation, unread),
            Err(error) => self.show_error(error),
        }
    }

    /// Store an evaluation's calculations and values, unless the dataset
    /// changed while it ran.
    fn finish_evaluation(
        &mut self,
        revision_id: &str,
        evaluation: sensor_workbench::calculated::Evaluation,
        unread: Option<String>,
    ) {
        let Some(revision) = self.revision.clone() else {
            return;
        };
        if revision.id != revision_id {
            self.show_error(anyhow::anyhow!(
                "The dataset changed while columns were evaluated. Evaluate columns again."
            ));
            return;
        }
        let stored = revision.sources.iter().all(|source| {
            evaluation.definitions.iter().all(|definition| {
                definition.schema != source.schema.id
                    || definition.version != source.schema.version
                    || definition.columns == source.schema.calculated_columns
            })
        });
        if evaluation.changes() || !stored {
            let assignments: Vec<_> = evaluation
                .assignments
                .iter()
                .map(|(key, name, value)| (key.as_str(), name.as_str(), value.as_str()))
                .collect();
            if let Err(error) = self.apply_source_edit(SourceEdit::Calculate {
                definitions: &evaluation.definitions,
                assignments: &assignments,
            }) {
                self.show_error(error);
                return;
            }
        }
        let mut status = evaluation.summary();
        if !stored && !evaluation.changes() {
            status += " The schema files' calculations are now saved with the sources; \
                       save dataset to keep them.";
        }
        if let Some(error) = unread {
            status += &format!(
                " The scan dialog's schemas could not be read, so the calculations saved \
                 with the dataset were used: {error}"
            );
        }
        self.error = evaluation.columns.is_empty() && evaluation.reading_columns.is_empty();
        self.status = status;
    }

    fn import_metadata(&mut self, parent: &eframe::Frame) {
        let Some(revision) = self.revision.clone() else {
            return;
        };
        let Some(path) = choose_path(
            parent,
            &self.metadata_path,
            "Import metadata columns",
            PathDialog::Open(&["csv"]),
        ) else {
            return;
        };
        self.metadata_path = path.to_string_lossy().into_owned();
        let result = (|| {
            let plan = metadata::plan_import(&revision, &path)?;
            if !plan.assignments.is_empty() || !plan.new_columns.is_empty() {
                let new_columns: Vec<_> = plan.new_columns.iter().map(String::as_str).collect();
                let assignments: Vec<_> = plan
                    .assignments
                    .iter()
                    .map(|(key, name, value)| (key.as_str(), name.as_str(), value.as_str()))
                    .collect();
                self.apply_source_edit(SourceEdit::SetMetadata {
                    new_columns: &new_columns,
                    assignments: &assignments,
                })?;
            }
            Ok::<_, anyhow::Error>(plan)
        })();
        match result {
            Ok(plan) => {
                let mut status = if plan.assignments.is_empty() && plan.new_columns.is_empty() {
                    "No metadata values changed.".to_owned()
                } else {
                    format!(
                        "Updated {} values in {} sources. Save dataset to keep the changes.",
                        plan.assignments.len(),
                        plan.sources
                    )
                };
                if !plan.new_columns.is_empty() {
                    status += &format!(" Added columns: {}.", plan.new_columns.join(", "));
                }
                if plan.unmatched_rows > 0 {
                    status += &format!(" {} CSV rows matched no source.", plan.unmatched_rows);
                }
                if !plan.ignored_columns.is_empty() {
                    status += &format!(
                        " Ignored columns with reserved or blank names: {}.",
                        plan.ignored_columns.join(", ")
                    );
                }
                self.status = status;
                self.error = false;
            }
            Err(error) => self.show_error(error),
        }
    }

    fn project_tools(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, parent: &eframe::Frame) {
        if let (Some(doc), Some(revision)) = (&self.document, &self.revision) {
            if upas::available(revision) {
                let mut action = None;
                ui.collapsing("UPAS filter summary", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("CSV path");
                        ui.text_edit_singleline(&mut self.upas_path);
                        if ui.button("Browse input…").clicked() {
                            browse_path(
                                parent,
                                &mut self.upas_path,
                                "Open UPAS filter summary",
                                PathDialog::Open(&["csv"]),
                            );
                        }
                        if ui.button("Browse output…").clicked() {
                            browse_path(
                                parent,
                                &mut self.upas_path,
                                "Save UPAS filter summary",
                                PathDialog::Save("csv"),
                            );
                        }
                        if ui.button("Save UPAS filter summary").clicked() {
                            action = Some("save");
                        }
                        if ui.button("Load UPAS filter summary").clicked() {
                            action = Some("load");
                        }
                    });
                });
                let path = PathBuf::from(self.upas_path.trim());
                match action {
                    Some(action)
                        if !path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("csv")) =>
                    {
                        self.show_error(anyhow::anyhow!(
                            "Choose a .csv path to {action} the UPAS filter summary"
                        ));
                    }
                    Some("save") => {
                        let revision = Arc::clone(revision);
                        let doc = doc.clone();
                        self.run_query(ctx, "Saving UPAS filter summary…", move || {
                            Ok(Finished::UpasSaved(upas::export(&doc, &revision, &path)?))
                        });
                    }
                    Some("load") => {
                        let revision = Arc::clone(revision);
                        self.run_query(ctx, "Loading UPAS filter summary…", move || {
                            Ok(Finished::UpasLoaded(upas::load(&revision, &path)?))
                        });
                    }
                    _ => {}
                }
            }
        }
        ui.collapsing("Propose a schema from a sample", |ui| {
            egui::Grid::new("proposal")
                .num_columns(1)
                .spacing([14.0, 7.0])
                .show(ui, |ui| {
                    ui.label("Sample CSV / XLSX");
                    ui.end_row();
                    path_field(
                        parent,
                        ui,
                        &mut self.sample,
                        "Choose sample log",
                        PathDialog::Open(&["csv", "xlsx"]),
                    );
                    ui.end_row();
                    for (label, field) in [
                        ("Timestamp header", &mut self.timestamp),
                        ("Folder tag names", &mut self.tags),
                        ("CSV delimiter", &mut self.sample_delimiter),
                        ("XLSX sheet (optional)", &mut self.sample_sheet),
                    ] {
                        ui.label(label);
                        ui.end_row();
                        ui.add(egui::TextEdit::singleline(field).desired_width(180.0));
                        ui.end_row();
                    }
                });
            if ui.button("Generate TOML").clicked() {
                let sample = self.sample.clone();
                let timestamp = self.timestamp.trim().to_owned();
                let tags = self
                    .tags
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                let sheet = self.sample_sheet.trim().to_owned();
                let delimiter = self.sample_delimiter.clone();
                self.run(ctx, "Inspecting sample…", move || {
                    let mut chars = delimiter.chars();
                    let delimiter = chars
                        .next()
                        .filter(|_| chars.next().is_none())
                        .context("Enter one CSV delimiter character")?;
                    let sheet = (!sheet.is_empty()).then_some(sheet.as_str());
                    Ok(Finished::Proposed(ingest::propose(
                        Path::new(&sample),
                        &timestamp,
                        tags,
                        sheet,
                        delimiter,
                    )?))
                });
            }
            if !self.proposal.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt("toml")
                    .max_height(190.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.proposal)
                                .code_editor()
                                .desired_width(f32::INFINITY),
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Output TOML");
                    path_field(
                        parent,
                        ui,
                        &mut self.proposal_path,
                        "Save schema",
                        PathDialog::Save("toml"),
                    );
                    if ui.button("Save TOML").clicked() {
                        let path = self.proposal_path.clone();
                        let bytes = self.proposal.clone();
                        self.run(ctx, "Saving schema…", move || {
                            atomic_write(Path::new(&path), bytes.as_bytes())?;
                            Ok(Finished::Saved)
                        });
                    }
                });
            }
        });
    }

    /// Ask which processors' events to mark in a SUMs export with several.
    fn processor_dialog(&mut self, ctx: &egui::Context) {
        let mut slot = self.processor_choice.lock().expect("processor choice");
        let Some(choice) = slot.as_mut() else {
            return;
        };
        let mut answer = None;
        egui::Modal::new(egui::Id::new("event_processors")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 48.0).clamp(300.0, 520.0));
            ui.heading("Choose event processors");
            ui.label(&choice.question.path);
            ui.label(
                "This export has events from several processors. Readings inside the events \
                 of the processors you choose are marked in the events column.",
            );
            ui.add_space(4.0);
            for (processor, selected) in choice.question.processors.iter().zip(&mut choice.selected)
            {
                ui.checkbox(
                    selected,
                    format!(
                        "{} — {} event{} in {} mission{}",
                        processor.name,
                        processor.events,
                        if processor.events == 1 { "" } else { "s" },
                        processor.missions,
                        if processor.missions == 1 { "" } else { "s" },
                    ),
                );
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let any = choice.selected.iter().any(|selected| *selected);
                if ui
                    .add_enabled(any, egui::Button::new("Use selected"))
                    .on_disabled_hover_text("Choose at least one processor")
                    .clicked()
                {
                    answer = Some(Some(
                        choice
                            .question
                            .processors
                            .iter()
                            .zip(&choice.selected)
                            .filter(|(_, selected)| **selected)
                            .map(|(processor, _)| processor.name.clone())
                            .collect(),
                    ));
                }
                if ui.button("Cancel scan").clicked() {
                    answer = Some(None);
                }
            });
        });
        if let Some(answer) = answer {
            if let Some(choice) = slot.take() {
                let _ = choice.reply.send(answer);
            }
        }
    }

    fn poll_scan_progress(&mut self) {
        if let (Some(progress), Some(log)) = (&self.scan_progress, &mut self.scan_log) {
            for event in progress.try_iter() {
                log.record(event);
            }
        }
    }

    fn scan_activity(&self, ui: &mut egui::Ui) {
        let Some(log) = &self.scan_log else { return };
        if self.scan_progress.is_some() {
            if let Some(cancellation) = &self.scan_cancellation {
                if ui
                    .add_enabled(!cancellation.requested(), egui::Button::new("Cancel scan"))
                    .clicked()
                {
                    cancellation.cancel();
                }
                if cancellation.requested() {
                    ui.weak("Cancelling scan…");
                }
            }
            match log.total {
                Some(total) => {
                    // A zip being imported counts by the share of its missions done.
                    let partial: f32 = log
                        .missions
                        .values()
                        .map(|&(done, all)| done as f32 / all.max(1) as f32)
                        .sum();
                    let fraction = (log.completed as f32 + partial) / total.max(1) as f32;
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .text(format!("{} / {total} files processed", log.completed)),
                    );
                    match log.active_files.as_slice() {
                        [] => {}
                        [path] => {
                            let label = match log.missions.get(path) {
                                Some((done, all)) => format!("{path} · {done} / {all} missions"),
                                None => path.clone(),
                            };
                            ui.add(egui::Label::new(&label).truncate())
                                .on_hover_text(label);
                        }
                        paths => {
                            ui.label(format!("Processing {} files…", paths.len()))
                                .on_hover_text(paths.join("\n"));
                        }
                    }
                }
                None => {
                    ui.weak("Discovering supported files…");
                }
            }
        }
        ui.collapsing("Scan log", |ui| {
            if log.omitted > 0 {
                ui.weak(format!("{} earlier entries omitted", log.omitted));
            }
            egui::ScrollArea::vertical()
                .max_height(150.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &log.lines {
                        ui.label(line);
                    }
                });
        });
    }

    fn view_tabs(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut tab_action = None;
        ui.horizontal(|ui| {
            if self.sources_open {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::Sources, "Sources");
                    if ui
                        .small_button("×")
                        .on_hover_text("Close Sources")
                        .clicked()
                    {
                        self.sources_open = false;
                        if self.tab == Tab::Sources {
                            if self.document.is_some() {
                                changed = true;
                            } else {
                                self.tab = Tab::ScanReport;
                            }
                        }
                    }
                });
            }
            if self.help_open {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.tab, Tab::Help, "Help");
                    if ui.small_button("×").on_hover_text("Close Help").clicked() {
                        changed |= self.close_help();
                    }
                });
            }

            egui::ScrollArea::horizontal()
                .id_salt("view_tabs")
                .auto_shrink([false, true])
                .max_width((ui.available_width() - 260.0).max(80.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let views = self.visible_views();
                        if let Some(doc) = &mut self.document {
                            let mut close_error = None;
                            for (id, name, pane) in views {
                                ui.push_id(id, |ui| {
                                    ui.horizontal(|ui| {
                                        let selected = matches!(
                                            self.tab,
                                            Tab::Table
                                                | Tab::Figure
                                                | Tab::Coverage
                                                | Tab::Combined
                                        ) && doc.active_view() == id;
                                        // A tab being renamed is a text field:
                                        // Enter or clicking away keeps the name,
                                        // Escape keeps the old one.
                                        if let Some((_, text, focus)) = self
                                            .renaming
                                            .as_mut()
                                            .filter(|(renaming, _, _)| *renaming == id)
                                        {
                                            let response = ui.add(
                                                egui::TextEdit::singleline(text)
                                                    .desired_width(160.0),
                                            );
                                            if std::mem::take(focus) {
                                                response.request_focus();
                                            }
                                            if ui
                                                .input(|input| input.key_pressed(egui::Key::Escape))
                                            {
                                                tab_action = Some(TabAction::CancelRename);
                                            } else if response.lost_focus() {
                                                tab_action =
                                                    Some(TabAction::Rename(id, text.clone()));
                                            }
                                            return;
                                        }
                                        let tab = ui.selectable_label(selected, &name);
                                        let tab = if id == 0 {
                                            tab
                                        } else {
                                            tab.on_hover_text(
                                                "Double-click to rename; right-click to \
                                                 duplicate or save",
                                            )
                                        };
                                        if tab.double_clicked() && id != 0 {
                                            tab_action =
                                                Some(TabAction::StartRename(id, name.clone()));
                                        } else if tab.clicked() {
                                            doc.select_view(id);
                                            changed = true;
                                        }
                                        tab.context_menu(|ui| {
                                            if ui.button("Duplicate tab").clicked() {
                                                tab_action = Some(TabAction::Duplicate(id));
                                                ui.close_menu();
                                            }
                                            if ui
                                                .button("Save tab")
                                                .on_hover_text(format!(
                                                    "Save this view in the dataset as “{name}”"
                                                ))
                                                .clicked()
                                            {
                                                tab_action = Some(TabAction::Save(id));
                                                ui.close_menu();
                                            }
                                            if pane == ViewPane::Table
                                                && id != 0
                                                && ui
                                                    .button("Combine with…")
                                                    .on_hover_text(
                                                        "Combine this view's plot with others \
                                                         into one figure",
                                                    )
                                                    .clicked()
                                            {
                                                tab_action = Some(TabAction::Combine(id));
                                                ui.close_menu();
                                            }
                                        });
                                        if ui
                                            .small_button("×")
                                            .on_hover_text(format!("Close {name}"))
                                            .clicked()
                                        {
                                            let active = selected;
                                            match doc.close_view(id) {
                                                Ok(()) => {
                                                    self.view_displays.remove(&id);
                                                    self.figures.remove_view(id);
                                                    self.plot_controls.remove(&id);
                                                    self.plot_display.remove_view(id);
                                                    self.background.forget_view(id);
                                                    changed |= active;
                                                }
                                                Err(error) => close_error = Some(error),
                                            }
                                        }
                                    });
                                });
                            }
                            if let Some(error) = close_error {
                                self.show_error(error);
                            }
                        }
                    });
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.revision.is_some() || self.repaired_revision.is_some() {
                    let issues = self
                        .repaired_revision
                        .as_ref()
                        .or(self.latest_scan.as_ref())
                        .map(|(_, revision)| revision)
                        .or(self.revision.as_ref())
                        .map_or(0, |revision| revision.issues.len());
                    let label = if issues == 0 {
                        "Scan report".into()
                    } else {
                        format!("Needs attention ({issues})")
                    };
                    if ui
                        .selectable_label(self.tab == Tab::ScanReport, label)
                        .clicked()
                    {
                        self.tab = Tab::ScanReport;
                    }
                }
            });
        });
        if let Some(action) = tab_action {
            changed |= self.apply_tab_action(action);
        }
        if changed {
            self.activate_view();
        }
    }

    /// Rename, duplicate or save a view tab; returns whether another view
    /// was selected.
    fn apply_tab_action(&mut self, action: TabAction) -> bool {
        let Some(doc) = self.document.as_mut() else {
            return false;
        };
        let name_of = |doc: &sensor_workbench::model::Document, id: u64| {
            doc.views()
                .into_iter()
                .find(|(view, _, _)| *view == id)
                .map(|(_, name, _)| name)
                .unwrap_or_default()
        };
        let result = match action {
            TabAction::StartRename(id, name) => {
                self.renaming = Some((id, name, true));
                return false;
            }
            TabAction::CancelRename => {
                self.renaming = None;
                return false;
            }
            TabAction::Rename(id, name) => {
                self.renaming = None;
                doc.rename_view(id, &name).map(|()| {
                    let name = name_of(doc, id);
                    if doc.active_view() == id {
                        self.view_name.clone_from(&name);
                    }
                    (format!("Renamed the view “{name}”."), false)
                })
            }
            TabAction::Duplicate(id) => {
                let original = name_of(doc, id);
                doc.duplicate_view(id).map(|copy| {
                    if let Some(display) = self.view_displays.get(&id).copied() {
                        self.view_displays.insert(copy, display);
                    }
                    let name = name_of(doc, copy);
                    (format!("Opened a copy of “{original}” as “{name}”."), true)
                })
            }
            TabAction::Combine(id) => {
                self.open_combine_dialog(Some(id));
                return false;
            }
            TabAction::Save(id) => {
                let name = name_of(doc, id);
                let exists = doc.saved_view_names().any(|saved| saved == name);
                doc.save_view(id, &name, exists).map(|()| {
                    let saved = if exists {
                        format!("Replaced the saved view “{name}” in this dataset.")
                    } else {
                        format!("Saved the view “{name}” in this dataset.")
                    };
                    (saved, false)
                })
            }
        };
        match result {
            Ok((status, selected)) => {
                self.status = status;
                self.error = false;
                selected
            }
            Err(error) => {
                self.show_error(error);
                false
            }
        }
    }

    fn table_export(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, parent: &eframe::Frame) {
        let local_time = self
            .revision
            .as_ref()
            .is_some_and(|revision| revision.has_local_time());
        let configured = self
            .active_table_state()
            .filter(|state| local_time || state.settings != Default::default());
        if self.document.is_none() || self.revision.is_none() {
            return;
        }
        let label = if configured.is_some() {
            "Export table view"
        } else {
            "Export imported records"
        };
        ui.label("CSV path");
        path_field(
            parent,
            ui,
            &mut self.table_path,
            label,
            PathDialog::Save("csv"),
        );
        if ui.button(label).clicked() {
            let path = PathBuf::from(self.table_path.trim());
            self.export_table(ctx, path);
        }
    }

    /// The current table view as a CSV file: its rows and columns as set
    /// up, or the imported records when the table is as imported.
    fn export_table(&mut self, ctx: &egui::Context, path: PathBuf) {
        let local_time = self
            .revision
            .as_ref()
            .is_some_and(|revision| revision.has_local_time());
        let configured = self
            .active_table_state()
            .filter(|state| local_time || state.settings != Default::default());
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return;
        };
        let doc = doc.clone();
        let revision = Arc::clone(revision);
        let prepared = self
            .prepared_for_current_view()
            .and_then(|prepared| prepared.result.as_ref().ok())
            .map(|table| Arc::clone(&table.index));
        let workspace = self.project_workspace.clone();
        self.run_query(ctx, "Exporting table…", move || {
            let _workspace = workspace;
            if let Some(state) = configured {
                if let Some(TableRows::View(index)) = prepared.as_deref() {
                    index.export_csv(&doc.workspace, &revision, &path)?;
                } else {
                    sensor_workbench::query::ViewIndex::new(
                        &doc.workspace,
                        &revision,
                        &state.settings,
                    )?
                    .export_csv(&doc.workspace, &revision, &path)?;
                }
            } else {
                records::export_csv(&doc, &revision, &path)?;
            }
            Ok(Finished::Exported(path))
        });
    }

    /// The toolbar's export button: ask for the file's name and folder,
    /// suggesting the view's name in the folder last exported to, then
    /// export the table there.
    fn export_table_with_dialog(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let name: String = self
            .view_name
            .chars()
            .map(|c| {
                if r#"\/:*?"<>|"#.contains(c) || c.is_control() {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let name = if name.trim().is_empty() {
            "table".to_owned()
        } else {
            name.trim().to_owned()
        };
        let folder = Path::new(self.table_path.trim())
            .parent()
            .filter(|folder| folder.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let suggested = folder.join(format!("{name}.csv"));
        let Some(mut path) = choose_path(
            parent,
            &suggested.to_string_lossy(),
            "Export table as CSV",
            PathDialog::Save("csv"),
        ) else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("csv");
        }
        self.table_path = path.to_string_lossy().into_owned();
        self.export_table(ctx, path);
    }

    fn selectable_display_view(&self) -> Option<u64> {
        if self.tab != Tab::Table {
            return None;
        }
        let doc = self.document.as_ref()?;
        let view = doc.active_view();
        matches!(
            doc.table_history(view)?.layout(),
            sensor_workbench::table_view::TableLayout::Full
                | sensor_workbench::table_view::TableLayout::Simplified
        )
        .then_some(view)
    }

    fn table_display(&self) -> ViewDisplay {
        if self.tab != Tab::Table {
            return ViewDisplay::Nothing;
        }
        self.selectable_display_view()
            .map_or(ViewDisplay::Table, |view| {
                self.view_displays.get(&view).copied().unwrap_or_default()
            })
    }

    fn cycle_view_display(&mut self, view: u64) {
        let next = self.table_display().next();
        self.view_displays.insert(view, next);
        if next != ViewDisplay::Table {
            self.hide_table_display();
        }
    }

    /// Move other views' prepared tables and plots to the background, and
    /// drop this view's plot once it is out of date.
    fn keep_hidden_views_in_background(&mut self, display: ViewDisplay) {
        let active_view = self.document.as_ref().map(|doc| doc.active_view());
        if display != ViewDisplay::Plot
            && self
                .plot_display
                .is_stale(self.table_session, self.plot_generation)
        {
            if self.plot_display.view() != active_view {
                self.keep_plot_in_background();
            }
            self.plot_display
                .forget_stale(self.table_session, self.plot_generation);
        }
        if self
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
        self.prepared_table = None;
        // The sources changed or the dataset closed, so nothing kept fits.
        self.background.clear();
        self.shared_plots.lock().clear();
    }

    /// Stop showing the table. A finished preparation is kept, so switching
    /// back to the table shows it at once while its settings are unchanged;
    /// one still running is cancelled, so it does not hold up the plot.
    fn hide_table_display(&mut self) {
        // Dropping the raw grid cancels its in-flight viewport read and
        // releases its cache. It is quick to open again.
        self.table = None;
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
                .revision
                .as_ref()
                .is_some_and(|revision| revision.has_local_time())
            || self
                .active_table_state()
                .is_some_and(|state| state.settings != Default::default());
        if configured {
            self.table = None;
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
                self.prepared_table = None;
            }
            return;
        }
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return;
        };
        let (table, session) = if configured {
            let Some(previous) = self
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
            if self.table.is_none() {
                self.table = records::TableIndex::new(revision).ok().map(RawTable::new);
            }
            (self.table.as_mut(), self.table_session)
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

        let names = table.index.fields();
        let column_count = names.len();
        let (drawn, visible_columns) = table.grid.show(
            ui,
            egui::Id::new(("records", session, doc.active_view())),
            &names,
            table.index.row_count(),
            &table.cache,
        );
        if !drawn.is_empty() && !visible_columns.is_empty() && ui.is_enabled() {
            table.prefetch(
                drawn,
                visible_columns,
                column_count,
                ReadTarget {
                    workspace: &doc.workspace,
                    revision,
                    project_workspace: &self.project_workspace,
                },
                ctx,
            );
        }
    }

    fn sources_sidebar(&mut self, ui: &mut egui::Ui) {
        use SidebarTabColor::*;
        use SourcesSidebar::*;
        let mut expanded = self.sources_sidebar;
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
                DeleteSources => self.source_table.delete_sidebar(ui),
                AddColumn => self.add_column_sidebar(ui),
                MapColumnValues => self.map_column_sidebar(ui),
                Summary => {
                    if let Some(revision) = &self.revision {
                        let rows = imported_row_count(revision);
                        ui.label(format!("Imported sources: {}", revision.sources.len()));
                        ui.label(format!("Imported records: {rows}"));
                        let unreadable = revision.unreadable_metadata();
                        if !unreadable.is_empty() {
                            ui.add_space(4.0);
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                if unreadable.len() == 1 {
                                    "1 metadata value can't be read".to_owned()
                                } else {
                                    format!("{} metadata values can't be read", unreadable.len())
                                },
                            )
                            .on_hover_text(
                                "Values in number or datetime columns that don't read as that \
                                 type. They are kept as written, shown in red in the table, \
                                 and count as missing in tables and plots.",
                            );
                            egui::ScrollArea::vertical()
                                .id_salt("unreadable_metadata")
                                .max_height(160.0)
                                .show(ui, |ui| {
                                    for item in &unreadable {
                                        let source = revision
                                            .sources
                                            .iter()
                                            .find(|source| source.key == item.source)
                                            .map(records::source_label)
                                            .unwrap_or_default();
                                        ui.label(format!(
                                            "{source} · {}: {}",
                                            item.column, item.value
                                        ))
                                        .on_hover_text(&item.reason);
                                    }
                                });
                        }
                    }
                }
            },
        );
        self.sources_sidebar = expanded;
    }

    fn report(&mut self, ui: &mut egui::Ui) {
        let scan = self
            .repaired_revision
            .as_ref()
            .or(self.latest_scan.as_ref());
        let can_review = scan.is_some() || self.project_workspace.is_none();
        let (cache, revision) = if let Some((cache, revision)) = scan {
            (cache.clone(), Arc::clone(revision))
        } else if let Some(revision) = &self.revision {
            (self.revision_cache.clone(), Arc::clone(revision))
        } else {
            return;
        };
        if !self.sources_open && ui.button("Show Sources").clicked() {
            self.sources_open = true;
            self.tab = Tab::Sources;
        }
        if self.repaired_revision.is_some() && !revision.sources.is_empty() {
            ui.label("Open the repaired revision as a new dataset. Save your current dataset before switching.");
            if ui.button("Open repaired revision").clicked() {
                let doc = Document::new(cache.clone(), revision.id.clone());
                self.repaired_revision = None;
                self.view_displays.clear();
                self.plot_controls.clear();
                self.plot_display = plot_display::PlotDisplay::default();
                self.hidden_views.clear();
                self.start_document(doc, (*revision).clone());
                self.tab = Tab::Sources;
                return;
            }
        }
        if self.latest_scan.is_some() && self.repaired_revision.is_none() {
            ui.label("Latest scan");
        }
        let rows: usize = revision
            .sources
            .iter()
            .flat_map(|s| &s.shards)
            .map(|shard| shard.rows)
            .sum();
        ui.heading(format!(
            "{} sources · {} records",
            revision.sources.len(),
            rows
        ));
        ui.weak(format!("Revision {}", &revision.id[..12]));
        egui::ScrollArea::vertical().show(ui, |ui| {
            if !revision.issues.is_empty() {
                ui.heading("Needs attention");
            }
            for issue in &revision.issues {
                ui.strong(&issue.path);
                ui.label(&issue.detail);
                if let (Some(input), Some(_), true) =
                    (&issue.input, &revision.scan_settings, can_review)
                {
                    ui.push_id((&input.file, &input.sheet, "issue"), |ui| {
                        if ui.button("Review import").clicked() {
                            self.select_attention(input.clone(), &revision);
                        }
                    });
                }
                ui.separator();
            }
            if !revision.import_decisions.is_empty() {
                ui.collapsing("File import settings", |ui| {
                    for repair in &revision.import_decisions {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(repair.input.file.display().to_string());
                            if let Some(sheet) = &repair.input.sheet {
                                ui.label(sheet);
                            }
                            if !can_review {
                                return;
                            }
                            ui.push_id(
                                (&repair.input.file, &repair.input.sheet, "override"),
                                |ui| {
                                    if ui.button("Review settings").clicked() {
                                        self.select_attention(repair.input.clone(), &revision);
                                    }
                                },
                            );
                        });
                    }
                });
            }
            for source in &revision.sources {
                ui.label(format!(
                    "{} · {} v{} · {}",
                    records::source_label(source),
                    source.schema.id,
                    source.schema.version,
                    source
                        .tags
                        .iter()
                        .map(|(tag, value)| format!("{tag}={value}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        });
    }

    fn show_attention_dialog(&mut self, ctx: &egui::Context) {
        if self.attention.is_none() {
            return;
        }
        let scan = self
            .repaired_revision
            .as_ref()
            .or(self.latest_scan.as_ref());
        let (cache, revision) = if let Some((cache, revision)) = scan {
            (cache.clone(), Arc::clone(revision))
        } else if let Some(revision) = &self.revision {
            (self.revision_cache.clone(), Arc::clone(revision))
        } else {
            return;
        };
        if let Some(settings) = &revision.scan_settings {
            self.attention_dialog(ctx, cache, settings);
        }
    }

    fn select_attention(&mut self, input: ScanInput, revision: &Revision) {
        let (schema, offset, zone, accept_unset_clock) = revision
            .import_decisions
            .iter()
            .find(|repair| repair.input == input)
            .and_then(|repair| match &repair.decision {
                Some(ImportDecision::UseSettings {
                    schema,
                    utc_offset_minutes,
                    time_zone,
                    accept_unset_clock,
                }) => Some((
                    schema.clone(),
                    utc_offset_minutes
                        .map(|offset| offset.to_string())
                        .unwrap_or_default(),
                    time_zone.map(|zone| zone.to_string()).unwrap_or_default(),
                    *accept_unset_clock,
                )),
                _ => None,
            })
            .unwrap_or_default();
        let clock_unset = revision
            .issues
            .iter()
            .any(|issue| issue.clock_unset && issue.input.as_ref() == Some(&input));
        self.attention = Some(AttentionForm {
            input,
            clock_unset: clock_unset || accept_unset_clock,
            accept_unset_clock,
            schema,
            offset,
            zone,
            checks: Vec::new(),
            draft_timestamp: String::new(),
            draft_delimiter: ",".into(),
            draft_header_row: 1,
            draft_data_row: 2,
            draft_toml: None,
            preview: None,
        });
    }

    fn attention_dialog(&mut self, ctx: &egui::Context, cache: PathBuf, settings: &ScanSettings) {
        let Some(form) = &mut self.attention else {
            return;
        };
        let is_excel = form
            .input
            .file
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"));
        let mut check = None;
        let mut draft = false;
        let reply = egui::Modal::new(egui::Id::new("import_attention")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 48.0).clamp(300.0, 620.0));
            ui.heading("Review import");
            ui.label(form.input.file.display().to_string());
            if let Some(sheet) = &form.input.sheet {
                ui.label(format!("Worksheet: {sheet}"));
            }
            ui.add_enabled_ui(self.job.is_none(), |ui| {
                let before = form.schema.clone();
                egui::ComboBox::from_label("Schema")
                    .selected_text(form.schema.as_ref().map_or_else(
                        || "Automatic".into(),
                        |(id, version)| format!("{id} v{version}"),
                    ))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut form.schema, None, "Automatic");
                        for schema in &settings.config.schemas {
                            if (!is_excel && schema.sheet.is_none())
                                || (is_excel
                                    && form.input.sheet.as_ref().is_some_and(|sheet| {
                                        schema.sheet.as_ref().is_none_or(|target| target == sheet)
                                    }))
                            {
                                ui.selectable_value(
                                    &mut form.schema,
                                    Some((schema.id.clone(), schema.version)),
                                    format!("{} v{}", schema.id, schema.version),
                                );
                            }
                        }
                    });
                if before != form.schema {
                    form.preview = None;
                }
                ui.horizontal(|ui| {
                    ui.label("IANA time zone");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut form.zone)
                                .desired_width(175.0)
                                .hint_text("e.g. Europe/London"),
                        )
                        .changed()
                    {
                        form.checks.clear();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("UTC offset (minutes)");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut form.offset)
                                .desired_width(135.0)
                                .hint_text("Schema default"),
                        )
                        .changed()
                    {
                        form.checks.clear();
                    }
                });
                ui.weak("Applies to timestamps without an explicit time zone.");
                if form.clock_unset || form.accept_unset_clock {
                    ui.checkbox(
                        &mut form.accept_unset_clock,
                        "Include timestamps before 2000",
                    );
                }
            });
            let available = self.job.is_none() && (!is_excel || form.input.sheet.is_some());
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(available, egui::Button::new("Check all schemas"))
                    .clicked()
                {
                    check = Some(None);
                }
                if ui
                    .add_enabled(
                        available && form.schema.is_some(),
                        egui::Button::new("Test selected schema"),
                    )
                    .clicked()
                {
                    check = Some(form.schema.clone());
                }
            });
            if !form.checks.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt("schema_checks")
                    .max_height(125.0)
                    .show(ui, |ui| {
                        for schema in &form.checks {
                            ui.strong(format!("{} v{}", schema.id, schema.version));
                            match &schema.result {
                                Ok(rows) => {
                                    ui.label(format!("{rows} sample records passed"));
                                }
                                Err(reason) => {
                                    ui.label(reason);
                                }
                            }
                        }
                    });
            }
            ui.collapsing("Draft a schema from this file", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Timestamp header");
                    ui.text_edit_singleline(&mut form.draft_timestamp);
                    if !is_excel {
                        ui.label("CSV delimiter");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.draft_delimiter)
                                .desired_width(32.0),
                        );
                    }
                });
                if !is_excel {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Header row");
                        ui.add(
                            egui::DragValue::new(&mut form.draft_header_row)
                                .range(1..=u32::MAX - 1),
                        );
                        ui.label("First data row");
                        ui.add(egui::DragValue::new(&mut form.draft_data_row).range(2..=u32::MAX));
                    });
                }
                draft = ui
                    .add_enabled(
                        available && !form.draft_timestamp.trim().is_empty(),
                        egui::Button::new("Generate draft TOML"),
                    )
                    .clicked();
                if let Some(toml) = &form.draft_toml {
                    if ui.button("Copy draft TOML").clicked() {
                        ui.ctx().copy_text(toml.clone());
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("schema_draft")
                        .max_height(105.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut toml.as_str())
                                    .code_editor()
                                    .desired_rows(4),
                            );
                        });
                }
            });
            if let Some(rows) = &form.preview {
                egui::ScrollArea::both()
                    .id_salt("import_preview")
                    .max_height(155.0)
                    .show(ui, |ui| {
                        egui::Grid::new("source_sample")
                            .striped(true)
                            .show(ui, |ui| {
                                for row in rows {
                                    for cell in row {
                                        ui.monospace(cell.chars().take(120).collect::<String>());
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            }
            if self.job.is_some() || self.error {
                ui.label(&self.status);
            }
            if let Some(cancel) = &self.scan_cancellation {
                if ui
                    .add_enabled(!cancel.requested(), egui::Button::new("Cancel scan"))
                    .clicked()
                {
                    cancel.cancel();
                }
            }
            ui.horizontal_wrapped(|ui| {
                let available = self.job.is_none();
                let can_preview = !is_excel || form.input.sheet.is_some();
                let can_apply = can_preview
                    && (form.schema.is_some()
                        || !form.offset.trim().is_empty()
                        || !form.zone.trim().is_empty()
                        || form.accept_unset_clock);
                (
                    ui.add_enabled(available && can_preview, egui::Button::new("Preview rows"))
                        .clicked(),
                    ui.add_enabled(
                        available && can_apply,
                        egui::Button::new("Apply and rescan"),
                    )
                    .clicked(),
                    ui.add_enabled(available, egui::Button::new("Set aside"))
                        .clicked(),
                    ui.add_enabled(available, egui::Button::new("Reset to automatic"))
                        .clicked(),
                    ui.button("Close").clicked(),
                )
            })
            .inner
        });
        let (preview, apply, aside, reset, close) = reply.inner;
        if close || reply.should_close() {
            self.attention = None;
        } else if draft {
            let delimiter = form.draft_delimiter.chars().next().unwrap_or(',');
            let timestamp = form.draft_timestamp.trim().to_owned();
            let layout = if is_excel {
                CsvLayout::default()
            } else {
                CsvLayout {
                    header_row: (form.draft_header_row != 1).then_some(form.draft_header_row),
                    data_row: (form.draft_data_row != form.draft_header_row + 1)
                        .then_some(form.draft_data_row),
                    ..Default::default()
                }
            };
            let input = form.input.clone();
            let settings = settings.clone();
            form.draft_toml = None;
            self.run(ctx, "Drafting schema…", move || {
                Ok(Finished::ImportDraft(ingest::propose_for_input(
                    &settings, &input, &timestamp, delimiter, layout,
                )?))
            });
        } else if let Some(selected) = check {
            let (offset, zone) = match form.time_settings() {
                Ok(settings) => settings,
                Err(error) => {
                    self.show_error(error);
                    return;
                }
            };
            let input = form.input.clone();
            let settings = settings.clone();
            self.run(ctx, "Checking schema samples…", move || {
                Ok(Finished::SchemasChecked(ingest::check_schemas(
                    &settings,
                    &input,
                    selected.as_ref(),
                    offset,
                    zone,
                )?))
            });
        } else if preview {
            let (input, schema) = (form.input.clone(), form.schema.clone());
            let settings = settings.clone();
            self.run(ctx, "Reading source preview…", move || {
                Ok(Finished::Inspected(ingest::inspect_input(
                    &settings,
                    &input,
                    schema.as_ref(),
                )?))
            });
        } else if apply || aside || reset {
            let (offset, zone) = if apply {
                match form.time_settings() {
                    Ok(settings) => settings,
                    Err(error) => {
                        self.show_error(error);
                        return;
                    }
                }
            } else {
                (None, None)
            };
            let decision = if apply {
                Some(ImportDecision::UseSettings {
                    schema: form.schema.clone(),
                    utc_offset_minutes: offset,
                    time_zone: zone,
                    accept_unset_clock: form.accept_unset_clock,
                })
            } else if aside {
                Some(ImportDecision::SetAside)
            } else {
                None
            };
            let repair = ImportRepair {
                input: form.input.clone(),
                decision,
            };
            let settings = settings.clone();
            self.run_scan(ctx, cache, Some(repair), || Ok(settings));
        }
    }
}

#[derive(Clone, Copy)]
enum PathDialog {
    Folder,
    Open(&'static [&'static str]),
    Save(&'static str),
}

fn browse_path(parent: &eframe::Frame, value: &mut String, title: &str, mode: PathDialog) {
    if let Some(mut path) = choose_path(parent, value, title, mode) {
        if let PathDialog::Save(extension) = mode {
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
        if matches!(mode, PathDialog::Save(_)) && !absolute.is_dir() {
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
    fn update(&mut self, ctx: &egui::Context, parent: &mut eframe::Frame) {
        self.poll_scan_progress();
        self.poll();
        if self.job.is_none() {
            // A save that ended otherwise than saved leaves nothing to resume.
            self.saving_form = None;
            self.after_save = None;
        }
        if let Some(action) = self.resume.take() {
            self.proceed(ctx, action);
        }
        // Quitting asks first when the open dataset has unsaved changes.
        if ctx.input(|input| input.viewport().close_requested())
            && !self.quit_confirmed
            && self.has_unsaved_changes()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.unsaved_prompt = Some(Unsaved::Quit);
        }
        // Shared prepared plots take what the background cap leaves.
        self.shared_plots.lock().set_budget(
            self.background
                .limit()
                .saturating_sub(self.background.bytes()),
        );
        let modal_open = self.dataset_dialog.is_some()
            || self.unsaved_prompt.is_some()
            || self.show_about
            || self.attention.is_some()
            || self.show_dataset_tools
            || self.show_table_export
            || self.table_controls.dialog.is_some()
            || self.figures.dialog.is_some()
            || self.source_table.modal_open();
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    ui.menu_button("Dataset", |ui| {
                        for dialog in [
                            DatasetDialog::Scan,
                            DatasetDialog::Import,
                            DatasetDialog::OpenDataset,
                            DatasetDialog::SaveDataset,
                            DatasetDialog::Merge,
                            DatasetDialog::Open,
                            DatasetDialog::Save,
                        ] {
                            let enabled = self.job.is_none()
                                && match dialog {
                                    DatasetDialog::Save => {
                                        self.document.is_some() && self.project_workspace.is_none()
                                    }
                                    DatasetDialog::SaveDataset => self.document.is_some(),
                                    _ => true,
                                };
                            if ui
                                .add_enabled(enabled, egui::Button::new(dialog.label()))
                                .clicked()
                            {
                                self.dataset_dialog = Some(dialog);
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        let metadata_enabled = self.job.is_none()
                            && self.document.is_some()
                            && self.revision.is_some();
                        for (label, request) in [
                            ("Export metadata columns…", MetadataRequest::Export),
                            ("Import metadata columns…", MetadataRequest::Import),
                            ("Evaluate columns", MetadataRequest::Evaluate),
                        ] {
                            if ui
                                .add_enabled(metadata_enabled, egui::Button::new(label))
                                .clicked()
                            {
                                self.metadata_request = Some(request);
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                self.job.is_none() && self.revision.is_some(),
                                egui::Button::new("Close dataset"),
                            )
                            .clicked()
                        {
                            self.unless_unsaved(ctx, Unsaved::Close);
                            ui.close_menu();
                        }
                    });
                    ui.add_enabled_ui(self.job.is_none(), |ui| {
                        ui.menu_button("Tools", |ui| {
                            if ui.button("Dataset tools…").clicked() {
                                self.show_dataset_tools = true;
                                ui.close_menu();
                            }
                            if ui
                                .add_enabled(
                                    self.tab == Tab::Table,
                                    egui::Button::new("Export table…"),
                                )
                                .clicked()
                            {
                                self.show_table_export = true;
                                ui.close_menu();
                            }
                        });
                    });
                    ui.menu_button("Settings", |ui| {
                        if ui
                            .checkbox(&mut self.localize_source_time, "Localize time")
                            .on_hover_text("Show source start and end in each source’s time zone.")
                            .changed()
                        {
                            ui.close_menu();
                        }
                        ui.menu_button("Theme", |ui| {
                            for (theme, label) in
                                [(egui::Theme::Dark, "Dark"), (egui::Theme::Light, "Light")]
                            {
                                if ui.selectable_label(ctx.theme() == theme, label).clicked() {
                                    ctx.set_theme(theme);
                                    ctx.set_style(workbench_style(theme == egui::Theme::Dark));
                                    ui.close_menu();
                                }
                            }
                        });
                        if ui.button("Background memory…").clicked() {
                            self.show_memory_settings = true;
                            ui.close_menu();
                        }
                        ui.menu_button("UI size", |ui| {
                            for percent in [90, 100, 110, 120, 130, 140, 150] {
                                let size = percent as f32 / 100.0;
                                if ui
                                    .selectable_label(
                                        ctx.zoom_factor() == size,
                                        format!("{percent}%"),
                                    )
                                    .clicked()
                                {
                                    ctx.set_zoom_factor(size);
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                    ui.menu_button("Help", |ui| {
                        if ui.button("Help…").clicked() {
                            self.open_help();
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(self.job.is_none(), egui::Button::new("Open demo dataset"))
                            .on_hover_text(
                                "A small built-in dataset, with saved views the help pages use.",
                            )
                            .clicked()
                        {
                            self.open_demo(ctx, None);
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("About Sensor Workbench").clicked() {
                            self.show_about = true;
                            ui.close_menu();
                        }
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(!modal_open, |ui| {
                        ui.toggle_value(&mut self.show_activity, "Activity");
                    });
                });
            });
        });
        match self.metadata_request.take() {
            Some(MetadataRequest::Export) => self.export_metadata(parent),
            Some(MetadataRequest::Import) => self.import_metadata(parent),
            Some(MetadataRequest::Evaluate) => self.evaluate_columns(ctx),
            None => {}
        }
        egui::TopBottomPanel::top("top_sidebar").show(ctx, |ui| {
            ui.add_enabled_ui(self.job.is_none() && !modal_open, |ui| self.view_tabs(ui));
        });
        egui::TopBottomPanel::bottom("bottom_sidebar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.job.is_some() {
                    ui.spinner();
                }
                if let Some(token) = &self.query_job {
                    let label = if token.requested() {
                        "Cancelling…"
                    } else {
                        "Cancel operation"
                    };
                    if ui
                        .add_enabled(!token.requested(), egui::Button::new(label))
                        .clicked()
                    {
                        token.cancel();
                    }
                }
                let color = if self.error {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().weak_text_color()
                };
                ui.add(egui::Label::new(egui::RichText::new(&self.status).color(color)).truncate())
                    .on_hover_text(&self.status);
            });
        });
        if self.show_activity || self.scan_progress.is_some() {
            egui::TopBottomPanel::bottom("activity_panel")
                .resizable(true)
                .default_height(175.0)
                .height_range(100.0..=300.0)
                .show(ctx, |ui| {
                    rail_heading(ui, "Activity");
                    egui::ScrollArea::vertical()
                        .id_salt("job_activity")
                        .show(ui, |ui| {
                            self.scan_activity(ui);
                            if self.operation_log.is_empty() && self.scan_log.is_none() {
                                ui.weak("No activity yet.");
                            }
                            for line in self.operation_log.iter().rev() {
                                ui.label(line);
                            }
                        });
                });
        }
        if show_sidebar(ctx, true, self.left_sidebar_open, modal_open, |ui| {
            ui.add_enabled_ui(!modal_open, |ui| self.view_toolbar(ui));
            if self.tab == Tab::Sources {
                ui.add_enabled_ui(!modal_open, |ui| self.sources_sidebar(ui));
            } else if self.tab == Tab::Table {
                ui.add_enabled_ui(
                    !modal_open && (self.job.is_none() || self.loading_table_categories),
                    |ui| self.table_sidebar(ui),
                );
            } else if self.tab == Tab::Combined {
                ui.add_enabled_ui(!modal_open, |ui| self.figure_sidebar(ui, false));
            } else if self.tab == Tab::Coverage {
                ui.add_enabled_ui(!modal_open, |ui| self.coverage_sidebar(ui));
            }
        }) {
            self.left_sidebar_open = !self.left_sidebar_open;
        }
        let display = self.table_display();
        // Help has nothing to set up, so its pages take the room.
        if self.tab != Tab::Help
            && show_sidebar(ctx, false, self.right_sidebar_open, modal_open, |ui| {
                // Plot settings beside the table too, to set up a plot
                // before showing it.
                if matches!(display, ViewDisplay::Plot | ViewDisplay::Table) {
                    ui.add_enabled_ui(!modal_open, |ui| self.plot_sidebar(ui));
                } else if self.tab == Tab::Combined {
                    ui.add_enabled_ui(!modal_open, |ui| self.figure_sidebar(ui, true));
                }
            })
        {
            self.right_sidebar_open = !self.right_sidebar_open;
        }
        // A hidden plot keeps its prepared series and bitmap, and one still
        // being prepared finishes in the background, so switching back shows
        // it at once. Once the table or plot settings change it is out of
        // date, and is dropped.
        self.keep_hidden_views_in_background(display);
        if display != ViewDisplay::Table {
            self.hide_table_display();
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .fill(ctx.style().visuals.extreme_bg_color)
                    .inner_margin(CENTRAL_MARGIN),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(
                    (self.job.is_none() || matches!(self.tab, Tab::Table | Tab::Help))
                        && !modal_open
                        && self.dataset_dialog.is_none()
                        && !self.show_about,
                    |ui| {
                        if self.tab == Tab::Empty
                            || (self.document.is_none()
                                && !matches!(self.tab, Tab::Sources | Tab::ScanReport | Tab::Help))
                        {
                            let top = (ui.available_height() * 0.25).min(120.0);
                            ui.add_space(top);
                            ui.vertical_centered(|ui| {
                                ui.heading("Sensor Workbench");
                                ui.weak(if self.document.is_some() {
                                    "Use the New icon in the left sidebar to open a view."
                                } else {
                                    "Scan sensor logs, import a CSV or Excel file, or open a saved dataset."
                                });
                            });
                            return;
                        }
                        if self.tab == Tab::Table && display == ViewDisplay::Nothing {
                            return;
                        }
                        let title = match self.tab {
                            Tab::Sources => "Sources",
                            Tab::ScanReport => "Scan report",
                            Tab::Help => "Help",
                            _ => self.view_name.as_str(),
                        };
                        if !title.is_empty() {
                            ui.heading(title);
                            ui.separator();
                        }
                        match self.tab {
                            Tab::Empty => {}
                            Tab::Table => match display {
                                ViewDisplay::Nothing => {}
                                ViewDisplay::Table => self.table(ui, ctx),
                                ViewDisplay::Plot => self.show_plot(ui),
                            },
                            Tab::Figure => {
                                ui.weak("Figure tools are unavailable in this build.");
                            }
                            Tab::Combined => self.show_combined(ui),
                            Tab::Coverage => self.show_coverage(ui),
                            Tab::Sources => self.sources(ui),
                            Tab::ScanReport => self.report(ui),
                            Tab::Help => self.help_tab(ui, ctx),
                        }
                    },
                );
            });
        if self.show_dataset_tools {
            let modal = egui::Modal::new(egui::Id::new("dataset_tools")).show(ctx, |ui| {
                ui.heading("Dataset tools");
                egui::ScrollArea::vertical()
                    .max_height(ctx.screen_rect().height() - 120.0)
                    .show(ui, |ui| {
                        ui.add_enabled_ui(self.job.is_none(), |ui| {
                            self.project_tools(ui, ctx, parent)
                        });
                    });
                ui.button("Close").clicked()
            });
            self.show_dataset_tools = !(modal.inner || modal.should_close());
        }
        if std::mem::take(&mut self.export_table_requested) && self.job.is_none() {
            self.export_table_with_dialog(ctx, parent);
        }
        if self.show_table_export {
            let modal = egui::Modal::new(egui::Id::new("table_export")).show(ctx, |ui| {
                ui.heading("Export table");
                ui.add_enabled_ui(self.job.is_none(), |ui| self.table_export(ui, ctx, parent));
                ui.button("Close").clicked()
            });
            self.show_table_export = !(modal.inner || modal.should_close() || self.job.is_some());
        }
        self.view_dialog(ctx);
        self.combine_dialog(ctx);
        self.source_table_modal(ctx);
        self.dataset_popup(ctx, parent);
        self.bundled_schemas_dialog(ctx, parent);
        self.unsaved_popup(ctx, parent);
        self.show_attention_dialog(ctx);
        self.processor_dialog(ctx);
        self.memory_settings(ctx);
        if self.show_about {
            let modal = egui::Modal::new(egui::Id::new("about")).show(ctx, |ui| {
                ui.heading("Sensor Workbench");
                ui.label("Scan, tag, inspect, and save sensor logs.");
                ui.button("Close").clicked()
            });
            if modal.inner || modal.should_close() {
                self.show_about = false;
            }
        }
    }
}

impl Desktop {
    /// Help → Help…: open the help pages as a tab, beside the views.
    fn open_help(&mut self) {
        self.help_open = true;
        self.tab = Tab::Help;
    }

    /// Close the Help tab. Returns whether a view should be shown in its
    /// place.
    fn close_help(&mut self) -> bool {
        self.help_open = false;
        if self.tab != Tab::Help {
            return false;
        }
        if self.document.is_some() {
            return true;
        }
        self.tab = if self.sources_open {
            Tab::Sources
        } else if self.revision.is_some() || self.repaired_revision.is_some() {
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
                match sensor_workbench::demo::import_file(&sensor_workbench::demo::folder(), &file)
                {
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

    /// Settings → Background memory: the cap on what views not on screen
    /// keep, saved with the app's settings when the window closes.
    fn memory_settings(&mut self, ctx: &egui::Context) {
        if !self.show_memory_settings {
            return;
        }
        const MB: usize = 1024 * 1024;
        #[derive(Clone, Copy, PartialEq)]
        enum Choice {
            Automatic,
            Custom,
            Off,
        }
        let automatic = background::automatic_limit();
        let total = background::total_memory();
        let current = self.app_settings.background_memory_mb;
        let mut choice = match current {
            None => Choice::Automatic,
            Some(0) => Choice::Off,
            Some(_) => Choice::Custom,
        };
        let mut megabytes = current
            .filter(|&megabytes| megabytes > 0)
            .unwrap_or(((automatic + MB / 2) / MB) as u64);
        let largest = total.map_or(65_536, |bytes| (bytes / MB as u64).max(64));
        let modal = egui::Modal::new(egui::Id::new("memory_settings")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading("Background memory");
            ui.label(
                "Views you are not looking at keep their prepared table and plot, so that \
                 going back to them shows them at once. The least recently viewed are \
                 dropped first when this memory is full, and prepared again when shown; a \
                 table or plot larger than half of it is not kept.",
            );
            ui.add_space(6.0);
            let memory = total.map_or_else(
                || "this computer’s memory".to_owned(),
                |bytes| format!("{} of memory", background::describe(bytes as usize)),
            );
            ui.radio_value(
                &mut choice,
                Choice::Automatic,
                format!(
                    "Automatic: {} (a tenth of {memory}, between 512 MB and 4 GB)",
                    background::describe(automatic)
                ),
            );
            ui.horizontal(|ui| {
                ui.radio_value(&mut choice, Choice::Custom, "Custom");
                let response = ui.add_enabled(
                    choice == Choice::Custom,
                    egui::DragValue::new(&mut megabytes)
                        .range(64..=largest)
                        .speed(16.0)
                        .suffix(" MB"),
                );
                if response.gained_focus() || response.drag_started() {
                    choice = Choice::Custom;
                }
            });
            ui.radio_value(
                &mut choice,
                Choice::Off,
                "Off: keep only the view on screen",
            );
            ui.add_space(6.0);
            let (shared, shared_bytes, counts) = {
                let plots = self.shared_plots.lock();
                (plots.len(), plots.bytes(), plots.counts())
            };
            ui.weak(format!(
                "Kept now: {} {} of background tabs, and {} prepared {} shared by tabs and \
                 figures: about {} of {}.",
                self.background.len(),
                if self.background.len() == 1 {
                    "table or plot"
                } else {
                    "tables and plots"
                },
                shared,
                if shared == 1 { "plot" } else { "plots" },
                background::describe(self.background.bytes() + shared_bytes),
                background::describe(self.background.limit()),
            ));
            ui.weak("This is in addition to the view on screen and the dataset’s shared caches.");
            ui.weak(format!(
                "Since the app started: {} {} prepared, and {} taken from the shared plots \
                 instead of preparing again.",
                counts.prepared,
                if counts.prepared == 1 {
                    "plot"
                } else {
                    "plots"
                },
                counts.reused,
            ));
            ui.button("Close").clicked()
        });
        let chosen = match choice {
            Choice::Automatic => None,
            Choice::Custom => Some(megabytes),
            Choice::Off => Some(0),
        };
        if chosen != current {
            self.app_settings.background_memory_mb = chosen;
            self.background
                .set_limit(self.app_settings.background_limit());
        }
        if modal.inner || modal.should_close() {
            self.show_memory_settings = false;
            if let Err(error) = self.app_settings.save() {
                self.status = format!("{error:#}");
                self.error = true;
            }
        }
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    #[test]
    fn tabs_rename_duplicate_and_save_from_their_menu() -> Result<()> {
        use sensor_workbench::table_view::{Sort, TableEdit, TableLayout};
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
            document: Some(doc),
            ..Desktop::default()
        };
        app.activate_view();
        app.view_displays.insert(view, ViewDisplay::Plot);

        // Double-click starts renaming; Escape keeps the old name.
        app.apply_tab_action(TabAction::StartRename(view, "Simplified Table 1".into()));
        assert!(matches!(app.renaming, Some((id, _, true)) if id == view));
        app.apply_tab_action(TabAction::CancelRename);
        assert!(app.renaming.is_none());
        app.apply_tab_action(TabAction::Rename(view, "Daily means".into()));
        assert_eq!(app.view_name, "Daily means");
        assert_eq!(app.status, "Renamed the view “Daily means”.");
        // A name already open is refused.
        app.apply_tab_action(TabAction::Rename(view, "Main view".into()));
        assert!(app.error);

        // Duplicating opens and selects the copy, showing what the original did.
        assert!(app.apply_tab_action(TabAction::Duplicate(view)));
        let doc = app.document.as_ref().unwrap();
        let copy = doc.active_view();
        assert_ne!(copy, view);
        assert_eq!(app.view_displays.get(&copy), Some(&ViewDisplay::Plot));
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
        let doc = app.document.as_ref().unwrap();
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
        let demo = sensor_workbench::demo::folder();
        assert_eq!(Path::new(&app.root), demo.join("logs"));
        assert_eq!(Path::new(&app.schemas), demo.join("schemas.toml"));
        assert!(!app.schema_folder);
        for path in [
            &app.project_path,
            &app.document_path,
            &app.table_path,
            &app.proposal_path,
        ] {
            assert!(Path::new(path).is_absolute(), "{path}");
        }
        assert!(app.project_path.ends_with("sensor-dataset.swb"));
    }

    #[test]
    fn a_table_exports_to_csv_and_shows_plot_settings_beside_it() {
        use sensor_workbench::demo;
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
        assert!(app.plot_controls.contains_key(&view));
        assert_eq!(app.table_display(), ViewDisplay::Table);
    }

    #[test]
    fn help_opens_as_a_tab_that_stays_open_beside_the_views() {
        let mut app = Desktop::default();
        app.open_help();
        assert!(app.help_open && app.tab == Tab::Help);
        // Without a dataset, closing it goes back to the start.
        assert!(!app.close_help());
        assert!(!app.help_open && app.tab == Tab::Empty);

        // A demo button leaves the tab open behind the view it opens.
        use sensor_workbench::demo;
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
        assert!(app.help_open && app.tab == Tab::Table && app.help_page == 3);
        app.open_help();
        assert_eq!(app.help_page, 3);
        // With a dataset, closing it shows the active view again.
        assert!(app.close_help());
        app.activate_view();
        assert!(app.tab == Tab::Table && app.view_name == demo::HOURLY_VIEW);
        // Closing it from another tab leaves that tab.
        app.open_help();
        app.tab = Tab::Sources;
        assert!(!app.close_help());
        assert!(app.tab == Tab::Sources);
    }

    #[test]
    fn the_demo_opens_at_a_help_view_and_shows_others_without_reopening() -> Result<()> {
        use sensor_workbench::demo;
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
        assert_eq!(app.revision.as_ref().unwrap().sources.len(), 3);
        assert!(app.tab == Tab::Table && app.view_name == demo::HOURLY_VIEW);
        assert!(app.table_display() == ViewDisplay::Plot);
        assert_eq!(app.project_path, "demo-dataset.swb");
        // Another view opens beside it, at once; one already open is shown.
        let tabs = app.visible_views().len();
        app.open_demo(&ctx, Some(demo::LINE_VIEW.into()));
        assert!(app.job.is_none() && app.view_name == demo::LINE_VIEW);
        app.open_demo(&ctx, Some(demo::HOURLY_VIEW.into()));
        assert!(app.job.is_none() && app.view_name == demo::HOURLY_VIEW);
        assert_eq!(app.visible_views().len(), tabs + 1);
        // A view without a plot shows its table.
        app.open_demo(&ctx, Some(demo::TABLE_VIEW.into()));
        assert!(app.table_display() == ViewDisplay::Table);
        // A combined figure opens as a figure tab.
        app.open_demo(&ctx, Some(demo::GRID_FIGURE.into()));
        let doc = app.document.as_ref().unwrap();
        assert!(
            doc.figure_history(doc.active_view()).is_some(),
            "{}",
            app.status
        );
        assert!(!app.has_unsaved_changes());
        // With changes to another dataset, it asks first.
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
        assert!(matches!(app.unsaved_prompt, Some(Unsaved::OpenDemo)) && app.job.is_none());
        Ok(())
    }

    #[test]
    fn scanning_again_keeps_views_and_opens_the_combined_sources() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = Desktop {
            cache: temp.path().join("cache").display().to_string(),
            schemas: "demo/schemas.toml".into(),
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
        let doc = app.document.as_mut().unwrap();
        doc.add_view(ViewPane::Table)?;
        let views = doc.views();
        // The same file again: skipped unless asked to import it again.
        scan(&mut app, "second", "building, floor", Some("particles.csv"))?;
        assert_eq!(imported_row_count(app.revision.as_ref().unwrap()), 1);
        assert!(app.revision.as_ref().unwrap().issues[0]
            .detail
            .contains("Already in the dataset"));
        let report = &app.latest_scan.as_ref().unwrap().1;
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
        assert!(app.tab == Tab::Sources && app.sources_open);
        assert_eq!(app.document.as_ref().unwrap().views(), views);
        assert!(app.table.is_none());
        assert_eq!(imported_row_count(app.revision.as_ref().unwrap()), 2);
        let current = Arc::clone(app.revision.as_ref().unwrap());
        assert_eq!(current.sources[0].tags["site"], "site-a");
        assert_eq!(current.sources[1].tags["building"], "site-a");
        scan(&mut app, "empty", "building, floor", None)?;
        assert!(Arc::ptr_eq(app.revision.as_ref().unwrap(), &current));
        assert!(app.table.is_none());
        assert_eq!(imported_row_count(app.revision.as_ref().unwrap()), 2);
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
        let table = document.add_table(sensor_workbench::table_view::TableLayout::Full)?;
        document.save_view(table, "Measurements", false)?;
        let coverage = document.add_view(ViewPane::Coverage)?;
        document.save_view(coverage, "Saved coverage", false)?;
        let path = temp.path().join("dataset.swb");
        project::save(&path, &document, &revision)?;
        let (document, revision, workspace) = project::open(&path)?;
        let extracted = workspace.path().to_owned();
        let mut app = Desktop::default();
        app.open_document(document, revision, Some(workspace));
        assert!(app.tab == Tab::Sources && app.sources_open);
        assert!(app.visible_views().is_empty());
        assert!(app.view_name.is_empty());
        assert!(app.table.is_none());
        for (name, expected) in [
            ("Measurements", Tab::Table),
            ("Saved coverage", Tab::Coverage),
        ] {
            let id = app.document.as_mut().unwrap().load_view(name)?;
            app.activate_view();
            assert!(app.tab == expected);
            assert_eq!(app.visible_views().len(), 1);
            assert_eq!(app.view_name, name);
            app.document.as_mut().unwrap().close_view(id)?;
            app.activate_view();
            assert!(app.tab == Tab::Sources && app.visible_views().is_empty());
        }
        let index = records::TableIndex::new(app.revision.as_ref().unwrap())?;
        app.table = Some(RawTable::new(index));
        let cancellation = Arc::clone(&app.table.as_ref().unwrap().cancellation);

        app.close_dataset();

        assert!(cancellation.requested());
        assert!(app.document.is_none() && app.revision.is_none() && app.table.is_none());
        assert!(app.tab == Tab::Empty && !app.sources_open);
        assert!(!extracted.exists());
        assert!(cache.is_dir() && path.is_file());
        Ok(())
    }

    #[test]
    fn row_cache_keeps_recent_blocks_for_reverse_scrolling() {
        let mut cache = RowCache::default();
        for block in 0..TABLE_CACHE_BLOCKS {
            cache.insert(block, 2..3, vec![vec![block.to_string()]]);
        }
        assert!(!cache.touch(0, &(1..3)));
        assert!(cache.touch(0, &(2..3)));
        cache.insert(TABLE_CACHE_BLOCKS, 1..2, Vec::new());
        let (start, row) = cache.row(0).unwrap();
        assert_eq!(start, 2);
        assert_eq!(row[0], "0");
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
