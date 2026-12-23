//! Apps built on the workbench: their name, icon and words ([`App`]), and
//! what they add to its windows ([`Extension`]): menus, tabs and windows of
//! their own, which act on the workbench through [`Workbench`].
//!
//! ```no_run
//! use sensor_workbench::{desktop::{self, App, Extension, Workbench}, AppIdentity};
//! use eframe::egui;
//!
//! #[derive(Default)]
//! struct Server;
//!
//! impl Extension for Server {
//!     fn menus(&mut self, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
//!         ui.menu_button("Server", |ui| {
//!             if ui.button("Browse").clicked() {
//!                 workbench.show_tab(0);
//!                 ui.close_menu();
//!             }
//!         });
//!     }
//!     fn tabs(&self) -> Vec<String> {
//!         vec!["Server".into()]
//!     }
//!     fn tab(&mut self, _tab: usize, ui: &mut egui::Ui, _workbench: &mut Workbench<'_>) {
//!         ui.label("Projects and forms");
//!     }
//! }
//!
//! let app = App {
//!     identity: AppIdentity { name: "ODK Workbench", slug: "odk-workbench", replaces: &[] },
//!     tagline: "Forms and submissions from ODK Central.",
//!     welcome: "Connect to a server, or open a saved dataset.",
//!     extension: Some(Box::new(Server)),
//!     ..App::sensor_workbench()
//! };
//! desktop::launch_app(app).unwrap();
//! ```
use super::{DatasetDialog, Desktop, Tab};
use crate::{
    model::{Document, Revision},
    AppIdentity,
};
use eframe::egui;
use std::{path::Path, sync::Arc};

/// An app on the workbench: who it is and what it adds.
pub struct App {
    /// Its name, and its folders and environment variables.
    pub identity: AppIdentity,
    /// The window and taskbar icon, as PNG.
    pub icon_png: &'static [u8],
    /// One line under its name in the About dialog.
    pub tagline: &'static str,
    /// The line under its name when nothing is open.
    pub welcome: &'static str,
    /// Its menus, tabs and windows, if it adds any.
    pub extension: Option<Box<dyn Extension>>,
}

impl App {
    /// Sensor Workbench itself.
    pub fn sensor_workbench() -> Self {
        Self {
            identity: AppIdentity::SENSOR_WORKBENCH,
            icon_png: include_bytes!("../../assets/icon/icon-256.png"),
            tagline: "Scan, tag, inspect, and save sensor logs.",
            welcome: "Scan sensor logs, import a CSV or Excel file, or open a saved dataset.",
            extension: None,
        }
    }
}

/// A way to make a dataset, as offered in **Dataset → New dataset** and on
/// the welcome screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewDataset {
    /// Its menu item, as "Scan folder".
    pub title: &'static str,
    /// What it takes, in a line.
    pub about: &'static str,
}

