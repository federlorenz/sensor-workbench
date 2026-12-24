//! SWBench's own menu, tabs and windows, on the library's: the
//! **Server** tab signs in to ODK Central and opens its forms, and **ODK →
//! Open export…** opens an export downloaded before. Either way the form and
//! its submissions are saved as a dataset that opens in the workbench.
mod edit;
mod form_view;
mod media_store;
mod open_export;
mod passphrase;
mod player;
mod refresh;
mod server;
mod viewer;

use edit::{AddWindow, EditWindow, Shown};
use eframe::egui;
use form_view::FormView;
use media_store::{Goal, MediaDownload, RemoveFromDataset, Rows, StoreWindow};
use open_export::OpenExport;
use refresh::{Holds, Refresh};
use sensor_workbench::{
    desktop::{App, Extension, NewDataset, Workbench},
    project, AppIdentity,
};
use server::ServerTab;
use swbench::{
    central::Session,
    dataset::{Origin, Source},
    edits::Place,
    media::MediaStore,
};
use viewer::Viewer;

/// The apps SWBench takes the place of, the latest first: itself under its
/// earlier name, then Sensor Workbench and ODK Workbench.
const REPLACED: [AppIdentity; 3] = [
    AppIdentity {
        name: "WBench",
        slug: "wbench",
        replaces: &[],
    },
    AppIdentity::SENSOR_WORKBENCH,
    AppIdentity {
        name: "ODK Workbench",
        slug: "odk-workbench",
        replaces: &[],
    },
];

/// Who the app is: its name, folders and environment variables.
pub const IDENTITY: AppIdentity = AppIdentity {
    name: "SWBench",
    slug: "swbench",
    replaces: &REPLACED,
};

pub fn app() -> App {
    App {
        identity: IDENTITY,
        tagline: "Sensor logs and ODK forms, in tables, plots and figures.",
        welcome: "Sensor logs and ODK forms, in tables, plots and figures.",
        extension: Some(Box::new(Odk::default())),
        ..App::sensor_workbench()
    }
}

/// The tabs it adds. The Server tab shows once ODK's server is used, and the
/// Form tab with a form's dataset.
#[derive(Clone, Copy, PartialEq)]
enum OdkTab {
    Server,
    Form,
}

/// The Server tab's place, whenever it shows.
const SERVER_TAB: usize = 0;

#[derive(Default)]
struct Odk {
    server: ServerTab,
    open: Option<OpenExport>,
    refresh: Option<Refresh>,
    viewer: Option<Viewer>,
    media_download: Option<MediaDownload>,
    store_window: Option<StoreWindow>,
    remove_media: Option<RemoveFromDataset>,
    edit: Option<EditWindow>,
    add: Option<AddWindow>,
    /// The dataset being changed in `edit` or `add`, by its workspace.
    changing: Option<std::path::PathBuf>,
    /// The dataset and revision whose media columns are the workbench's
    /// links.
    links_for: Option<(std::path::PathBuf, String)>,
    /// The open dataset's form, for the Form tab; none without a form.
    form: Option<FormView>,
}

/// Where media files are kept on this computer.
fn media_store() -> MediaStore {
    let folder = IDENTITY
        .kept_in("media")
        .unwrap_or_else(|| std::env::temp_dir().join(IDENTITY.slug).join("media"));
    MediaStore::new(folder)
}

impl Odk {
    fn shown_tabs(&self) -> Vec<OdkTab> {
        let mut tabs = Vec::new();
        if self.server.is_used() {
            tabs.push(OdkTab::Server);
        }
        if self.form.is_some() {
            tabs.push(OdkTab::Form);
        }
        tabs
    }

    fn show_server(&mut self, workbench: &mut Workbench<'_>) {
        self.server.use_it();
        workbench.show_tab(SERVER_TAB);
    }

