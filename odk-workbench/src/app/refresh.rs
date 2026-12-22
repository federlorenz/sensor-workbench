//! **ODK → Refresh from server**: download the open dataset's form again
//! (asking for its passphrases if it is encrypted) and rebuild the
//! dataset's file under its views, then open it again.
use super::{
    passphrase::{Answer, PassphrasePrompt},
    server::ServerTab,
};
use anyhow::{Context, Result};
use eframe::egui;
use odk_workbench::{
    central::{EncryptionKey, ExportQuery, Session},
    changes::Fetched,
    dataset::{self, Origin, Refreshed, Source},
};
use sensor_workbench::{desktop::Workbench, ingest::ScanCancellation, model::Document};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{mpsc, Arc},
    time::Duration,
};

/// What a server's dataset holds.
#[derive(Clone)]
pub enum Holds {
    /// A form's submissions, by its ID.
    Form(String),
    /// An entity list, by its name.
    List(String),
}

impl Holds {
    fn name(&self) -> &str {
        match self {
            Self::Form(name) | Self::List(name) => name,
        }
    }
}

/// A refresh under way.
pub struct Refresh {
    path: PathBuf,
    session: Session,
    project: u64,
    from: Holds,
    host: String,
    document: Document,
    stage: Stage,
}

enum Stage {
    /// Asking the server whether the form is encrypted.
    Checking(mpsc::Receiver<Result<Vec<EncryptionKey>>>),
    Asking(PassphrasePrompt),
    Running {
        done: mpsc::Receiver<Result<Refreshed>>,
        cancellation: Arc<ScanCancellation>,
    },
    /// What it did, said once the dataset has opened again.
    Reopening(String),
}

/// The open dataset's server and form or list, if it came from one.
pub fn server_origin(workbench: &Workbench<'_>) -> Option<(String, u64, Holds)> {
    match Origin::of(workbench.document()?)?.source {
        Source::Server { url, project, form } => Some((url, project, Holds::Form(form))),
        Source::Entities { url, project, list } => Some((url, project, Holds::List(list))),
        Source::Files { .. } => None,
    }
}

