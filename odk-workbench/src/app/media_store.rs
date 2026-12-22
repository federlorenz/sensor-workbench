//! **ODK → Download all media**: every media file of the open dataset's
//! form, kept on this computer; **Keep media in the dataset** and **Save
//! media folder…**: the same files inside the dataset's file, or copied to a
//! folder; and **ODK → Kept on this computer…**: how much is kept, and
//! removing it.
use super::passphrase::{Answer, PassphrasePrompt};
use anyhow::{Context, Result};
use eframe::egui;
use odk_workbench::{
    central::{EncryptionKey, ExportQuery, Session},
    dataset::{Origin, Source},
    media::{self, Fetch, MediaStore},
};
use sensor_workbench::{ingest::ScanCancellation, model::Revision, project};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

/// Where a form's media go.
#[derive(Clone)]
pub enum Goal {
    /// The store on this computer.
    Computer,
    /// Into the dataset's own file, so it holds them when sent.
    Dataset(PathBuf),
    /// Copies in a folder.
    Folder(PathBuf),
}

/// The dataset whose media are wanted: its rows name the files.
pub struct Rows {
    pub workspace: PathBuf,
    pub revision: Arc<Revision>,
    /// Its file, which may keep media in it.
    pub dataset: Option<PathBuf>,
}

/// The dataset's media files, by name with a column naming each, and how
/// many are neither on this computer nor in the dataset.
struct Listed {
    names: BTreeMap<String, String>,
    missing: usize,
}

/// What came of copying files: how many, and the ones that couldn't be had.
type Copied = (usize, Vec<(String, String)>);

/// Downloading a form's media, and keeping them in a dataset or a folder.
pub struct MediaDownload {
    origin: Origin,
    store: MediaStore,
    session: Option<Session>,
    goal: Goal,
    rows: Rows,
    names: BTreeMap<String, String>,
    stage: Stage,
    /// Show the window only if it adds files or something goes wrong.
    quiet: bool,
}

enum Stage {
    Listing(mpsc::Receiver<Result<Listed>>),
    Checking(mpsc::Receiver<Result<Vec<EncryptionKey>>>),
    Asking(PassphrasePrompt),
    Running {
        done: mpsc::Receiver<Result<usize>>,
        cancellation: Arc<ScanCancellation>,
        bytes: Arc<AtomicU64>,
        files: Arc<AtomicU64>,
    },
    Copying {
        done: mpsc::Receiver<Result<Copied>>,
        cancellation: Arc<ScanCancellation>,
        files: Arc<AtomicU64>,
    },
    Done(Result<String, String>),
}

impl MediaDownload {
    /// Start getting `origin`'s media to `goal`, with `session` for its
    /// server.
    pub fn start(
        origin: Origin,
        store: MediaStore,
        session: Option<Session>,
        goal: Goal,
        rows: Rows,
    ) -> Result<Self> {
        if let (Goal::Computer, Source::Server { url, .. }, None) =
            (&goal, &origin.source, &session)
        {
            return Err(odk_workbench::media::NeedsSignIn { url: url.clone() }.into());
        }
        let mut download = Self {
            origin,
            store,
            session,
            goal,
            rows,
            names: BTreeMap::new(),
            stage: Stage::Done(Ok(String::new())),
            quiet: false,
        };
        match download.goal {
            Goal::Computer => download.download(),
            Goal::Dataset(_) | Goal::Folder(_) => download.list(),
        }
        Ok(download)
    }

