//! ODK Workbench's own menu, tab and windows, on Sensor Workbench's: the
//! **Server** tab signs in to ODK Central and opens its forms, and **ODK →
//! Open export…** opens an export downloaded before. Either way the form and
//! its submissions are saved as a dataset that opens in the workbench.
mod open_export;
mod passphrase;
mod refresh;
mod server;

use eframe::egui;
use open_export::OpenExport;
use refresh::Refresh;
use sensor_workbench::{
    desktop::{App, Extension, Workbench},
    AppIdentity,
};
use server::ServerTab;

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
    /// Whether the Server tab has been shown at start.
    started: bool,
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
        if let Some(refresh) = &mut self.refresh {
            if !refresh.show(ctx, workbench) {
                self.refresh = None;
            }
        }
    }
}
