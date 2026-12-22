//! **Open export…**: an export and its form, from files or downloaded
//! from a server, saved as a dataset that opens in the workbench. **Update
//! from export…**: a newer export of the open dataset's form, rebuilt under
//! its views as a refresh is.
use anyhow::Context;
use eframe::egui;
use odk_workbench::{
    dataset::{self, Origin, Source},
    entities::EntityList,
    export::{self, Export, Options, TimeColumn},
    form::Form,
    versions,
};
use sensor_workbench::{desktop::Workbench, ingest::ScanCancellation, model::Document};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    time::Duration,
};

/// The **Open export** window: the files chosen, what they hold, and the
/// choices for the dataset.
#[derive(Default)]
pub struct OpenExport {
    /// Where a download came from, such as "central.example.org", and the
    /// server's form; none for files.
    downloaded_from: Option<(String, Source)>,
    export_path: String,
    form_path: String,
    /// The files as read, or why they can't be.
    read: Option<Result<Inputs, String>>,
    options: Options,
    time_zone: String,
    /// The save running in the background, and its outcome.
    saving: Option<Saving>,
    /// The open dataset, when updating it rather than making one.
    updating: Option<Updating>,
    /// What was done, said once the dataset has opened.
    reopening: Option<String>,
    message: Option<(String, bool)>,
}

struct Updating {
    document: Document,
    path: PathBuf,
    origin: Origin,
}

struct Inputs {
    /// An entity list, instead of a form and its export.
    entities: Option<EntityList>,
    form: Form,
    export: Export,
    times: Vec<TimeColumn>,
    /// Questions taken out of the form that hold answers.
    removed: Vec<String>,
    /// What the dataset will hold, for the window to say.
    summary: String,
}

struct Saving {
    path: PathBuf,
    cancellation: Arc<ScanCancellation>,
    /// What was done, for the status bar.
    done: mpsc::Receiver<anyhow::Result<String>>,
}

impl OpenExport {
    /// The window for a form and export downloaded from `from`.
    pub fn downloaded(form: Form, export: Export, from: String, source: Source) -> Self {
        let mut window = Self {
            downloaded_from: Some((from, source)),
            ..Self::default()
        };
        let read = inputs(form, export);
        window.set_read(read);
        window
    }

    /// The window for an entity list downloaded from `from`.
    pub fn entities(list: EntityList, from: String, source: Source) -> Self {
        let mut window = Self {
            downloaded_from: Some((from, source)),
            ..Self::default()
        };
        let read = list.prepare(&Options::default()).map(|prepared| {
            let typed = list.kinds.len();
            Inputs {
                summary: format!(
                    "{}: {} entit{}, {} columns.{}",
                    list.name,
                    list.rows.len(),
                    if list.rows.len() == 1 { "y" } else { "ies" },
                    prepared.tables[0].columns.len(),
                    if typed == 0 {
                        " No form says what its properties are, so they are text."
                    } else {
                        ""
                    }
                ),
                form: prepared.form,
                export: Export {
                    form_id: list.name.clone(),
                    tables: Vec::new(),
                },
                times: Vec::new(),
                removed: Vec::new(),
                entities: Some(list),
            }
        });
        window.set_read(read);
        window
    }

    /// The window for updating the open dataset from a newer export, or why
    /// it can't be.
    pub fn update(workbench: &Workbench<'_>) -> anyhow::Result<Self> {
        let document = workbench.document().context("No dataset is open")?;
        let origin = Origin::of(document)
            .context("This dataset wasn't made from an ODK export, so it can't be updated")?;
        let path = workbench
            .dataset_path()
            .context("Save the dataset first: an update rebuilds its file")?;
        anyhow::ensure!(
            !workbench.has_unsaved_changes(),
            "Save your changes first: an update rebuilds the dataset's file from what is saved"
        );
        let (export_path, form_path) = match &origin.source {
            Source::Files { export, form } => (export.clone(), form.clone()),
            Source::Server { .. } => (None, None),
            Source::Entities { .. } => {
                anyhow::bail!("An entity list is refreshed from its server, not from an export")
            }
        };
        let shown = |path: Option<PathBuf>| path.map(|path| path.display().to_string());
        let mut window = Self {
            export_path: shown(export_path).unwrap_or_default(),
            form_path: shown(form_path).unwrap_or_default(),
            options: origin.options.clone(),
            updating: Some(Updating {
                document: document.clone(),
                path,
                origin,
            }),
            ..Self::default()
        };
        window.read();
        Ok(window)
    }