    /// The open dataset's place on its server, with a session that may
    /// change it.
    fn place_to_change(&self, workbench: &Workbench<'_>) -> Option<(Session, Place, bool)> {
        let (url, project, holds) = refresh::server_origin(workbench)?;
        let session = self.server.session_to_change(&url)?;
        let (name, list) = match holds {
            Holds::Form(form) => (form, false),
            Holds::List(list) => (list, true),
        };
        Some((session, Place { project, name }, list))
    }

    /// Offer changes in the tables' right-click menu, and open the window
    /// for a row chosen there.
    fn row_actions(&mut self, workbench: &mut Workbench<'_>) {
        let place = self.place_to_change(workbench);
        workbench.set_row_actions(match place {
            Some(_) => vec!["Change on the server…".into()],
            None => Vec::new(),
        });
        let chosen = workbench.take_row_actions().pop();
        if let (Some(row), Some((session, place, list)), None) = (chosen, place, &self.edit) {
            self.edit = Some(EditWindow::change(
                session,
                place,
                list,
                row.table,
                Some((row.row, row.column)),
            ));
        }
    }

    fn change_menu(&mut self, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
        let from_server = refresh::server_origin(workbench).is_some();
        let place = self.place_to_change(workbench);
        let why_not = if from_server {
            "Sign in to the dataset's server, and tick Allow changes in the Server tab"
        } else {
            "For a dataset opened from a server"
        };
        let idle = self.edit.is_none() && self.add.is_none() && !workbench.busy();
        let table = workbench.shown_table();
        if ui
            .add_enabled(
                place.is_some() && idle && table.is_some(),
                egui::Button::new("Change these rows on the server…"),
            )
            .on_hover_text(
                "Review, comment on, edit or delete every row of the table shown. For one row, \
                 right-click it",
            )
            .on_disabled_hover_text(if place.is_some() {
                "Show a table first"
            } else {
                why_not
            })
            .clicked()
        {
            if let (Some((session, place, list)), Some(table)) = (place.clone(), table) {
                self.edit = Some(EditWindow::change(session, place, list, table, None));
            }
            ui.close_menu();
        }
        let is_list = place.as_ref().is_some_and(|(_, _, list)| *list);
        if is_list
            && ui
                .add_enabled(idle, egui::Button::new("Add entities…"))
                .on_hover_text("Add an entity to the list, or many from a CSV file")
                .clicked()
        {
            if let Some((session, place, _)) = place.clone() {
                self.add = Some(AddWindow::new(session, place));
            }
            ui.close_menu();
        }
        if ui
            .add_enabled(
                place.is_some() && idle,
                egui::Button::new("Restore deleted…"),
            )
            .on_hover_text("What was deleted on the server in the last 30 days, to put back")
            .on_disabled_hover_text(why_not)
            .clicked()
        {
            if let Some((session, place, list)) = place {
                self.edit = Some(EditWindow::restore(session, place, list));
            }
            ui.close_menu();
        }
    }

    /// Show the open dataset's media columns as links.
    /// Get the open dataset's media to `goal`; `quiet` shows a window only
    /// if that adds files or fails.
    fn start_media(&mut self, workbench: &mut Workbench<'_>, goal: Goal, quiet: bool) {
        let (Some(document), Some(revision)) = (workbench.document(), workbench.revision()) else {
            return;
        };
        let Some(origin) = Origin::of(document).filter(|origin| !origin.media.is_empty()) else {
            return;
        };
        let rows = Rows {
            workspace: document.workspace.clone(),
            revision: std::sync::Arc::new(revision.clone()),
            dataset: workbench.dataset_path(),
        };
        let session = match &origin.source {
            Source::Server { url, .. } | Source::Entities { url, .. } => {
                self.server.session_for(url)
            }
            Source::Files { .. } => None,
        };
        match MediaDownload::start(origin, media_store(), session, goal, rows) {
            Ok(download) if quiet => self.media_download = Some(download.quietly()),
            Ok(download) => self.media_download = Some(download),
            Err(error) => {
                if let Some(needs) = error.downcast_ref::<swbench::media::NeedsSignIn>() {
                    self.server
                        .ask_to_sign_in(&needs.url, "download the open dataset's media");
                    workbench.show_tab(SERVER_TAB);
                } else {
                    workbench.show_error(error);
                }
            }
        }
    }

