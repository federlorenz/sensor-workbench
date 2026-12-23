//! What the window keeps of one open dataset: the dataset itself, its tabs,
//! and what their forms and drawings hold. The window has the rest, such as
//! the work running, the settings, and the prepared tables and plots kept
//! under one memory limit.
use super::*;

pub(super) struct DatasetState {
    /// Tells datasets apart while the app runs.
    pub(super) id: u64,
    /// What a dataset not saved yet was made from, such as its folder.
    pub(super) made_from: String,
    /// Whether quitting leaves its changes unsaved, as the person chose.
    pub(super) left_unsaved: bool,
    /// The open tabs that are views of the project, and their names there.
    pub(super) project_views: BTreeMap<u64, String>,
    /// The Analysis assistant's window, about this dataset.
    pub(super) analysis: analysis_window::AnalysisWindow,
    pub(super) attention: Option<AttentionForm>,
    pub(super) repaired_revision: Option<(PathBuf, Arc<Revision>)>,
    pub(super) latest_scan: Option<(PathBuf, Arc<Revision>)>,
    /// The open dataset as last opened or saved, to tell whether it has
    /// unsaved changes; none for one never saved, such as a new scan.
    pub(super) saved_form: Option<serde_json::Value>,
    /// The dataset's info text is open as a tab, as typed in it.
    pub(super) info_open: bool,
    pub(super) info_text: String,
    pub(super) document_path: String,
    pub(super) project_path: String,
    pub(super) project_workspace: Option<Arc<project::ProjectWorkspace>>,
    /// Requests from an analysis plan, by view, for the view's Assistant
    /// section to take when it is next shown.
    pub(super) planned_requests: BTreeMap<u64, String>,
    pub(super) revision: Option<Arc<Revision>>,
    pub(super) summary_cache: Option<sources_summary::SummaryCache>,
    pub(super) revision_cache: PathBuf,
    pub(super) document: Option<Document>,
    pub(super) view_name: String,
    pub(super) table: Option<RawTable>,
    pub(super) prepared_table: Option<table_controls::PreparedTable>,
    pub(super) view_displays: BTreeMap<u64, ViewDisplay>,
    pub(super) hidden_views: BTreeSet<u64>,
    pub(super) table_controls: table_controls::Controls,
    pub(super) table_state: Option<Arc<table_controls::TableState>>,
    pub(super) tab: Tab,
    pub(super) plot_section: Option<plot_controls::Section>,
    pub(super) plot_controls: BTreeMap<u64, plot_controls::Controls>,
    pub(super) plot_display: plot_display::PlotDisplay,
    /// The tab being renamed, its name as typed, and whether its text field
    /// still needs focus.
    pub(super) renaming: Option<(u64, String, bool)>,
    pub(super) sources_open: bool,
    pub(super) source_table: source_table::SourcesTable,
    pub(super) sources_sidebar: Option<SourcesSidebar>,
    /// Combined figure tabs: their sections, drawing and the Combine plots
    /// window.
    pub(super) figures: combined_view::Figures,
    /// Coverages View tabs' settings being edited and coverage worked out.
    pub(super) coverage: coverage_view::CoverageViews,
    /// Notices when a linked dataset changes, and when it last looked.
    pub(super) linked: (crate::linked::Watch, Option<std::time::Instant>),
}

impl Default for DatasetState {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        Self {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            made_from: String::new(),
            left_unsaved: false,
            project_views: BTreeMap::new(),
            analysis: Default::default(),
            attention: None,
            repaired_revision: None,
            latest_scan: None,
            saved_form: None,
            info_open: false,
            info_text: String::new(),
            document_path: "sensor-view.json".into(),
            project_path: "sensor-dataset.swb".into(),
            project_workspace: None,
            planned_requests: BTreeMap::new(),
            revision: None,
            summary_cache: None,
            revision_cache: PathBuf::new(),
            document: None,
            view_name: String::new(),
            table: None,
            prepared_table: None,
            view_displays: BTreeMap::new(),
            hidden_views: BTreeSet::new(),
            table_controls: table_controls::Controls::default(),
            table_state: None,
            tab: Tab::Empty,
            plot_section: None,
            plot_controls: BTreeMap::new(),
            plot_display: plot_display::PlotDisplay::default(),
            renaming: None,
            sources_open: false,
            source_table: source_table::SourcesTable::default(),
            sources_sidebar: Some(SourcesSidebar::Summary),
            figures: combined_view::Figures::default(),
            coverage: coverage_view::CoverageViews::default(),
            linked: Default::default(),
        }
    }
}