    fn is_list(&self) -> bool {
        matches!(self.downloaded_from, Some((_, Source::Entities { .. })))
    }

    /// Read both files, once both are chosen.
    fn read(&mut self) {
        self.read = None;
        self.message = None;
        let (export_path, form_path) = (self.export_path.trim(), self.form_path.trim());
        if export_path.is_empty() || form_path.is_empty() {
            return;
        }
        let read = Export::read_zip(Path::new(export_path)).and_then(|export| {
            let form = Form::read(Path::new(form_path))?;
            inputs(form, export)
        });
        self.set_read(read);
    }

    /// Take what was read, and fit the choices to it.
    fn set_read(&mut self, read: anyhow::Result<Inputs>) {
        let read = read.and_then(|inputs| {
            // An update keeps the dataset's choices, and needs its form.
            if let Some(updating) = &self.updating {
                anyhow::ensure!(
                    inputs.form.id == updating.origin.form_id,
                    "The dataset holds the form {:?}, and these files are of {:?}",
                    updating.origin.form_id,
                    inputs.form.id
                );
            }
            Ok(inputs)
        });
        let read = read.map_err(|error| format!("{error:#}"));
        if self.updating.is_some() {
            self.read = Some(read);
            return;
        }
        if let Ok(inputs) = &read {
            if !inputs
                .times
                .iter()
                .any(|time| time.header == self.options.time)
            {
                self.options.time = "SubmissionDate".into();
            }
            self.options.language = inputs.form.language(None).map(str::to_owned);
        }
        self.read = Some(read);
    }

    fn start_save(&mut self, path: PathBuf) {
        let Some(Ok(inputs)) = &self.read else {
            return;
        };
        let mut options = self.options.clone();
        let zone = self.time_zone.trim();
        options.time_zone = if zone.is_empty() {
            None
        } else {
            match zone.parse::<chrono_tz::Tz>() {
                Ok(zone) => Some(zone),
                Err(_) => {
                    self.message = Some((
                        format!("{zone:?} is not a time zone: write one such as Africa/Nairobi"),
                        true,
                    ));
                    return;
                }
            }
        };
        let (form, export) = (inputs.form.clone(), inputs.export.clone());
        let entities = inputs.entities.clone();
        let source = match &self.downloaded_from {
            Some((_, source)) => source.clone(),
            None => self.files(),
        };
        let cancellation = Arc::new(ScanCancellation::default());
        let (send, done) = mpsc::channel();
        let (target, running) = (path.clone(), Arc::clone(&cancellation));
        std::thread::spawn(move || {
            let saved = match entities {
                Some(list) => list.prepare(&options).and_then(|prepared| {
                    dataset::save_prepared(&prepared, source, &target, &running)
                }),
                None => dataset::save(&form, &export, &options, source, &target, &running),
            }
            .map(|_| format!("Saved the download as {}", target.display()));
            let _ = send.send(saved);
        });
        self.message = None;
        self.saving = Some(Saving {
            path,
            cancellation,
            done,
        });
    }

    /// The chosen files, as a dataset's source.
    fn files(&self) -> Source {
        let path = |text: &str| {
            let path = Path::new(text.trim());
            Some(path.canonicalize().unwrap_or_else(|_| path.to_owned()))
        };
        Source::Files {
            export: path(&self.export_path),
            form: path(&self.form_path),
        }
    }