    fn update_links(&mut self, workbench: &mut Workbench<'_>) {
        let revision = workbench
            .document()
            .zip(workbench.revision())
            .map(|(document, revision)| (document.workspace.clone(), revision.id.clone()));
        if revision == self.links_for {
            return;
        }
        let columns = workbench
            .document()
            .and_then(Origin::of)
            .map(|origin| origin.media.into_keys().collect())
            .unwrap_or_default();
        workbench.set_link_columns(columns);
        self.links_for = revision;
        let origin = workbench.document().and_then(Origin::of);
        workbench.set_column_notes(
            origin
                .as_ref()
                .filter(|origin| !origin.questions.is_empty())
                .map(|origin| ("Show questions".to_owned(), origin.questions.clone())),
        );
        self.form = origin
            .filter(|origin| !matches!(origin.source, Source::Entities { .. }))
            .map(|origin| {
                let session = self.form_session(&origin);
                FormView::new(origin, workbench.dataset_path(), session)
            });
    }

    /// The session on the server `origin` says, if signed in to it.
    fn form_session(&self, origin: &Origin) -> Option<Session> {
        match &origin.source {
            Source::Server { url, .. } => self.server.session_for(url),
            _ => None,
        }
    }

    /// Open the clicked media cells in the viewer.
    fn open_links(&mut self, workbench: &mut Workbench<'_>) {
        for link in workbench.take_cell_links() {
            let (Some(document), Some(revision)) = (workbench.document(), workbench.revision())
            else {
                continue;
            };
            let Some(origin) = Origin::of(document) else {
                continue;
            };
            let Some(&kind) = origin.media.get(&link.column) else {
                continue;
            };
            match &mut self.viewer {
                Some(viewer) if viewer.shows(&link, &document.workspace) => viewer.go_to(link),
                _ => {
                    self.viewer = Some(Viewer::new(
                        link,
                        kind,
                        origin,
                        media_store(),
                        document.workspace.clone(),
                        std::sync::Arc::new(revision.clone()),
                        workbench.dataset_path(),
                    ))
                }
            }
        }
    }
}

