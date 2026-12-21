//! ODK Workbench's own menu, tab and windows, on Sensor Workbench's: the
//! **Server** tab signs in to ODK Central and opens its forms, and **ODK →
//! Open export…** opens an export downloaded before. Either way the form and
//! its submissions are saved as a dataset that opens in the workbench.
mod open_export;
mod server;

use eframe::egui;
use open_export::OpenExport;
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
    }
}