    /// Rebuild the open dataset from the export read, under its views.
    fn start_update(&mut self) {
        let (Some(Ok(inputs)), Some(updating)) = (&self.read, &self.updating) else {
            return;
        };
        let (form, export) = (inputs.form.clone(), inputs.export.clone());
        // A server's dataset stays the server's, to refresh from it again.
        let source = match updating.origin.source {
            Source::Files { .. } => Some(self.files()),
            Source::Server { .. } | Source::Entities { .. } => None,
        };
        let (document, path) = (updating.document.clone(), updating.path.clone());
        let cancellation = Arc::new(ScanCancellation::default());
        let (send, done) = mpsc::channel();
        let (target, running) = (path.clone(), Arc::clone(&cancellation));
        std::thread::spawn(move || {
            let updated = dataset::update(&document, &form, &export, source, &target, &running)
                .map(|refreshed| super::refresh::summary("Updated", &refreshed));
            let _ = send.send(updated);
        });
        self.message = None;
        self.saving = Some(Saving {
            path,
            cancellation,
            done,
        });
    }

    /// Draw the window; returns whether it stays open.
    pub fn show(&mut self, ctx: &egui::Context, workbench: &mut Workbench<'_>) -> bool {
        // Opening says what it opened: say what was done after.
        if let Some(summary) = &self.reopening {
            if workbench.busy() {
                ctx.request_repaint_after(Duration::from_millis(100));
                return true;
            }
            workbench.set_status(summary.clone());
            return false;
        }
        // A finished save opens its dataset.
        if let Some(saving) = &self.saving {
            match saving.done.try_recv() {
                Ok(Ok(summary)) => {
                    let path = saving.path.clone();
                    self.saving = None;
                    workbench.open_dataset(&path);
                    self.reopening = Some(summary);
                    ctx.request_repaint();
                    return true;
                }
                Ok(Err(error)) => {
                    self.saving = None;
                    self.message = Some((format!("{error:#}"), true));
                }
                Err(mpsc::TryRecvError::Empty) => ctx.request_repaint(),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.saving = None;
                    self.message = Some(("The save stopped unexpectedly".into(), true));
                }
            }
        }
        let saving = self.saving.is_some();
        // An update blocks the workbench, since reopening the dataset would
        // lose changes made meanwhile.
        if saving && self.updating.is_some() {
            let mut stop = false;
            egui::Modal::new(egui::Id::new("odk_update")).show(ctx, |ui| {
                ui.set_width(400.0);
                ui.heading("Updating");
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Rebuilding the dataset from the export…");
                });
                stop = ui
                    .button("Stop")
                    .on_hover_text("Stop the update; the dataset stays as it is")
                    .clicked();
            });
            if stop {
                if let Some(saving) = &self.saving {
                    saving.cancellation.cancel();
                }
                workbench.set_status("Update stopped: the dataset is as it was.".to_owned());
                return false;
            }
            return true;
        }
        let mut open = true;
        let mut close = false;
        let title = if self.updating.is_some() {
            "Update from export"
        } else if self.is_list() {
            "Open entity list"
        } else if self.downloaded_from.is_some() {
            "Open ODK form"
        } else {
            "Open ODK export"
        };
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(560.0)
            .show(ctx, |ui| {
                if let Some((from, _)) = &self.downloaded_from {
                    ui.label(if self.is_list() {
                        format!("Downloaded from {from}: the list and all its entities.")
                    } else {
                        format!(
                            "Downloaded from {from}: the published form and all its submissions."
                        )
                    });
                } else {
                    if let Some(updating) = &self.updating {
                        ui.label(format!(
                            "Choose a newer export of {} and its form's definition. The dataset \
                             is rebuilt with the choices it was made with, under its views: \
                             those you changed are kept as they are.",
                            updating.origin.form_id
                        ));
                    } else {
                        ui.label(
                            "Choose the export ZIP that ODK Central's Download gives, and the \
                             form's definition: its XML or its XLSForm. The form gives each \
                             column its type and choices their labels.",
                        );
                    }
                    ui.add_space(6.0);
                    let mut changed = false;
                    ui.add_enabled_ui(!saving, |ui| {
                        egui::Grid::new("odk_export_files")
                            .num_columns(3)
                            .spacing([8.0, 6.0])
                            .show(ui, |ui| {
                                changed |= file_row(
                                    ui,
                                    "Export",
                                    &mut self.export_path,
                                    &[("ODK export", &["zip"])],
                                );
                                ui.end_row();
                                changed |= file_row(
                                    ui,
                                    "Form",
                                    &mut self.form_path,
                                    &[("Form definition", &["xml", "xlsx"])],
                                );
                                ui.end_row();
                            });
                    });
                    if changed {
                        self.read();
                    }
                }
                ui.add_space(6.0);
                match &self.read {
                    None => {
                        ui.weak("Choose both files.");
                    }
                    Some(Err(error)) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    Some(Ok(inputs)) if self.updating.is_some() => {
                        ui.label(&inputs.summary);
                        ui.add_space(6.0);
                        ui.weak(choices(&self.options));
                    }
                    Some(Ok(inputs)) => {
                        ui.label(&inputs.summary);
                        ui.add_space(6.0);
                        ui.add_enabled_ui(!saving, |ui| {
                            egui::Grid::new("odk_export_options")
                                .num_columns(2)
                                .spacing([8.0, 6.0])
                                .show(ui, |ui| {
                                    if inputs.entities.is_none() {
                                        ui.label("Rows' time")
                                            .on_hover_text("Repeat rows take their submission's.");
                                        let chosen = inputs
                                            .times
                                            .iter()
                                            .find(|time| time.header == self.options.time)
                                            .map_or(self.options.time.clone(), |time| {
                                                time.label.clone()
                                            });
                                        egui::ComboBox::from_id_salt("odk_time")
                                            .selected_text(chosen)
                                            .width(360.0)
                                            .show_ui(ui, |ui| {
                                                for time in &inputs.times {
                                                    ui.selectable_value(
                                                        &mut self.options.time,
                                                        time.header.clone(),
                                                        &time.label,
                                                    );
                                                }
                                            });
                                        ui.end_row();
                                        ui.label("Choices");
                                        ui.checkbox(&mut self.options.labels, "Show their labels")
                                        .on_hover_text(
                                        "Off, choices show the values recorded, such as 1 or 2.",
                                    );
                                        ui.end_row();
                                    }
                                    if !inputs.removed.is_empty() {
                                        ui.label("Removed questions");
                                        ui.checkbox(
                                            &mut self.options.removed_questions,
                                            format!(
                                                "Include answers to {}",
                                                match inputs.removed.as_slice() {
                                                    [one] => one.clone(),
                                                    all => format!("{} questions", all.len()),
                                                }
                                            ),
                                        )
                                        .on_hover_text(
                                            format!(
                                                "Questions in earlier versions of the form, no \
                                             longer asked: {}. Choices since removed show their \
                                             labels too.",
                                                inputs.removed.join(", ")
                                            ),
                                        );
                                        ui.end_row();
                                    }
                                    if inputs.form.languages.len() > 1 {
                                        ui.label("Language");
                                        egui::ComboBox::from_id_salt("odk_language")
                                            .selected_text(
                                                self.options.language.clone().unwrap_or_default(),
                                            )
                                            .show_ui(ui, |ui| {
                                                for language in &inputs.form.languages {
                                                    ui.selectable_value(
                                                        &mut self.options.language,
                                                        Some(language.clone()),
                                                        language,
                                                    );
                                                }
                                            });
                                        ui.end_row();
                                    }
                                    ui.label("Time zone").on_hover_text(
                                        "The tables' clock, and the zone of dates: blank for UTC.",
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.time_zone)
                                            .hint_text("UTC, or such as Africa/Nairobi")
                                            .desired_width(220.0),
                                    );
                                    ui.end_row();
                                });
                        });
                    }
                }
                if let Some((message, error)) = &self.message {
                    ui.add_space(4.0);
                    if *error {
                        ui.colored_label(ui.visuals().error_fg_color, message);
                    } else {
                        ui.label(message);
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ready = matches!(self.read, Some(Ok(_))) && !saving && !workbench.busy();
                    if self.updating.is_some() {
                        if ui
                            .add_enabled(ready, egui::Button::new("Update dataset"))
                            .on_hover_text("Rebuild the dataset's file from this export")
                            .clicked()
                        {
                            self.start_update();
                        }
                    } else if ui
                        .add_enabled(ready, egui::Button::new("Save as dataset…"))
                        .on_hover_text("Choose where to save the dataset; it then opens here.")
                        .clicked()
                    {
                        let name = match &self.read {
                            Some(Ok(inputs)) => format!("{}.swb", inputs.form.id),
                            _ => "odk.swb".into(),
                        };
                        let folder = Path::new(self.export_path.trim())
                            .parent()
                            .map(Path::to_owned);
                        let mut dialog = rfd::FileDialog::new()
                            .add_filter("Sensor Workbench dataset", &["swb"])
                            .set_file_name(name);
                        if let Some(folder) = folder.filter(|folder| folder.is_dir()) {
                            dialog = dialog.set_directory(folder);
                        }
                        if let Some(path) = dialog.save_file() {
                            self.start_save(path.with_extension("swb"));
                        }
                    }
                    if saving {
                        ui.spinner();
                        ui.label("Saving…");
                        if ui.button("Stop").clicked() {
                            if let Some(saving) = &self.saving {
                                saving.cancellation.cancel();
                            }
                        }
                    } else if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            });
        open && !close
    }
}

