//! **ODK → Download all media**: every media file of the open dataset's
//! form, kept on this computer; and **ODK → Media on this computer…**:
//! how much is kept, and removing it.
use super::passphrase::{Answer, PassphrasePrompt};
use anyhow::{Context, Result};
use eframe::egui;
use odk_workbench::{
    central::{EncryptionKey, ExportQuery, Session},
    dataset::{Origin, Source},
    media::MediaStore,
};
use sensor_workbench::ingest::ScanCancellation;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

/// Downloading a form's media.
pub struct MediaDownload {
    origin: Origin,
    store: MediaStore,
    session: Option<Session>,
    stage: Stage,
}

enum Stage {
    Checking(mpsc::Receiver<Result<Vec<EncryptionKey>>>),
    Asking(PassphrasePrompt),
    Running {
        done: mpsc::Receiver<Result<usize>>,
        cancellation: Arc<ScanCancellation>,
        bytes: Arc<AtomicU64>,
        files: Arc<AtomicU64>,
    },
    Done(Result<usize, String>),
}

impl MediaDownload {
    /// Start downloading `origin`'s media, with `session` for its server.
    pub fn start(origin: Origin, store: MediaStore, session: Option<Session>) -> Result<Self> {
        let stage = match (&origin.source, &session) {
            (Source::Server { project, form, .. }, Some(session)) => {
                let (send, keys) = mpsc::channel();
                let (session, project, form) = (session.clone(), *project, form.clone());
                std::thread::spawn(move || {
                    let _ = send.send(session.encryption_keys(project, &form));
                });
                Stage::Checking(keys)
            }
            (Source::Server { url, .. }, None) => {
                return Err(odk_workbench::media::NeedsSignIn { url: url.clone() }.into())
            }
            (Source::Files { .. }, _) => Stage::Done(Err(String::new())),
        };
        let mut download = Self {
            origin,
            store,
            session,
            stage,
        };
        if matches!(download.origin.source, Source::Files { .. }) {
            download.run(BTreeMap::new());
        }
        Ok(download)
    }

    fn run(&mut self, passphrases: BTreeMap<u64, String>) {
        let cancellation = Arc::new(ScanCancellation::default());
        let (bytes, files) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (send, done) = mpsc::channel();
        let (origin, store, session) = (
            self.origin.clone(),
            self.store.clone(),
            self.session.clone(),
        );
        let (stop, downloaded, kept) = (
            Arc::clone(&cancellation),
            Arc::clone(&bytes),
            Arc::clone(&files),
        );
        std::thread::spawn(move || {
            let result = (|| -> Result<usize> {
                match &origin.source {
                    Source::Files { export, .. } => {
                        let zip = export
                            .as_deref()
                            .context("The dataset doesn't say which export it was made from")?;
                        anyhow::ensure!(
                            zip.is_file(),
                            "The export the dataset was made from is no longer at {}",
                            zip.display()
                        );
                        store.keep_from_zip(&origin, zip, &stop, &kept)
                    }
                    Source::Server { project, form, .. } => {
                        let session = session.context("Not signed in")?;
                        std::fs::create_dir_all(store.root())?;
                        let temporary = tempfile::NamedTempFile::new_in(store.root())?;
                        let query = ExportQuery {
                            passphrases,
                            ..ExportQuery::default()
                        };
                        session.export_with_media(
                            *project,
                            form,
                            &query,
                            temporary.path(),
                            &stop,
                            &downloaded,
                        )?;
                        drop(query);
                        store.keep_from_zip(&origin, temporary.path(), &stop, &kept)
                    }
                }
            })();
            let _ = send.send(result);
        });
        self.stage = Stage::Running {
            done,
            cancellation,
            bytes,
            files,
        };
    }