    /// Top up the media kept in a dataset after it changed, showing a
    /// window only if that adds files or fails.
    pub fn quietly(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Whether the window shows.
    fn shown(&self) -> bool {
        !self.quiet
            || match &self.stage {
                Stage::Listing(_) | Stage::Done(Ok(_)) => false,
                Stage::Copying { files, .. } => files.load(Ordering::Relaxed) > 0,
                _ => true,
            }
    }

    fn list(&mut self) {
        let (send, listed) = mpsc::channel();
        let (store, origin) = (self.store.clone(), self.origin.clone());
        let (workspace, revision, dataset) = (
            self.rows.workspace.clone(),
            Arc::clone(&self.rows.revision),
            self.rows.dataset.clone(),
        );
        std::thread::spawn(move || {
            let listed = (|| {
                let columns: Vec<String> = origin.media.keys().cloned().collect();
                let names = media::names(&workspace, &revision, &columns)?;
                let kept = match dataset.as_deref().filter(|dataset| dataset.is_file()) {
                    Some(dataset) => project::files(dataset, odk_workbench::dataset::APP)?,
                    None => BTreeMap::new(),
                };
                let missing = names
                    .keys()
                    .filter(|name| !kept.contains_key(*name) && store.get(&origin, name).is_none())
                    .count();
                Ok(Listed { names, missing })
            })();
            let _ = send.send(listed);
        });
        self.stage = Stage::Listing(listed);
    }

    /// Download them all into the store: from the server in one export, or
    /// from the export ZIP the dataset was made from.
    fn download(&mut self) {
        match (&self.origin.source, &self.session) {
            (Source::Server { project, form, .. }, Some(session)) => {
                let (send, keys) = mpsc::channel();
                let (session, project, form) = (session.clone(), *project, form.clone());
                std::thread::spawn(move || {
                    let _ = send.send(session.encryption_keys(project, &form));
                });
                self.stage = Stage::Checking(keys);
            }
            _ => self.run(BTreeMap::new()),
        }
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
                    Source::Entities { .. } => Ok(0),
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

    /// Put the listed files where they go, getting any still missing one at
    /// a time.
    fn copy(&mut self) {
        let cancellation = Arc::new(ScanCancellation::default());
        let files = Arc::new(AtomicU64::new(0));
        let (send, done) = mpsc::channel();
        let (origin, store, session, goal, names) = (
            self.origin.clone(),
            self.store.clone(),
            self.session.clone(),
            self.goal.clone(),
            self.names.clone(),
        );
        let (workspace, revision, dataset) = (
            self.rows.workspace.clone(),
            Arc::clone(&self.rows.revision),
            self.rows.dataset.clone(),
        );
        let (stop, done_files) = (Arc::clone(&cancellation), Arc::clone(&files));
        std::thread::spawn(move || {
            let fetch = Fetch {
                store: &store,
                origin: &origin,
                dataset: dataset.as_deref(),
                session: session.as_ref(),
                workspace: &workspace,
                revision: &revision,
            };
            let copied = match &goal {
                Goal::Dataset(path) => {
                    media::keep_in_dataset(&fetch, path, &names, &stop, &done_files)
                }
                Goal::Folder(folder) => {
                    media::copy_to_folder(&fetch, folder, &names, &stop, &done_files)
                }
                Goal::Computer => Ok((0, Vec::new())),
            };
            let _ = send.send(copied);
        });
        self.stage = Stage::Copying {
            done,
            cancellation,
            files,
        };
    }

    /// What came of copying, in a line or two.
    fn copied(&self, (copied, missing): Copied) -> String {
        let plural = |count: usize| if count == 1 { "" } else { "s" };
        let mut said = match &self.goal {
            Goal::Dataset(_) if copied == 0 && missing.is_empty() => {
                "The dataset already keeps all its media files.".to_owned()
            }
            Goal::Dataset(path) => format!(
                "{copied} file{} added to the dataset: {} now holds {} media file{}. \
                 Send that file and its media go with it.",
                plural(copied),
                path.file_name().unwrap_or_default().to_string_lossy(),
                self.names.len() - missing.len(),
                plural(self.names.len() - missing.len()),
            ),
            Goal::Folder(folder) => format!(
                "{copied} file{} saved in {}.",
                plural(copied),
                folder.display()
            ),
            Goal::Computer => String::new(),
        };
        if !missing.is_empty() {
            let sign_in = match &self.origin.source {
                Source::Server { url, .. } if self.session.is_none() => {
                    format!(" Sign in to {url} to download them.")
                }
                _ => String::new(),
            };
            let (first, why) = &missing[0];
            said.push_str(&format!(
                "\n{} file{} couldn't be had, such as {first}: {why}.{sign_in}",
                missing.len(),
                plural(missing.len())
            ));
        }
        said
    }

    /// The window's title.
    fn title(&self) -> &'static str {
        match self.goal {
            Goal::Computer => "Download all media",
            Goal::Dataset(_) => "Keep media in the dataset",
            Goal::Folder(_) => "Save media folder",
        }
    }

    /// Draw it; returns whether it stays open.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let stopped = || Stage::Done(Err("It stopped".into()));
        match &self.stage {
            Stage::Listing(listed) => match listed.try_recv() {
                Ok(Ok(listed)) => {
                    self.names = listed.names;
                    let server = matches!(self.origin.source, Source::Server { .. });
                    if self.names.is_empty() {
                        self.stage = Stage::Done(Ok("The submissions have no media files.".into()));
                    } else if listed.missing > 0 && server && self.session.is_some() {
                        self.download();
                    } else {
                        self.copy();
                    }
                }
                Ok(Err(error)) => self.stage = Stage::Done(Err(format!("{error:#}"))),
                Err(mpsc::TryRecvError::Disconnected) => self.stage = stopped(),
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Checking(keys) => match keys.try_recv() {
                Ok(Ok(keys)) => match PassphrasePrompt::new(&self.origin.form_id, keys) {
                    Some(prompt) => self.stage = Stage::Asking(prompt),
                    None => self.run(BTreeMap::new()),
                },
                Ok(Err(error)) => self.stage = Stage::Done(Err(format!("{error:#}"))),
                Err(mpsc::TryRecvError::Disconnected) => self.stage = stopped(),
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Running { done, .. } => match done.try_recv() {
                Ok(Ok(kept)) => match self.goal {
                    Goal::Computer if kept == 0 => {
                        self.stage = Stage::Done(Ok("The submissions have no media files.".into()))
                    }
                    Goal::Computer => {
                        self.stage = Stage::Done(Ok(format!(
                            "{kept} file{} kept on this computer.",
                            if kept == 1 { "" } else { "s" }
                        )))
                    }
                    Goal::Dataset(_) | Goal::Folder(_) => self.copy(),
                },
                Ok(Err(error)) => self.stage = Stage::Done(Err(format!("{error:#}"))),
                Err(mpsc::TryRecvError::Disconnected) => self.stage = stopped(),
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Copying { done, .. } => match done.try_recv() {
                Ok(Ok(copied)) => {
                    let quietly_nothing = self.quiet && copied.0 == 0 && copied.1.is_empty();
                    self.stage = Stage::Done(Ok(self.copied(copied)));
                    if quietly_nothing {
                        return false;
                    }
                }
                Ok(Err(error)) => self.stage = Stage::Done(Err(format!("{error:#}"))),
                Err(mpsc::TryRecvError::Disconnected) => self.stage = stopped(),
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Asking(_) | Stage::Done(_) => {}
        }
        if self.quiet && matches!(self.stage, Stage::Done(Ok(_))) && !self.shown() {
            return false;
        }
        if !self.shown() {
            ctx.request_repaint_after(Duration::from_millis(200));
            return true;
        }
        let mut open = true;
        let mut answer = None;
        let mut stop = false;
        let about = match &self.goal {
            Goal::Computer => format!(
                "Every photo, recording and file of {}'s submissions, kept on this computer \
                 to show without signing in.",
                self.origin.form_id
            ),
            Goal::Dataset(_) => format!(
                "Every photo, recording and file of {}'s submissions, kept inside the \
                 dataset's file, so whoever it is sent to can see them.",
                self.origin.form_id
            ),
            Goal::Folder(folder) => format!(
                "Every photo, recording and file of {}'s submissions, copied into {}.",
                self.origin.form_id,
                folder.display()
            ),
        };
        egui::Window::new(self.title())
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.label(about);
                ui.add_space(6.0);
                match &mut self.stage {
                    Stage::Listing(_) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Finding the files the submissions name…");
                        });
                    }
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
                    Stage::Copying { files, .. } => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!(
                                "Copying the files: {} of {}…",
                                files.load(Ordering::Relaxed),
                                self.names.len()
                            ));
                        });
                        stop = ui
                            .button("Stop")
                            .on_hover_text("Stop; the files copied so far stay")
                            .clicked();
                    }
                    Stage::Done(Ok(said)) => {
                        ui.label(said.as_str());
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
            match &self.stage {
                Stage::Running { cancellation, .. } | Stage::Copying { cancellation, .. } => {
                    cancellation.cancel()
                }
                _ => {}
            }
            return false;
        }
        if !matches!(self.stage, Stage::Done(_)) {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        open
    }
}

