//! **ODK → Refresh from server**: download the open dataset's form again
//! and rebuild the dataset's file under its views, then open it again.
use super::server::ServerTab;
use anyhow::{Context, Result};
use eframe::egui;
use odk_workbench::{
    central::ExportQuery,
    dataset::{self, Origin, Refreshed, Source},
};
use sensor_workbench::{desktop::Workbench, ingest::ScanCancellation};
use std::{path::PathBuf, sync::mpsc, time::Duration};

/// A refresh running in the background.
pub struct Refresh {
    path: PathBuf,
    what: String,
    done: mpsc::Receiver<Result<Refreshed>>,
    /// What it did, said once the dataset has opened again.
    reopening: Option<String>,
}

/// The open dataset's server and form, if it came from one.
pub fn server_origin(workbench: &Workbench<'_>) -> Option<(String, u64, String)> {
    match Origin::of(workbench.document()?)?.source {
        Source::Server { url, project, form } => Some((url, project, form)),
        Source::Files => None,
    }
}

impl Refresh {
    /// Start refreshing the open dataset, or say why it can't be.
    pub fn start(workbench: &mut Workbench<'_>, server: &mut ServerTab) -> Option<Self> {
        let started = (|| -> Result<Option<Self>> {
            let (url, project, form) = server_origin(workbench)
                .context("This dataset didn't come from a server, so it can't be refreshed")?;
            let path = workbench
                .dataset_path()
                .context("Save the dataset first: a refresh rebuilds its file")?;
            anyhow::ensure!(
                !workbench.has_unsaved_changes(),
                "Save your changes first: a refresh rebuilds the dataset's file from what is saved"
            );
            let Some(session) = server.session_for(&url) else {
                server.ask_to_sign_in(&url);
                workbench.show_tab(super::SERVER_TAB);
                return Ok(None);
            };
            let document = workbench.document().context("No dataset is open")?.clone();
            let (send, done) = mpsc::channel();
            let target = path.clone();
            std::thread::spawn(move || {
                let refreshed = session
                    .download(project, &form, &ExportQuery::default())
                    .and_then(|download| {
                        dataset::refresh(
                            &document,
                            &download.form,
                            &download.export,
                            &target,
                            &ScanCancellation::default(),
                        )
                    });
                let _ = send.send(refreshed);
            });
            let host = url.split_once("://").map_or(url.as_str(), |(_, host)| host);
            Ok(Some(Self {
                path,
                what: format!("Downloading the form and its submissions from {host}…"),
                done,
                reopening: None,
            }))
        })();
        match started {
            Ok(refresh) => refresh,
            Err(error) => {
                workbench.show_error(error);
                None
            }
        }
    }

    /// Block the workbench while it runs, since reopening the dataset would
    /// lose changes made meanwhile; returns whether it still runs.
    pub fn show(&mut self, ctx: &egui::Context, workbench: &mut Workbench<'_>) -> bool {
        // Opening says what it opened: say what the refresh did after.
        if let Some(summary) = &self.reopening {
            if workbench.busy() {
                ctx.request_repaint_after(Duration::from_millis(100));
                return true;
            }
            workbench.set_status(summary.clone());
            return false;
        }
        let finished = match self.done.try_recv() {
            Ok(refreshed) => Some(refreshed),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(anyhow::anyhow!("The refresh stopped unexpectedly")))
            }
        };
        match finished {
            None => {
                egui::Modal::new(egui::Id::new("odk_refresh")).show(ctx, |ui| {
                    ui.set_width(380.0);
                    ui.heading("Refreshing");
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(&self.what);
                    });
                    ui.weak("The dataset opens again when its file has been rebuilt.");
                });
                ctx.request_repaint_after(Duration::from_millis(100));
                true
            }
            Some(Ok(refreshed)) => {
                workbench.open_dataset(&self.path);
                self.reopening = Some(summary(&refreshed));
                ctx.request_repaint();
                true
            }
            Some(Err(error)) => {
                workbench.show_error(error.context("Could not refresh the dataset"));
                false
            }
        }
    }
}

/// What a refresh did, in a line for the status bar.
fn summary(refreshed: &Refreshed) -> String {
    let (before, now) = (refreshed.submissions_before, refreshed.submissions);
    let change = match now.cmp(&before) {
        std::cmp::Ordering::Greater => format!(" ({} new)", now - before),
        std::cmp::Ordering::Less => format!(" ({} fewer)", before - now),
        std::cmp::Ordering::Equal => String::new(),
    };
    let mut text = format!(
        "Refreshed: {now} submission{}{change}.",
        if now == 1 { "" } else { "s" }
    );
    if !refreshed.views_added.is_empty() {
        text.push_str(&format!(
            " New views: {}.",
            refreshed.views_added.join(", ")
        ));
    }
    if !refreshed.views_kept.is_empty() {
        text.push_str(&format!(
            " Kept as you changed them: {}.",
            refreshed.views_kept.join(", ")
        ));
    }
    if refreshed.info_kept {
        text.push_str(" Your dataset info was kept.");
    }
    text
}
