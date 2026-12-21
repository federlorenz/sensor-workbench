//! **Open export…**: an export and its form, from files or downloaded
//! from a server, saved as a dataset that opens in the workbench.
use eframe::egui;
use odk_workbench::{
    dataset::{self, Source},
    export::{self, Export, Options, TimeColumn},
    form::Form,
};
use sensor_workbench::{desktop::Workbench, ingest::ScanCancellation};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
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
    message: Option<(String, bool)>,
}

struct Inputs {
    form: Form,
    export: Export,
    times: Vec<TimeColumn>,
    /// What the dataset will hold, for the window to say.
    summary: String,
}

struct Saving {
    path: PathBuf,
    cancellation: Arc<ScanCancellation>,
    done: mpsc::Receiver<anyhow::Result<()>>,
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
        let read = read.map_err(|error| format!("{error:#}"));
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
        let source = self
            .downloaded_from
            .as_ref()
            .map_or(Source::Files, |(_, source)| source.clone());
        let cancellation = Arc::new(ScanCancellation::default());
        let (send, done) = mpsc::channel();
        let (target, running) = (path.clone(), Arc::clone(&cancellation));
        std::thread::spawn(move || {
            let saved = dataset::save(&form, &export, &options, source, &target, &running);
            let _ = send.send(saved.map(|_| ()));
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
        // A finished save opens its dataset.
        if let Some(saving) = &self.saving {
            match saving.done.try_recv() {
                Ok(Ok(())) => {
                    let path = saving.path.clone();
                    self.saving = None;
                    workbench.set_status(format!("Saved the export as {}", path.display()));
                    workbench.open_dataset(&path);
                    return false;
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
        let mut open = true;
        let mut close = false;
        let saving = self.saving.is_some();
        let title = if self.downloaded_from.is_some() {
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
                    ui.label(format!(
                        "Downloaded from {from}: the published form and all its submissions."
                    ));
                } else {
                    ui.label(
                        "Choose the export ZIP that ODK Central's Download gives, and the form's \
                         definition: its XML or its XLSForm. The form gives each column its type \
                         and choices their labels.",
                    );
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
                    Some(Ok(inputs)) => {
                        ui.label(&inputs.summary);
                        ui.add_space(6.0);
                        ui.add_enabled_ui(!saving, |ui| {
                            egui::Grid::new("odk_export_options")
                                .num_columns(2)
                                .spacing([8.0, 6.0])
                                .show(ui, |ui| {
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
                    if ui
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
    Ok(Inputs {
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