/// **ODK → Remove media from the dataset**: after a confirmation.
pub struct RemoveFromDataset {
    path: PathBuf,
    kept: usize,
    removing: Option<mpsc::Receiver<Result<()>>>,
    message: Option<Result<String, String>>,
}

impl RemoveFromDataset {
    pub fn new(path: PathBuf, kept: usize) -> Self {
        Self {
            path,
            kept,
            removing: None,
            message: None,
        }
    }

    /// Draw it; returns whether it stays open.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        if let Some(removing) = &self.removing {
            match removing.try_recv() {
                Ok(result) => {
                    self.removing = None;
                    self.message = Some(
                        result
                            .map(|()| "Removed: the dataset holds no media files now.".to_owned())
                            .map_err(|error| format!("{error:#}")),
                    );
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(200))
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.removing = None;
                    self.message = Some(Err("It stopped".into()));
                }
            }
        }
        let mut open = true;
        let (mut remove, mut cancel) = (false, false);
        egui::Window::new("Remove media from the dataset")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| match &self.message {
                Some(Ok(said)) => {
                    ui.label(said.as_str());
                }
                Some(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                }
                None if self.removing.is_some() => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Removing…");
                    });
                }
                None => {
                    ui.label(format!(
                        "Remove the {} media file{} kept in {}? The dataset keeps their names, \
                         and shows them from this computer, its export or its server.",
                        self.kept,
                        if self.kept == 1 { "" } else { "s" },
                        self.path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                    ui.horizontal(|ui| {
                        remove = ui.button("Remove").clicked();
                        cancel = ui.button("Cancel").clicked();
                    });
                }
            });
        if remove {
            let (send, removing) = mpsc::channel();
            let path = self.path.clone();
            std::thread::spawn(move || {
                let _ = send.send(project::remove_files(&path, odk_workbench::dataset::APP));
            });
            self.removing = Some(removing);
        }
        open && !cancel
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
        egui::Window::new("Kept on this computer")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.label(
                    "Photos, recordings and files downloaded from servers or kept from exports, \
                     to show them without signing in; and each server form's last submissions, so \
                     a refresh downloads only what changed. They stay on this computer only.",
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
                        "Remove them all? Datasets keep their answers and their files' names, and \
                         download the files again when shown; files kept in a dataset stay in it. \
                         The next refresh downloads everything.",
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