impl Extension for Odk {
    fn menus(&mut self, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
        // Out of the way of those who don't use ODK: making a dataset from a
        // server or an export brings it.
        let of_odk = workbench.document().and_then(Origin::of).is_some();
        if !of_odk && !self.server.is_used() {
            return;
        }
        ui.menu_button("ODK", |ui| {
            if ui
                .button("Server")
                .on_hover_text("Sign in to ODK Central, and open its forms and entity lists")
                .clicked()
            {
                self.show_server(workbench);
                ui.close_menu();
            }
            if ui
                .button("Open export…")
                .on_hover_text("A form's export ZIP and its definition, as a dataset")
                .clicked()
            {
                self.open.get_or_insert_with(OpenExport::default);
                ui.close_menu();
            }
            let from_odk = workbench
                .document()
                .and_then(swbench::dataset::Origin::of)
                .is_some_and(|origin| !matches!(origin.source, Source::Entities { .. }));
            if ui
                .add_enabled(
                    from_odk && self.open.is_none() && !workbench.busy(),
                    egui::Button::new("Update from export…"),
                )
                .on_hover_text(
                    "Rebuild this dataset from a newer export of its form, under its views",
                )
                .on_disabled_hover_text("For a dataset made from an ODK form's submissions")
                .clicked()
            {
                match OpenExport::update(workbench) {
                    Ok(window) => self.open = Some(window),
                    Err(error) => workbench.show_error(error),
                }
                ui.close_menu();
            }
            ui.separator();
            let origin = refresh::server_origin(workbench);
            let hover = match &origin {
                Some((url, _, Holds::Form(name) | Holds::List(name))) => format!(
                    "Download {name} from {url} again, and rebuild this dataset with it under \
                     its views"
                ),
                None => "For a dataset opened from a server".into(),
            };
            if ui
                .add_enabled(
                    origin.is_some() && self.refresh.is_none() && !workbench.busy(),
                    egui::Button::new("Refresh from server"),
                )
                .on_hover_text(hover)
                .on_disabled_hover_text("For a dataset opened from a server")
                .clicked()
            {
                self.refresh = Refresh::start(workbench, &mut self.server);
                ui.close_menu();
            }
            ui.separator();
            self.change_menu(ui, workbench);
            ui.separator();
            let origin = workbench.document().and_then(Origin::of);
            let has_media = origin
                .as_ref()
                .is_some_and(|origin| !origin.media.is_empty());
            if ui
                .add_enabled(
                    has_media && self.media_download.is_none(),
                    egui::Button::new("Download all media"),
                )
                .on_hover_text(
                    "Keep every photo, recording and file of this dataset's form on this \
                     computer, to show them without signing in",
                )
                .on_disabled_hover_text("For an ODK dataset with media questions")
                .clicked()
            {
                self.start_media(workbench, Goal::Computer, false);
                ui.close_menu();
            }
            let dataset = workbench.dataset_path();
            let kept = dataset
                .as_deref()
                .filter(|_| has_media)
                .and_then(|path| project::files(path, swbench::dataset::APP).ok())
                .map_or(0, |files| files.len());
            let idle = self.media_download.is_none() && self.remove_media.is_none();
            if ui
                .add_enabled(
                    has_media && dataset.is_some() && idle,
                    egui::Button::new(if kept > 0 {
                        format!("Keep media in the dataset ({kept} kept)")
                    } else {
                        "Keep media in the dataset".to_owned()
                    }),
                )
                .on_hover_text(
                    "Put every photo, recording and file inside the dataset's file, so whoever                      it is sent to can see them; a refresh adds new ones",
                )
                .on_disabled_hover_text("For a saved ODK dataset with media questions")
                .clicked()
            {
                if let Some(path) = dataset.clone() {
                    self.start_media(workbench, Goal::Dataset(path), false);
                }
                ui.close_menu();
            }
            if ui
                .add_enabled(
                    kept > 0 && idle,
                    egui::Button::new("Remove media from the dataset…"),
                )
                .on_hover_text("Make the dataset's file small again; the files' names stay")
                .on_disabled_hover_text("For a dataset that keeps its media in it")
                .clicked()
            {
                if let Some(path) = dataset.clone() {
                    self.remove_media = Some(RemoveFromDataset::new(path, kept));
                }
                ui.close_menu();
            }
            if ui
                .add_enabled(has_media && idle, egui::Button::new("Save media folder…"))
                .on_hover_text("Copy every photo, recording and file into a folder")
                .on_disabled_hover_text("For an ODK dataset with media questions")
                .clicked()
            {
                ui.close_menu();
                if let Some(folder) = rfd::FileDialog::new()
                    .set_title("Save the media files in")
                    .pick_folder()
                {
                    self.start_media(workbench, Goal::Folder(folder), false);
                }
            }
            if ui
                .button("Kept on this computer…")
                .on_hover_text("How much media and downloaded data is kept here, and removing it")
                .clicked()
            {
                self.store_window = Some(StoreWindow::new(media_store()));
                ui.close_menu();
            }
        });
    }

    fn tabs(&self) -> Vec<String> {
        self.shown_tabs()
            .into_iter()
            .map(|tab| match tab {
                OdkTab::Server => "Server".into(),
                OdkTab::Form => "Form".into(),
            })
            .collect()
    }

    fn new_datasets(&self) -> Vec<NewDataset> {
        vec![
            NewDataset {
                title: "ODK form or entity list",
                about: "From an ODK Central server: a form's submissions, or a list's entities.",
            },
            NewDataset {
                title: "ODK export…",
                about: "From an export ZIP downloaded from ODK Central, and its form.",
            },
        ]
    }