/// The choices a dataset was made with, in a sentence.
fn choices(options: &Options) -> String {
    let mut text = format!(
        "With the dataset's own choices: rows' time from {}, choices shown by their {}",
        options.time,
        if options.labels { "labels" } else { "values" }
    );
    if let Some(language) = &options.language {
        text.push_str(&format!(" in {language}"));
    }
    match options.time_zone {
        Some(zone) => text.push_str(&format!(", times in {zone}.")),
        None => text.push_str(", times in UTC."),
    }
    text
}

/// What a form and its export make, or why they don't fit.
fn inputs(form: Form, export: Export) -> anyhow::Result<Inputs> {
    let prepared = export::prepare(&form, &export, &Options::default())?;
    let tables: Vec<String> = prepared
        .tables
        .iter()
        .map(|table| format!("{} ({} rows)", table.title, table.rows.len()))
        .collect();
    let mut summary = format!(
        "{} ({}), version {}: {}.",
        form.title,
        form.id,
        form.version,
        tables.join(", ")
    );
    if !prepared.notes.is_empty() {
        summary.push_str(&format!(
            " {} notes, which hold no answers, are left out.",
            prepared.notes.len()
        ));
    }
    if !prepared.unknown.is_empty() {
        summary.push_str(&format!(
            " Columns the form doesn't define, kept as text: {}.",
            prepared.unknown.join(", ")
        ));
    }
    let times = export::time_columns(&form, &export);
    let removed = versions::removed_questions(&form, &export);
    Ok(Inputs {
        entities: None,
        removed,
        form,
        export,
        times,
        summary,
    })
}

/// A file's row: its label, path and a Browse button. Returns whether the
/// path changed.
fn file_row(
    ui: &mut egui::Ui,
    label: &str,
    path: &mut String,
    filters: &[(&str, &[&str])],
) -> bool {
    ui.label(label);
    // Sized, since a grid gives a text field only the room it had.
    let edited = ui
        .add_sized([380.0, 20.0], egui::TextEdit::singleline(path))
        .lost_focus();
    let mut chosen = false;
    if ui.button("Browse…").clicked() {
        let mut dialog = rfd::FileDialog::new();
        for (name, extensions) in filters {
            dialog = dialog.add_filter(*name, extensions);
        }
        if let Some(file) = dialog.pick_file() {
            *path = file.display().to_string();
            chosen = true;
        }
    }
    edited || chosen
}