impl Refresh {
    /// Start refreshing the open dataset, or say why it can't be.
    pub fn start(workbench: &mut Workbench<'_>, server: &mut ServerTab) -> Option<Self> {
        let started = (|| -> Result<Option<Self>> {
            let (url, project, from) = server_origin(workbench)
                .context("This dataset didn't come from a server, so it can't be refreshed")?;
            let path = workbench
                .dataset_path()
                .context("Save the dataset first: a refresh rebuilds its file")?;
            anyhow::ensure!(
                !workbench.has_unsaved_changes(),
                "Save your changes first: a refresh rebuilds the dataset's file from what is saved"
            );
            let Some(session) = server.session_for(&url) else {
                server.ask_to_sign_in(&url, "refresh the open dataset");
                workbench.show_tab(super::SERVER_TAB);
                return Ok(None);
            };
            let document = workbench.document().context("No dataset is open")?.clone();
            let (send, keys) = mpsc::channel();
            let (checking, asked) = (session.clone(), from.clone());
            std::thread::spawn(move || {
                let _ = send.send(match asked {
                    Holds::Form(id) => checking.encryption_keys(project, &id),
                    // Entities are never encrypted.
                    Holds::List(_) => Ok(Vec::new()),
                });
            });
            let host = session.server().host().to_owned();
            Ok(Some(Self {
                path,
                session,
                project,
                from,
                host,
                document,
                stage: Stage::Checking(keys),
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

    fn run(&mut self, passphrases: BTreeMap<u64, String>) {
        let cancellation = Arc::new(ScanCancellation::default());
        let (send, done) = mpsc::channel();
        let (session, project, from) = (self.session.clone(), self.project, self.from.clone());
        let (document, target, stop) = (
            self.document.clone(),
            self.path.clone(),
            Arc::clone(&cancellation),
        );
        std::thread::spawn(move || {
            let form = match from {
                Holds::Form(form) => form,
                Holds::List(list) => {
                    let refreshed = session.entity_list(project, &list, &stop).and_then(|list| {
                        dataset::refresh_entities(&document, &list, &target, &stop)
                    });
                    let _ = send.send(refreshed);
                    return;
                }
            };
            let query = ExportQuery {
                passphrases,
                ..ExportQuery::default()
            };
            let refreshed = super::media_store()
                .downloads()
                .download(&session, project, &form, &query, &stop)
                .and_then(|(download, fetched)| {
                    drop(query);
                    let mut refreshed = dataset::refresh(
                        &document,
                        &download.form,
                        &download.export,
                        &target,
                        &stop,
                    )?;
                    refreshed.fetched = Some(fetched);
                    Ok(refreshed)
                });
            let _ = send.send(refreshed);
        });
        self.stage = Stage::Running { done, cancellation };
    }

    /// Whether it rebuilt the dataset.
    pub fn refreshed(&self) -> bool {
        matches!(self.stage, Stage::Reopening(_))
    }

    /// Block the workbench while it runs, since reopening the dataset would
    /// lose changes made meanwhile; returns whether it still runs.
    pub fn show(&mut self, ctx: &egui::Context, workbench: &mut Workbench<'_>) -> bool {
        // Opening says what it opened: say what the refresh did after.
        if let Stage::Reopening(summary) = &self.stage {
            if workbench.busy() {
                ctx.request_repaint_after(Duration::from_millis(100));
                return true;
            }
            workbench.set_status(summary.clone());
            return false;
        }
        // What the background work has finished.
        match &self.stage {
            Stage::Checking(keys) => match keys.try_recv() {
                Ok(Ok(keys)) => match PassphrasePrompt::new(self.from.name(), keys) {
                    Some(prompt) => self.stage = Stage::Asking(prompt),
                    None => self.run(BTreeMap::new()),
                },
                Ok(Err(error)) => return failed(workbench, error),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return failed(workbench, anyhow::anyhow!("The refresh stopped"))
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Running { done, .. } => match done.try_recv() {
                Ok(Ok(refreshed)) => {
                    workbench.open_dataset(&self.path);
                    self.stage = Stage::Reopening(summary("Refreshed", &refreshed));
                    ctx.request_repaint();
                    return true;
                }
                Ok(Err(error)) => return failed(workbench, error),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return failed(workbench, anyhow::anyhow!("The refresh stopped"))
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Asking(_) | Stage::Reopening(_) => {}
        }
        let mut stop = false;
        let mut answer = None;
        let (form, host) = (self.from.name(), &self.host);
        egui::Modal::new(egui::Id::new("odk_refresh")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading("Refreshing");
            match &mut self.stage {
                Stage::Checking(_) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Opening {form} on {host}…"));
                    });
                }
                Stage::Asking(prompt) => answer = prompt.show(ui),
                Stage::Running { .. } => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(format!("Downloading what changed in {form} on {host}…"));
                    });
                    ui.weak("The dataset opens again when its file has been rebuilt.");
                    stop = ui
                        .button("Stop")
                        .on_hover_text("Stop the refresh; the dataset stays as it is")
                        .clicked();
                }
                Stage::Reopening(_) => {}
            }
        });
        match answer {
            Some(Answer::Download(passphrases)) => self.run(passphrases),
            Some(Answer::Cancel) => {
                workbench.set_status("Refresh cancelled: the dataset is as it was.".to_owned());
                return false;
            }
            None => {}
        }
        if stop {
            if let Stage::Running { cancellation, .. } = &self.stage {
                cancellation.cancel();
            }
            workbench.set_status("Refresh stopped: the dataset is as it was.".to_owned());
            return false;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        true
    }
}

fn failed(workbench: &mut Workbench<'_>, error: anyhow::Error) -> bool {
    workbench.show_error(error.context("Could not refresh the dataset"));
    false
}

/// What a refresh or update did, in a line for the status bar, after
/// `done`, as "Refreshed".
pub(super) fn summary(done: &str, refreshed: &Refreshed) -> String {
    let (before, now) = (refreshed.submissions_before, refreshed.submissions);
    let change = match now.cmp(&before) {
        std::cmp::Ordering::Greater => format!(" ({} more)", now - before),
        std::cmp::Ordering::Less => format!(" ({} fewer)", before - now),
        std::cmp::Ordering::Equal => String::new(),
    };
    let mut text = format!(
        "{done}: {now} {}{change}.",
        match (refreshed.entities, now == 1) {
            (false, true) => "submission",
            (false, false) => "submissions",
            (true, true) => "entity",
            (true, false) => "entities",
        }
    );
    if let Some(Fetched::Changes {
        new,
        changed,
        deleted,
    }) = refreshed.fetched
    {
        let counts: Vec<String> = [(new, "new"), (changed, "changed"), (deleted, "deleted")]
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, what)| format!("{count} {what}"))
            .collect();
        text.push_str(&if counts.is_empty() {
            " Nothing changed on the server since the last download.".to_owned()
        } else {
            format!(" Since the last download: {}.", counts.join(", "))
        });
    }
    if refreshed.not_decrypted > 0 {
        text.push_str(&format!(
            " {} came encrypted, without answers.",
            refreshed.not_decrypted
        ));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_says_what_changed() {
        let said = |now, new, changed, deleted| {
            summary(
                "Refreshed",
                &Refreshed {
                    submissions_before: 10,
                    submissions: now,
                    fetched: Some(Fetched::Changes {
                        new,
                        changed,
                        deleted,
                    }),
                    ..Refreshed::default()
                },
            )
        };
        assert_eq!(
            said(11, 2, 0, 1),
            "Refreshed: 11 submissions (1 more). Since the last download: 2 new, 1 deleted."
        );
        assert_eq!(
            said(10, 0, 0, 0),
            "Refreshed: 10 submissions. Nothing changed on the server since the last download."
        );
    }
}