/// What an app shows in the workbench's windows, besides the workbench's
/// own. Every method is called each frame and does nothing unless the app
/// overrides it.
pub trait Extension {
    /// Its menus, added after Settings and before Help: call
    /// `ui.menu_button` for each. They are disabled while a dialog is open.
    fn menus(&mut self, _ui: &mut egui::Ui, _workbench: &mut Workbench<'_>) {}

    /// The ways it makes datasets, offered after the workbench's own.
    fn new_datasets(&self) -> Vec<NewDataset> {
        Vec::new()
    }

    /// Start making a dataset in way `way`, one of [`new_datasets`].
    ///
    /// [`new_datasets`]: Self::new_datasets
    fn new_dataset(&mut self, _way: usize, _workbench: &mut Workbench<'_>) {}

    /// Titles of its tabs, shown first in the tab bar for as long as they
    /// are listed. The list can change from frame to frame; a shown tab
    /// whose index is gone closes.
    fn tabs(&self) -> Vec<String> {
        Vec::new()
    }

    /// Tab `tab`'s contents, below its title, while it is shown.
    fn tab(&mut self, _tab: usize, _ui: &mut egui::Ui, _workbench: &mut Workbench<'_>) {}

    /// The left sidebar beside tab `tab`, under the workbench's toolbar,
    /// while the tab is shown.
    fn sidebar(&mut self, _tab: usize, _ui: &mut egui::Ui, _workbench: &mut Workbench<'_>) {}

    /// Another dataset is shown, or none: before its tabs are drawn.
    fn dataset_shown(&mut self, _workbench: &mut Workbench<'_>) {}

    /// Its own windows and dialogs, drawn after the workbench's.
    fn windows(&mut self, _ctx: &egui::Context, _workbench: &mut Workbench<'_>) {}
}

/// Reads one column of a table's rows, from any thread: the values a link
/// cell's column has in other rows.
#[derive(Clone)]
pub struct ColumnReader {
    index: Arc<super::table_rows::TableRows>,
    column: usize,
    workspace: std::path::PathBuf,
    revision: Arc<Revision>,
    // Keeps a portable dataset's extracted files while reads may run.
    _project: Option<Arc<crate::project::ProjectWorkspace>>,
}

impl ColumnReader {
    pub(super) fn new(
        index: Arc<super::table_rows::TableRows>,
        column: usize,
        workspace: std::path::PathBuf,
        revision: Arc<Revision>,
        project: Option<Arc<crate::project::ProjectWorkspace>>,
    ) -> Self {
        Self {
            index,
            column,
            workspace,
            revision,
            _project: project,
        }
    }

    /// How many rows the table has.
    pub fn row_count(&self) -> usize {
        self.index.row_count()
    }

    /// The column's values, as the table shows them, in `rows` (cut to the
    /// table's rows).
    pub fn read(&self, rows: std::ops::Range<usize>) -> anyhow::Result<Vec<String>> {
        let rows = rows.start.min(self.row_count())..rows.end.min(self.row_count());
        let read = self.index.read(
            &self.workspace,
            &self.revision,
            rows,
            self.column..self.column + 1,
            &[],
        )?;
        Ok(read
            .into_iter()
            .map(|row| row.cells.into_iter().next().unwrap_or_default())
            .collect())
    }
}

/// A click on a cell of one of an app's link columns
/// ([`Workbench::set_link_columns`]).
#[derive(Clone)]
pub struct CellLink {
    /// The column and the value clicked, as the table shows it.
    pub column: String,
    pub value: String,
    /// The row clicked, counted from 0 in the table as shown.
    pub row: usize,
    /// The saved view's name, if the table was one.
    pub view: String,
    /// The column's values in the table's other rows.
    pub reader: ColumnReader,
}

impl CellLink {
    pub(super) fn new(
        column: String,
        value: String,
        row: usize,
        view: String,
        reader: ColumnReader,
    ) -> Self {
        Self {
            column,
            value,
            row,
            view,
            reader,
        }
    }
}

/// Reads a table's columns, from any thread.
#[derive(Clone)]
pub struct TableReader {
    columns: Vec<String>,
    reader: ColumnReader,
}

impl TableReader {
    pub(super) fn new(columns: Vec<String>, reader: ColumnReader) -> Self {
        Self { columns, reader }
    }

    /// The table's columns, in order.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// How many rows the table has.
    pub fn row_count(&self) -> usize {
        self.reader.row_count()
    }

    /// The values of `column`, as the table shows them, in `rows` (cut to
    /// the table's rows); none if the table has no such column.
    pub fn read(
        &self,
        column: &str,
        rows: std::ops::Range<usize>,
    ) -> anyhow::Result<Option<Vec<String>>> {
        let Some(index) = self.columns.iter().position(|name| name == column) else {
            return Ok(None);
        };
        let reader = ColumnReader {
            column: index,
            ..self.reader.clone()
        };
        reader.read(rows).map(Some)
    }
}

/// A row action ([`Workbench::set_row_actions`]) chosen on a cell.
#[derive(Clone)]
pub struct RowAction {
    /// Which of the actions, counted from 0.
    pub action: usize,
    /// The row, counted from 0 in the table as shown, and the column.
    pub row: usize,
    pub column: String,
    pub table: TableReader,
}

/// What an app can see and do in the workbench.
pub struct Workbench<'a> {
    desktop: &'a mut Desktop,
    ctx: &'a egui::Context,
}

impl<'a> Workbench<'a> {
    pub(super) fn new(desktop: &'a mut Desktop, ctx: &'a egui::Context) -> Self {
        Self { desktop, ctx }
    }

    /// The running app.
    pub fn app(&self) -> &AppIdentity {
        crate::app()
    }

    /// Whether the workbench is busy with a job, such as opening or saving
    /// a dataset; it then takes no new one.
    pub fn busy(&self) -> bool {
        self.desktop.job.is_some()
    }

    /// The open dataset's document (its views and info), if one is open.
    pub fn document(&self) -> Option<&Document> {
        self.desktop.open.document.as_ref()
    }

    /// The open dataset's sources and readings, if one is open.
    pub fn revision(&self) -> Option<&Revision> {
        self.desktop.open.revision.as_deref()
    }

    /// The file the open dataset was opened from or last saved to; none
    /// when no dataset is open or it was never saved.
    pub fn dataset_path(&self) -> Option<std::path::PathBuf> {
        crate::project::dataset_file(&self.desktop.open.document.as_ref()?.workspace)
    }

    /// Show the cells of these columns that hold a value as links, in any
    /// table: clicking one queues a [`CellLink`] for [`take_cell_links`].
    /// Replaces the columns set before.
    ///
    /// [`take_cell_links`]: Self::take_cell_links
    pub fn set_link_columns(&mut self, columns: std::collections::BTreeSet<String>) {
        self.desktop.link_columns = columns;
    }

    /// The link cells clicked since the last call.
    pub fn take_cell_links(&mut self) -> Vec<CellLink> {
        std::mem::take(&mut self.desktop.cell_links)
    }

    /// Say what columns hold, by name, such as the questions they answer. The
    /// tables' sidebar then offers to show it in a row under the columns'
    /// names, with a checkbox of this label. None offers nothing.
    pub fn set_column_notes(
        &mut self,
        notes: Option<(String, std::collections::BTreeMap<String, String>)>,
    ) {
        self.desktop.column_notes = notes;
    }

    /// Put these items in the right-click menu of every table cell: choosing
    /// one queues a [`RowAction`] for [`take_row_actions`]. Replaces those
    /// set before; none for no menu.
    ///
    /// [`take_row_actions`]: Self::take_row_actions
    pub fn set_row_actions(&mut self, actions: Vec<String>) {
        self.desktop.row_actions = actions;
    }

    /// The row actions chosen since the last call.
    pub fn take_row_actions(&mut self) -> Vec<RowAction> {
        std::mem::take(&mut self.desktop.chosen_actions)
    }

    /// The table being shown, while there are row actions.
    pub fn shown_table(&self) -> Option<TableReader> {
        self.desktop.shown_table.clone()
    }

    /// Whether the open dataset has changes not saved to its file, or was
    /// never saved.
    pub fn has_unsaved_changes(&self) -> bool {
        self.desktop.has_unsaved_changes()
    }

    /// Open the dataset file at `path` beside the datasets open. If it is
    /// open, read it again in its place and show it, after asking what to do
    /// with unsaved changes in it. Nothing happens while the workbench is
    /// busy.
    pub fn open_dataset(&mut self, path: &Path) {
        if self.busy() {
            return;
        }
        self.desktop.open_dataset_file(self.ctx, path, true);
    }

    /// Show the open dataset with this [`Document::workspace`]; several can
    /// be open. Returns whether it is shown: not if it was closed, or while
    /// the workbench is busy.
    pub fn show_dataset(&mut self, workspace: &Path) -> bool {
        let is_it = |dataset: &super::DatasetState| {
            let document = dataset.document.as_ref();
            document.is_some_and(|document| document.workspace == workspace)
        };
        let at = self.desktop.datasets().position(is_it);
        if let Some(at) = at {
            self.desktop.show_dataset(at);
        }
        is_it(&self.desktop.open)
    }

    /// Open the import screen with the CSV or Excel file at `path` read, as
    /// **Dataset → Import CSV or Excel…** does once a file is chosen.
    /// Nothing happens while the workbench is busy.
    pub fn import_file(&mut self, path: &Path) {
        if self.busy() {
            return;
        }
        self.desktop.import_form.path = path.display().to_string();
        self.desktop.dataset_dialog = Some(DatasetDialog::Import);
        self.desktop.read_import_file(self.ctx, None, false);
    }

    /// Show the app's tab `tab`, one of [`Extension::tabs`].
    pub fn show_tab(&mut self, tab: usize) {
        self.desktop.projects.shown = false;
        self.desktop.open.tab = Tab::Extension(tab);
    }

    /// Say `text` in the status bar.
    pub fn set_status(&mut self, text: impl Into<String>) {
        self.desktop.status = text.into();
        self.desktop.error = false;
    }

    /// Say what went wrong in the status bar, as the workbench does.
    pub fn show_error(&mut self, error: anyhow::Error) {
        self.desktop.show_error(error);
    }
}

impl Desktop {
    /// Run `act` with the app's extension and a [`Workbench`] on this
    /// desktop; nothing without one.
    pub(super) fn with_extension(
        &mut self,
        ctx: &egui::Context,
        act: impl FnOnce(&mut dyn Extension, &mut Workbench<'_>),
    ) {
        // Taken out while it runs, so the workbench can be lent to it.
        let Some(mut extension) = self.extension.take() else {
            return;
        };
        act(extension.as_mut(), &mut Workbench::new(self, ctx));
        self.extension = Some(extension);
    }

    /// The app's tab titles.
    pub(super) fn extension_tabs(&self) -> Vec<String> {
        self.extension
            .as_ref()
            .map(|extension| extension.tabs())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::ViewDisplay;
    use std::{cell::RefCell, rc::Rc};

    /// Records the hooks called, and lists `tabs` tabs.
    struct Recorder {
        calls: Calls,
        tabs: Rc<RefCell<usize>>,
    }

    impl Extension for Recorder {
        fn menus(&mut self, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
            ui.menu_button("Server", |_| {});
            self.calls
                .borrow_mut()
                .push(format!("menus {}", workbench.app().name));
        }
        fn tabs(&self) -> Vec<String> {
            (0..*self.tabs.borrow())
                .map(|n| format!("Tab {n}"))
                .collect()
        }
        fn tab(&mut self, tab: usize, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
            ui.label("contents");
            self.calls.borrow_mut().push(format!("tab {tab}"));
            workbench.set_status(format!("Shown tab {tab}"));
        }
        fn windows(&mut self, _ctx: &egui::Context, workbench: &mut Workbench<'_>) {
            let open = workbench.revision().is_some();
            self.calls.borrow_mut().push(format!("windows {open}"));
        }
    }

    /// The hooks called so far.
    type Calls = Rc<RefCell<Vec<String>>>;

    fn recorded() -> (Desktop, Calls, Rc<RefCell<usize>>) {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let tabs = Rc::new(RefCell::new(2));
        let app = Desktop {
            extension: Some(Box::new(Recorder {
                calls: Rc::clone(&calls),
                tabs: Rc::clone(&tabs),
            })),
            ..Desktop::default()
        };
        (app, calls, tabs)
    }

    /// One frame of the menu bar, tab bar, central view and windows.
    fn frame(app: &mut Desktop, ctx: &egui::Context) {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            app.menu_bar(ctx, false);
            egui::TopBottomPanel::top("tabs").show(ctx, |ui| app.view_tabs(ui));
            app.central_view(ctx, false, ViewDisplay::Nothing);
            app.with_extension(ctx, |extension, workbench| {
                extension.windows(ctx, workbench)
            });
        });
    }

    #[test]
    fn an_apps_menus_tabs_and_windows_are_shown_each_frame() {
        let (mut app, calls, tabs) = recorded();
        let ctx = egui::Context::default();
        frame(&mut app, &ctx);
        // Without its tab shown, the welcome screen.
        assert_eq!(*calls.borrow(), ["menus Sensor Workbench", "windows false"]);
        calls.borrow_mut().clear();

        Workbench::new(&mut app, &ctx).show_tab(1);
        frame(&mut app, &ctx);
        assert_eq!(
            *calls.borrow(),
            ["menus Sensor Workbench", "tab 1", "windows false"]
        );
        assert_eq!(app.status, "Shown tab 1");
        assert_eq!(app.extension_tabs(), ["Tab 0", "Tab 1"]);
        assert!(app.extension.is_some(), "the extension is put back");

        // A shown tab that is no longer listed closes.
        *tabs.borrow_mut() = 1;
        calls.borrow_mut().clear();
        frame(&mut app, &ctx);
        assert!(app.open.tab == Tab::Empty);
        assert!(!calls.borrow().iter().any(|call| call.starts_with("tab")));
    }

    #[test]
    fn an_app_opens_datasets_and_files_through_the_workbench() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let (document, revision) = crate::demo::open(temp.path())?;
        let path = temp.path().join("demo.swb");
        crate::project::save(&path, &document, &revision)?;

        let (mut app, ..) = recorded();
        let ctx = egui::Context::default();
        let mut workbench = Workbench::new(&mut app, &ctx);
        assert!(workbench.document().is_none() && !workbench.busy());
        workbench.open_dataset(&path);
        assert!(workbench.busy());
        // A second job waits for the first.
        workbench.import_file(Path::new("elsewhere.csv"));
        assert!(app.dataset_dialog.is_none());
        while app.job.is_some() {
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.poll();
        }
        let workbench = Workbench::new(&mut app, &ctx);
        assert_eq!(
            workbench.revision().map(|revision| revision.sources.len()),
            Some(revision.sources.len())
        );
        assert!(workbench.document().is_some());

        let csv = crate::demo::import_file(temp.path(), "households.csv")?;
        Workbench::new(&mut app, &ctx).import_file(&csv);
        assert!(app.dataset_dialog == Some(DatasetDialog::Import));
        assert_eq!(app.import_form.path, csv.display().to_string());
        while app.job.is_some() {
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.poll();
        }
        assert!(app.import_form.plan.is_some(), "the file was read");

        Workbench::new(&mut app, &ctx).show_error(anyhow::anyhow!("No server"));
        assert!(app.error && app.status == "No server");
        Ok(())
    }

    #[test]
    fn sensor_workbench_is_the_default_app() {
        let app = App::sensor_workbench();
        assert_eq!(app.identity, AppIdentity::SENSOR_WORKBENCH);
        assert!(app.extension.is_none());
        assert!(super::super::window_icon(app.icon_png).is_some());
        let words = super::super::AppWords::default();
        assert_eq!(words.welcome, app.welcome);
        assert_eq!(words.tagline, app.tagline);
    }
}