    /// Draw it; returns whether it stays open.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        match &self.stage {
            Stage::Checking(keys) => match keys.try_recv() {
                Ok(Ok(keys)) => match PassphrasePrompt::new(&self.origin.form_id, keys) {
                    Some(prompt) => self.stage = Stage::Asking(prompt),
                    None => self.run(BTreeMap::new()),
                },
                Ok(Err(error)) => self.stage = Stage::Done(Err(format!("{error:#}"))),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.stage = Stage::Done(Err("The download stopped".into()))
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Running { done, .. } => match done.try_recv() {
                Ok(result) => {
                    self.stage = Stage::Done(result.map_err(|error| format!("{error:#}")))
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.stage = Stage::Done(Err("The download stopped".into()))
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Asking(_) | Stage::Done(_) => {}
        }
        let mut open = true;
        let mut answer = None;
        let mut stop = false;
        egui::Window::new("Download all media")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.label(format!(
                    "Every photo, recording and file of {}'s submissions, kept on this \
                     computer to show without signing in.",
                    self.origin.form_id
                ));
                ui.add_space(6.0);
                match &mut self.stage {
                    Stage::Checking(_) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Opening the form…");
                        });
                    }
                    Stage::Asking(prompt) => answer = prompt.show(ui),
                    Stage::Running { bytes, files, .. } => {
                        let (bytes, files) =
                            (bytes.load(Ordering::Relaxed), files.load(Ordering::Relaxed));
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(if files > 0 || bytes == 0 {
                                format!("Keeping the files: {files} so far…")
                            } else {
                                format!("Downloading: {} so far…", megabytes(bytes))
                            });
                        });
                        stop = ui
                            .button("Stop")
                            .on_hover_text("Stop; the files kept so far stay")
                            .clicked();
                    }
                    Stage::Done(Ok(0)) => {
                        ui.label("The submissions have no media files.");
                    }
                    Stage::Done(Ok(kept)) => {
                        ui.label(format!(
                            "{kept} file{} kept on this computer.",
                            if *kept == 1 { "" } else { "s" }
                        ));
                    }
                    Stage::Done(Err(error)) => {
                        ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                    }
                }
            });
        match answer {
            Some(Answer::Download(passphrases)) => self.run(passphrases),
            Some(Answer::Cancel) => return false,
            None => {}
        }
        if stop {
            if let Stage::Running { cancellation, .. } = &self.stage {
                cancellation.cancel();
            }
            return false;
        }
        if !matches!(self.stage, Stage::Done(_)) {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        open
    }
}

/// What the store holds, and removing it.
pub struct StoreWindow {
    store: MediaStore,
    size: Option<mpsc::Receiver<u64>>,
    bytes: Option<u64>,
    confirming: bool,
    message: Option<(String, bool)>,
}

impl StoreWindow {
    pub fn new(store: MediaStore) -> Self {
        let mut window = Self {
            store,
            size: None,
            bytes: None,
            confirming: false,
            message: None,
        };
        window.measure();
        window
    }

    fn measure(&mut self) {
        let (send, size) = mpsc::channel();
        let store = self.store.clone();
        std::thread::spawn(move || {
            let _ = send.send(store.size());
        });
        self.size = Some(size);
        self.bytes = None;
    }

    /// Draw it; returns whether it stays open.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        if let Some(size) = &self.size {
            if let Ok(bytes) = size.try_recv() {
                self.bytes = Some(bytes);
                self.size = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
        let mut open = true;
        let mut remove = false;
        egui::Window::new("Media on this computer")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.label(
                    "Photos, recordings and files downloaded from servers or kept from exports, \
                     to show them without signing in. They stay on this computer only.",
                );
                ui.add_space(4.0);
                match self.bytes {
                    Some(bytes) => ui.label(format!("They take {}.", megabytes(bytes))),
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Measuring…");
                        })
                        .response
                    }
                };
                ui.weak(self.store.root().display().to_string());
                ui.add_space(6.0);
                if self.confirming {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        "Remove them all? Datasets keep their files' names, and download them \
                         again when shown; files kept in a dataset stay in it.",
                    );
                    ui.horizontal(|ui| {
                        remove = ui.button("Remove").clicked();
                        if ui.button("Cancel").clicked() {
                            self.confirming = false;
                        }
                    });
                } else if ui
                    .add_enabled(
                        self.bytes.is_some_and(|bytes| bytes > 0),
                        egui::Button::new("Remove all…"),
                    )
                    .clicked()
                {
                    self.confirming = true;
                }
                if let Some((message, error)) = &self.message {
                    if *error {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    } else {
                        ui.label(message);
                    }
                }
            });
        if remove {
            self.confirming = false;
            self.message = Some(match self.store.clear() {
                Ok(()) => ("Removed.".into(), false),
                Err(error) => (format!("{error:#}"), true),
            });
            self.measure();
        }
        open
    }
}

fn megabytes(bytes: u64) -> String {
    match bytes {
        0..=1_048_575 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}
