//! ODK Workbench's own menu, tab and windows, on Sensor Workbench's: the
//! **Server** tab signs in to ODK Central and opens its forms, and **ODK →
//! Open export…** opens an export downloaded before. Either way the form and
//! its submissions are saved as a dataset that opens in the workbench.
mod media_store;
mod open_export;
mod passphrase;
mod refresh;
mod server;
mod viewer;

use eframe::egui;
use media_store::{MediaDownload, StoreWindow};
use odk_workbench::{
    dataset::{Origin, Source},
    media::MediaStore,
};
use open_export::OpenExport;
use refresh::Refresh;
use sensor_workbench::{
    desktop::{App, Extension, Workbench},
    AppIdentity,
};
use server::ServerTab;
use viewer::Viewer;

/// Who the app is: its name, folders and environment variables.
const IDENTITY: AppIdentity = AppIdentity {
    name: "ODK Workbench",
    slug: "odk-workbench",
};

pub fn app() -> App {
    App {
        identity: IDENTITY,
        tagline: "Forms and submissions from ODK Central, in tables and plots.",
        welcome: "Sign in to a server in the Server tab, open an export from the ODK menu, \
                  or open a saved dataset.",
        extension: Some(Box::new(Odk::default())),
        ..App::sensor_workbench()
    }
}

/// The tab it adds.
const SERVER_TAB: usize = 0;

#[derive(Default)]
struct Odk {
    server: ServerTab,
    open: Option<OpenExport>,
    refresh: Option<Refresh>,
    viewer: Option<Viewer>,
    media_download: Option<MediaDownload>,
    store_window: Option<StoreWindow>,
    /// The revision whose media columns are the workbench's links.
    links_for: Option<String>,
    /// Whether the Server tab has been shown at start.
    started: bool,
}

/// Where media files are kept on this computer.
fn media_store() -> MediaStore {
    let folder = IDENTITY
        .data_folder()
        .unwrap_or_else(|| std::env::temp_dir().join(IDENTITY.slug));
    MediaStore::new(folder.join("media"))
}

impl Odk {
    /// Show the open dataset's media columns as links.
    fn update_links(&mut self, workbench: &mut Workbench<'_>) {
        let revision = workbench.revision().map(|revision| revision.id.clone());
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
                Some(viewer) if viewer.shows(&link) => viewer.go_to(link),
                _ => {
                    self.viewer = Some(Viewer::new(
                        link,
                        kind,
                        origin,
                        media_store(),
                        document.workspace.clone(),
                        std::sync::Arc::new(revision.clone()),
                    ))
                }
            }
        }
    }
}

impl Extension for Odk {
    fn menus(&mut self, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
        ui.menu_button("ODK", |ui| {
            if ui
                .button("Server")
                .on_hover_text("Sign in to ODK Central, and open its forms")
                .clicked()
            {
                workbench.show_tab(SERVER_TAB);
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
                .and_then(odk_workbench::dataset::Origin::of)
                .is_some();
            if ui
                .add_enabled(
                    from_odk && self.open.is_none() && !workbench.busy(),
                    egui::Button::new("Update from export…"),
                )
                .on_hover_text(
                    "Rebuild this dataset from a newer export of its form, under its views",
                )
                .on_disabled_hover_text("For a dataset made from an ODK export or server")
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
                Some((url, _, form)) => format!(
                    "Download {form} from {url} again, and rebuild this dataset with it under \
                     its views"
                ),
                None => "For a dataset opened from a server's form".into(),
            };
            if ui
                .add_enabled(
                    origin.is_some() && self.refresh.is_none() && !workbench.busy(),
                    egui::Button::new("Refresh from server"),
                )
                .on_hover_text(hover)
                .on_disabled_hover_text("For a dataset opened from a server's form")
                .clicked()
            {
                self.refresh = Refresh::start(workbench, &mut self.server);
                ui.close_menu();
            }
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
                if let Some(origin) = origin {
                    let session = match &origin.source {
                        Source::Server { url, .. } => self.server.session_for(url),
                        Source::Files { .. } => None,
                    };
                    match MediaDownload::start(origin, media_store(), session) {
                        Ok(download) => self.media_download = Some(download),
                        Err(error) => {
                            if let Some(needs) =
                                error.downcast_ref::<odk_workbench::media::NeedsSignIn>()
                            {
                                self.server.ask_to_sign_in(
                                    &needs.url,
                                    "download the open dataset's media",
                                );
                                workbench.show_tab(SERVER_TAB);
                            } else {
                                workbench.show_error(error);
                            }
                        }
                    }
                }
                ui.close_menu();
            }
            if ui
                .button("Media on this computer…")
                .on_hover_text("How much media is kept here, and removing it")
                .clicked()
            {
                self.store_window = Some(StoreWindow::new(media_store()));
                ui.close_menu();
            }
        });
    }

    fn tabs(&self) -> Vec<String> {
        vec!["Server".into()]
    }

    fn tab(&mut self, _tab: usize, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
        self.server.show(ui, workbench);
    }

    fn windows(&mut self, ctx: &egui::Context, workbench: &mut Workbench<'_>) {
        if !self.started {
            self.started = true;
            if workbench.document().is_none() {
                workbench.show_tab(SERVER_TAB);
            }
        }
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
        if let Some(viewer) = &mut self.viewer {
            let session = workbench
                .document()
                .and_then(Origin::of)
                .and_then(|origin| match origin.source {
                    Source::Server { url, .. } => self.server.session_for(&url),
                    Source::Files { .. } => None,
                });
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
        if let Some(refresh) = &mut self.refresh {
            if !refresh.show(ctx, workbench) {
                self.refresh = None;
            }
        }
    }
}