    fn new_dataset(&mut self, way: usize, workbench: &mut Workbench<'_>) {
        if way == 0 {
            self.show_server(workbench);
        } else {
            self.open.get_or_insert_with(OpenExport::default);
        }
    }

    fn tab(&mut self, tab: usize, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
        if self.shown_tabs().get(tab) == Some(&OdkTab::Server) {
            self.server.show(ui, workbench);
            return;
        }
        let origin = workbench.document().and_then(Origin::of);
        let session = origin.and_then(|origin| self.form_session(&origin));
        if let Some(form) = &mut self.form {
            form.retry(session);
            form.show(ui);
        }
    }

    fn sidebar(&mut self, tab: usize, ui: &mut egui::Ui, _workbench: &mut Workbench<'_>) {
        let is_form = self.shown_tabs().get(tab) == Some(&OdkTab::Form);
        if let Some(form) = self.form.as_mut().filter(|_| is_form) {
            form.sidebar(ui);
        }
    }

    fn dataset_shown(&mut self, workbench: &mut Workbench<'_>) {
        self.update_links(workbench);
    }

    fn windows(&mut self, ctx: &egui::Context, workbench: &mut Workbench<'_>) {
        // A download finishes while the tab is hidden too.
        if let Some(window) = self.server.poll(ctx) {
            self.open = Some(window);
        }
        if let Some(open) = &mut self.open {
            if !open.show(ctx, workbench) {
                self.open = None;
            }
        }
        self.update_links(workbench);
        self.open_links(workbench);
        self.row_actions(workbench);
        if self.edit.is_none() && self.add.is_none() {
            self.changing = None;
        } else if self.changing.is_none() {
            self.changing = workbench
                .document()
                .map(|document| document.workspace.clone());
        }
        let mut shown = Shown::Open;
        if let Some(edit) = &mut self.edit {
            shown = edit.show(ctx);
            if !matches!(shown, Shown::Open) {
                self.edit = None;
            }
        }
        if let Some(add) = &mut self.add {
            shown = add.show(ctx);
            if !matches!(shown, Shown::Open) {
                self.add = None;
            }
        }
        if matches!(shown, Shown::Refresh) && self.refresh.is_none() && !workbench.busy() {
            // The dataset changed, which may no longer be the one shown.
            let changed = self.changing.take();
            if changed.is_some_and(|workspace| workbench.show_dataset(&workspace)) {
                self.refresh = Refresh::start(workbench, &mut self.server);
            }
        }
        if let Some(viewer) = &mut self.viewer {
            let session = match &viewer.origin().source {
                Source::Server { url, .. } | Source::Entities { url, .. } => {
                    self.server.session_for(url)
                }
                Source::Files { .. } => None,
            };
            let (open, request) = viewer.show(ctx, session);
            if !open {
                self.viewer = None;
            }
            if let Some(viewer::Request::SignIn(url)) = request {
                self.server
                    .ask_to_sign_in(&url, "show the open dataset's media");
                workbench.show_tab(SERVER_TAB);
            }
        }
        if let Some(download) = &mut self.media_download {
            if !download.show(ctx) {
                self.media_download = None;
            }
        }
        if let Some(window) = &mut self.store_window {
            if !window.show(ctx) {
                self.store_window = None;
            }
        }
        if let Some(window) = &mut self.remove_media {
            if !window.show(ctx) {
                self.remove_media = None;
            }
        }
        if let Some(refresh) = &mut self.refresh {
            if !refresh.show(ctx, workbench) {
                let refreshed = refresh.refreshed();
                self.refresh = None;
                // A dataset that keeps its media gets the new ones too.
                let keeps_media = workbench.dataset_path().is_some_and(|path| {
                    project::files(&path, swbench::dataset::APP)
                        .is_ok_and(|files| !files.is_empty())
                });
                if refreshed && keeps_media && self.media_download.is_none() {
                    if let Some(path) = workbench.dataset_path() {
                        self.start_media(workbench, Goal::Dataset(path), true);
                    }
                }
            }
        }
    }
}
