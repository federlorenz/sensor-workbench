//! The Dataset menu's dialogs: opening, saving, merging and closing
//! datasets, unsaved changes, evaluating metadata columns, Dataset tools,
//! and the background memory setting.
use super::*;

impl Desktop {
    pub(super) fn unsaved_popup(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let Some(action) = self.unsaved_prompt else {
            return;
        };
        let never_saved = self.open.saved_form.is_none();
        let response = egui::Modal::new(egui::Id::new("unsaved_changes")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Save changes?");
            if !self.others.is_empty() {
                ui.strong(self.open.title());
            }
            ui.label(if never_saved {
                "The open dataset has not been saved to a file. Its sources, edits and \
                 saved views are lost unless you save it."
            } else {
                "The open dataset has changes since it was opened or saved, such as \
                 added sources, edits or saved views. They are lost unless you save it."
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save dataset…").clicked() {
                    Some(true)
                } else if ui.button("Don’t save").clicked() {
                    Some(false)
                } else {
                    None
                }
                .map(Some)
                .or_else(|| ui.button("Cancel").clicked().then_some(None))
            })
            .inner
        });
        let choice = if response.should_close() {
            Some(None)
        } else {
            response.inner
        };
        match choice {
            Some(Some(true)) => {
                self.unsaved_prompt = None;
                self.after_save = Some(action);
                self.save_dataset(ctx, parent);
                // No save was started, such as when the file dialog was
                // cancelled: nothing goes on.
                if self.job.is_none() {
                    self.after_save = None;
                }
            }
            Some(Some(false)) => {
                self.unsaved_prompt = None;
                if matches!(action, Unsaved::Quit | Unsaved::Project) {
                    self.open.left_unsaved = true;
                }
                self.proceed(ctx, action);
            }
            Some(None) => {
                self.unsaved_prompt = None;
                self.stay();
            }
            None => {}
        }
    }

    pub(super) fn merge_inputs(&mut self, ui: &mut egui::Ui, parent: &eframe::Frame) {
        ui.label("Select at least two .swb files. Records are appended in the order shown.");
        if ui.button("Add datasets…").clicked() {
            let mut picker = rfd::FileDialog::new()
                .set_parent(parent)
                .set_title("Select datasets to merge")
                .add_filter("SWBench datasets", &[project::EXTENSION]);
            if let Some(folder) = self.merge_paths.last().and_then(|path| path.parent()) {
                picker = picker.set_directory(folder);
            }
            if let Some(paths) = picker.pick_files() {
                for path in paths {
                    if project::is_project_path(&path) && !self.merge_paths.contains(&path) {
                        self.merge_paths.push(path);
                    }
                }
            }
        }
        let mut action = None;
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                for (index, path) in self.merge_paths.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal(|ui| {
                            if ui
                                .small_button("×")
                                .on_hover_text("Remove dataset")
                                .clicked()
                            {
                                action = Some((index, None));
                            }
                            if ui
                                .add_enabled(index > 0, egui::Button::new("Up").small())
                                .clicked()
                            {
                                action = Some((index, index.checked_sub(1)));
                            }
                            if ui
                                .add_enabled(
                                    index + 1 < self.merge_paths.len(),
                                    egui::Button::new("Down").small(),
                                )
                                .clicked()
                            {
                                action = Some((index, Some(index + 1)));
                            }
                            let name = path
                                .file_name()
                                .unwrap_or(path.as_os_str())
                                .to_string_lossy();
                            ui.add(egui::Label::new(name).truncate())
                                .on_hover_text(path.display().to_string());
                        });
                    });
                }
            });
        match action {
            Some((index, Some(next))) => self.merge_paths.swap(index, next),
            Some((index, None)) => {
                self.merge_paths.remove(index);
            }
            None => {}
        }
    }

    pub(super) fn dataset_popup(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let Some(dialog) = self.dataset_dialog else {
            return;
        };
        if matches!(dialog, DatasetDialog::SaveDataset) {
            self.dataset_dialog = None;
            self.save_dataset(ctx, parent);
            return;
        }
        if matches!(dialog, DatasetDialog::Import) {
            self.import_dialog(ctx, parent);
            return;
        }
        let response = egui::Modal::new(egui::Id::new("dataset_dialog")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 40.0).clamp(280.0, 620.0));
            ui.heading(dialog.label());
            ui.scope(|ui| {
                match dialog {
                    DatasetDialog::Scan => {
                        egui::ScrollArea::vertical()
                            .max_height((ctx.screen_rect().height() - 155.0).max(120.0))
                            .show(ui, |ui| self.scan_options(ui, parent));
                    }
                    DatasetDialog::Merge => self.merge_inputs(ui, parent),
                    _ => {
                        let (label, input, picker) = match dialog {
                            DatasetDialog::OpenDataset => (
                                "Dataset file (.swb)",
                                &mut self.open_path,
                                PathDialog::Open(&[project::EXTENSION]),
                            ),
                            DatasetDialog::Open => (
                                "View JSON",
                                &mut self.open_view_path,
                                PathDialog::Open(&["json"]),
                            ),
                            DatasetDialog::Save => (
                                "View JSON",
                                &mut self.open.document_path,
                                PathDialog::Save("json"),
                            ),
                            DatasetDialog::Scan
                            | DatasetDialog::Import
                            | DatasetDialog::Merge
                            | DatasetDialog::SaveDataset => unreachable!(),
                        };
                        ui.label(label);
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 90.0).max(80.0);
                            ui.add(egui::TextEdit::singleline(input).desired_width(width));
                            if ui.button("Browse…").clicked() {
                                browse_path(parent, input, dialog.label(), picker);
                            }
                        });
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let enabled = match dialog {
                        DatasetDialog::Scan => {
                            self.include_bundled_schemas || self.use_custom_schemas
                        }
                        DatasetDialog::Merge => self.merge_paths.len() >= 2,
                        DatasetDialog::Open => !self.open_view_path.trim().is_empty(),
                        DatasetDialog::OpenDataset => {
                            project::is_project_path(Path::new(self.open_path.trim()))
                        }
                        DatasetDialog::SaveDataset | DatasetDialog::Import => unreachable!(),
                        DatasetDialog::Save => {
                            self.open.document.is_some()
                                && !self.open.document_path.trim().is_empty()
                                && !project::is_project_path(Path::new(
                                    self.open.document_path.trim(),
                                ))
                        }
                    };
                    (
                        ui.add_enabled(
                            enabled,
                            egui::Button::new(if matches!(dialog, DatasetDialog::Merge) {
                                "Merge datasets"
                            } else {
                                dialog.label()
                            }),
                        )
                        .clicked(),
                        ui.button("Cancel").clicked(),
                    )
                })
                .inner
            })
            .inner
        });
        let (confirm, cancel) = response.inner;
        if confirm {
            self.dataset_dialog = None;
            self.confirm_dataset_dialog(ctx, dialog);
        } else if cancel || response.should_close() {
            self.dataset_dialog = None;
        }
    }

    pub(super) fn confirm_dataset_dialog(&mut self, ctx: &egui::Context, dialog: DatasetDialog) {
        {
            match dialog {
                DatasetDialog::Scan => self.start_scan(ctx),
                DatasetDialog::Merge => {
                    let paths = self.merge_paths.clone();
                    self.run(ctx, "Merging datasets…", move || {
                        Ok(Finished::Merged(Dataset::append_files(&paths)?))
                    });
                }
                DatasetDialog::Open => {
                    let path = PathBuf::from(self.open_view_path.trim());
                    self.opening_replaces = false;
                    self.run(ctx, "Opening view…", move || {
                        let (doc, revision, workspace) = project::open_document(&path)?;
                        Ok(Finished::Opened(doc, Box::new(revision), workspace))
                    });
                }
                DatasetDialog::OpenDataset => {
                    let path = PathBuf::from(self.open_path.trim());
                    self.open_dataset_file(ctx, &path, false);
                }
                DatasetDialog::SaveDataset | DatasetDialog::Import => unreachable!(),
                DatasetDialog::Save => {
                    if let Some(doc) = self.open.document.clone() {
                        self.saving_form = self
                            .open
                            .revision
                            .as_ref()
                            .and_then(|revision| project::saved_form(&doc, revision).ok());
                        let path = PathBuf::from(self.open.document_path.trim());
                        self.run(ctx, "Saving view…", move || {
                            doc.save(&path)?;
                            Ok(Finished::Saved)
                        });
                    }
                }
            }
        }
    }

    pub(super) fn save_dataset(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let (Some(doc), Some(revision)) =
            (self.open.document.as_ref(), self.open.revision.as_ref())
        else {
            return;
        };
        let Some(mut path) = choose_path(
            parent,
            &self.open.project_path,
            "Save dataset",
            PathDialog::Save(project::EXTENSION),
        ) else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(project::EXTENSION);
            if path.exists() {
                self.show_error(anyhow::anyhow!(
                    "{} already exists. Select the .swb file explicitly to replace it.",
                    path.display()
                ));
                return;
            }
        }
        if !project::is_project_path(&path) {
            self.show_error(anyhow::anyhow!("Use a .swb filename to save a dataset"));
            return;
        }
        let doc = doc.clone();
        let revision = Arc::clone(revision);
        if let Some(other) = self.other_dataset_of(&path) {
            let error = format!(
                "{} is open too, from that file. Close it first, or save under another name",
                other.title()
            );
            self.show_error(anyhow::anyhow!(error));
            return;
        }
        self.saving_form = project::saved_form(&doc, &revision).ok();
        self.run(ctx, "Saving dataset…", move || {
            project::save(&path, &doc, &revision)?;
            Ok(Finished::DatasetSaved(path))
        });
    }

    /// What evaluating calculated columns reads: the dataset, and the scan
    /// dialog's schemas if they can be read (or why not).
    #[allow(clippy::type_complexity)]
    pub(super) fn evaluation_inputs(
        &self,
    ) -> Option<(PathBuf, Arc<Revision>, Option<Config>, Option<String>)> {
        let revision = self.open.revision.clone()?;
        let workspace = self.open.document.as_ref()?.workspace.clone();
        let custom = self.use_custom_schemas && !self.schemas.trim().is_empty();
        let schemas = (custom || self.include_bundled_schemas)
            .then(|| {
                let path = Path::new(self.schemas.trim());
                if custom && !path.exists() && !self.include_bundled_schemas {
                    return None;
                }
                Some(Config::for_scan(
                    (custom && path.exists()).then_some(path),
                    self.include_bundled_schemas,
                ))
            })
            .flatten();
        let (schemas, unread) = match schemas {
            Some(Ok(config)) => (Some(config), None),
            Some(Err(error)) => (None, Some(format!("{error:#}"))),
            None => (None, None),
        };
        Some((workspace, revision, schemas, unread))
    }

    /// Recompute per-source calculated columns from each source's current
    /// metadata and, for statistics such as mean(), its readings. This reads
    /// data, so it runs in the background. Calculations in the scan dialog's
    /// schemas are used too, so one added or changed after scanning applies
    /// without a rescan.
    pub(super) fn evaluate_columns(&mut self, ctx: &egui::Context) {
        let Some((workspace, revision, schemas, unread)) = self.evaluation_inputs() else {
            return;
        };
        self.run_query(ctx, "Evaluating calculated columns…", move || {
            let evaluation = crate::calculated::plan(&workspace, &revision, schemas.as_ref())?;
            Ok(Finished::ColumnsEvaluated {
                revision: revision.id.clone(),
                evaluation,
                unread,
            })
        });
    }

    #[cfg(test)]
    pub(super) fn evaluate_columns_now(&mut self) {
        let Some((workspace, revision, schemas, unread)) = self.evaluation_inputs() else {
            return;
        };
        match crate::calculated::plan(&workspace, &revision, schemas.as_ref()) {
            Ok(evaluation) => self.finish_evaluation(&revision.id, evaluation, unread),
            Err(error) => self.show_error(error),
        }
    }

    /// Store an evaluation's calculations and values, unless the dataset
    /// changed while it ran.
    pub(super) fn finish_evaluation(
        &mut self,
        revision_id: &str,
        evaluation: crate::calculated::Evaluation,
        unread: Option<String>,
    ) {
        let Some(revision) = self.open.revision.clone() else {
            return;
        };
        if revision.id != revision_id {
            self.show_error(anyhow::anyhow!(
                "The dataset changed while columns were evaluated. Evaluate columns again."
            ));
            return;
        }
        let stored = revision.sources.iter().all(|source| {
            evaluation.definitions.iter().all(|definition| {
                definition.schema != source.schema.id
                    || definition.version != source.schema.version
                    || definition.columns == source.schema.calculated_columns
            })
        });
        if evaluation.changes() || !stored {
            let assignments: Vec<_> = evaluation
                .assignments
                .iter()
                .map(|(key, name, value)| (key.as_str(), name.as_str(), value.as_str()))
                .collect();
            if let Err(error) = self.apply_source_edit(SourceEdit::Calculate {
                definitions: &evaluation.definitions,
                assignments: &assignments,
            }) {
                self.show_error(error);
                return;
            }
        }
        let mut status = evaluation.summary();
        if !stored && !evaluation.changes() {
            status += " The schema files' calculations are now saved with the sources; \
                       save dataset to keep them.";
        }
        if let Some(error) = unread {
            status += &format!(
                " The scan dialog's schemas could not be read, so the calculations saved \
                 with the dataset were used: {error}"
            );
        }
        self.error = evaluation.columns.is_empty() && evaluation.reading_columns.is_empty();
        self.status = status;
    }

    pub(super) fn project_tools(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        parent: &eframe::Frame,
    ) {
        if let (Some(doc), Some(revision)) = (&self.open.document, &self.open.revision) {
            if upas::available(revision) {
                let mut action = None;
                ui.collapsing("UPAS filter summary", |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("CSV path");
                        ui.text_edit_singleline(&mut self.upas_path);
                        if ui.button("Browse input…").clicked() {
                            browse_path(
                                parent,
                                &mut self.upas_path,
                                "Open UPAS filter summary",
                                PathDialog::Open(&["csv"]),
                            );
                        }
                        if ui.button("Browse output…").clicked() {
                            browse_path(
                                parent,
                                &mut self.upas_path,
                                "Save UPAS filter summary",
                                PathDialog::Save("csv"),
                            );
                        }
                        if ui.button("Save UPAS filter summary").clicked() {
                            action = Some("save");
                        }
                        if ui.button("Load UPAS filter summary").clicked() {
                            action = Some("load");
                        }
                    });
                });
                let path = PathBuf::from(self.upas_path.trim());
                match action {
                    Some(action)
                        if !path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("csv")) =>
                    {
                        self.show_error(anyhow::anyhow!(
                            "Choose a .csv path to {action} the UPAS filter summary"
                        ));
                    }
                    Some("save") => {
                        let revision = Arc::clone(revision);
                        let doc = doc.clone();
                        self.run_query(ctx, "Saving UPAS filter summary…", move || {
                            Ok(Finished::UpasSaved(upas::export(&doc, &revision, &path)?))
                        });
                    }
                    Some("load") => {
                        let revision = Arc::clone(revision);
                        self.run_query(ctx, "Loading UPAS filter summary…", move || {
                            Ok(Finished::UpasLoaded(upas::load(&revision, &path)?))
                        });
                    }
                    _ => {}
                }
            }
        }
        ui.collapsing("Propose a schema from a sample", |ui| {
            egui::Grid::new("proposal")
                .num_columns(1)
                .spacing([14.0, 7.0])
                .show(ui, |ui| {
                    ui.label("Sample CSV / XLSX");
                    ui.end_row();
                    path_field(
                        parent,
                        ui,
                        &mut self.sample,
                        "Choose sample log",
                        PathDialog::Open(&["csv", "xlsx"]),
                    );
                    ui.end_row();
                    for (label, field) in [
                        ("Timestamp header", &mut self.timestamp),
                        ("Folder tag names", &mut self.tags),
                        ("CSV delimiter", &mut self.sample_delimiter),
                        ("XLSX sheet (optional)", &mut self.sample_sheet),
                    ] {
                        ui.label(label);
                        ui.end_row();
                        ui.add(egui::TextEdit::singleline(field).desired_width(180.0));
                        ui.end_row();
                    }
                });
            if ui.button("Generate TOML").clicked() {
                let sample = self.sample.clone();
                let timestamp = self.timestamp.trim().to_owned();
                let tags = self
                    .tags
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                let sheet = self.sample_sheet.trim().to_owned();
                let delimiter = self.sample_delimiter.clone();
                self.run(ctx, "Inspecting sample…", move || {
                    let mut chars = delimiter.chars();
                    let delimiter = chars
                        .next()
                        .filter(|_| chars.next().is_none())
                        .context("Enter one CSV delimiter character")?;
                    let sheet = (!sheet.is_empty()).then_some(sheet.as_str());
                    Ok(Finished::Proposed(ingest::propose(
                        Path::new(&sample),
                        &timestamp,
                        tags,
                        sheet,
                        delimiter,
                    )?))
                });
            }
            if !self.proposal.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt("toml")
                    .max_height(190.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.proposal)
                                .code_editor()
                                .desired_width(f32::INFINITY),
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Output TOML");
                    path_field(
                        parent,
                        ui,
                        &mut self.proposal_path,
                        "Save schema",
                        PathDialog::Save("toml"),
                    );
                    if ui.button("Save TOML").clicked() {
                        let path = self.proposal_path.clone();
                        let bytes = self.proposal.clone();
                        self.run(ctx, "Saving schema…", move || {
                            atomic_write(Path::new(&path), bytes.as_bytes())?;
                            Ok(Finished::Saved)
                        });
                    }
                });
            }
        });
    }

    /// Ask which processors' events to mark in a SUMs export with several.
    pub(super) fn processor_dialog(&mut self, ctx: &egui::Context) {
        let mut slot = self.processor_choice.lock().expect("processor choice");
        let Some(choice) = slot.as_mut() else {
            return;
        };
        let mut answer = None;
        egui::Modal::new(egui::Id::new("event_processors")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 48.0).clamp(300.0, 520.0));
            ui.heading("Choose event processors");
            ui.label(&choice.question.path);
            ui.label(
                "This export has events from several processors. Readings inside the events \
                 of the processors you choose are marked in the events column.",
            );
            ui.add_space(4.0);
            for (processor, selected) in choice.question.processors.iter().zip(&mut choice.selected)
            {
                ui.checkbox(
                    selected,
                    format!(
                        "{} — {} event{} in {} mission{}",
                        processor.name,
                        processor.events,
                        if processor.events == 1 { "" } else { "s" },
                        processor.missions,
                        if processor.missions == 1 { "" } else { "s" },
                    ),
                );
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let any = choice.selected.iter().any(|selected| *selected);
                if ui
                    .add_enabled(any, egui::Button::new("Use selected"))
                    .on_disabled_hover_text("Choose at least one processor")
                    .clicked()
                {
                    answer = Some(Some(
                        choice
                            .question
                            .processors
                            .iter()
                            .zip(&choice.selected)
                            .filter(|(_, selected)| **selected)
                            .map(|(processor, _)| processor.name.clone())
                            .collect(),
                    ));
                }
                if ui.button("Cancel scan").clicked() {
                    answer = Some(None);
                }
            });
        });
        if let Some(answer) = answer {
            if let Some(choice) = slot.take() {
                let _ = choice.reply.send(answer);
            }
        }
    }

    /// Settings → Background memory: the cap on what views not on screen
    /// keep, saved with the app's settings when the window closes.
    pub(super) fn memory_settings(&mut self, ctx: &egui::Context) {
        if !self.show_memory_settings {
            return;
        }
        const MB: usize = 1024 * 1024;
        #[derive(Clone, Copy, PartialEq)]
        enum Choice {
            Automatic,
            Custom,
            Off,
        }
        let automatic = background::automatic_limit();
        let total = background::total_memory();
        let current = self.app_settings.background_memory_mb;
        let mut choice = match current {
            None => Choice::Automatic,
            Some(0) => Choice::Off,
            Some(_) => Choice::Custom,
        };
        let mut megabytes = current
            .filter(|&megabytes| megabytes > 0)
            .unwrap_or(((automatic + MB / 2) / MB) as u64);
        let largest = total.map_or(65_536, |bytes| (bytes / MB as u64).max(64));
        let modal = egui::Modal::new(egui::Id::new("memory_settings")).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.heading("Background memory");
            ui.label(
                "Views you are not looking at keep their prepared table and plot, so that \
                 going back to them shows them at once. The least recently viewed are \
                 dropped first when this memory is full, and prepared again when shown; a \
                 table or plot larger than half of it is not kept.",
            );
            ui.add_space(6.0);
            let memory = total.map_or_else(
                || "this computer’s memory".to_owned(),
                |bytes| format!("{} of memory", background::describe(bytes as usize)),
            );
            ui.radio_value(
                &mut choice,
                Choice::Automatic,
                format!(
                    "Automatic: {} (a tenth of {memory}, between 512 MB and 4 GB)",
                    background::describe(automatic)
                ),
            );
            ui.horizontal(|ui| {
                ui.radio_value(&mut choice, Choice::Custom, "Custom");
                let response = ui.add_enabled(
                    choice == Choice::Custom,
                    egui::DragValue::new(&mut megabytes)
                        .range(64..=largest)
                        .speed(16.0)
                        .suffix(" MB"),
                );
                if response.gained_focus() || response.drag_started() {
                    choice = Choice::Custom;
                }
            });
            ui.radio_value(
                &mut choice,
                Choice::Off,
                "Off: keep only the view on screen",
            );
            ui.add_space(6.0);
            let (shared, shared_bytes, counts) = {
                let plots = self.shared_plots.lock();
                (plots.len(), plots.bytes(), plots.counts())
            };
            ui.weak(format!(
                "Kept now: {} {} of background tabs, and {} prepared {} shared by tabs and \
                 figures: about {} of {}.",
                self.background.len(),
                if self.background.len() == 1 {
                    "table or plot"
                } else {
                    "tables and plots"
                },
                shared,
                if shared == 1 { "plot" } else { "plots" },
                background::describe(self.background.bytes() + shared_bytes),
                background::describe(self.background.limit()),
            ));
            ui.weak("This is in addition to the view on screen and the dataset’s shared caches.");
            ui.weak(format!(
                "Since the app started: {} {} prepared, and {} taken from the shared plots \
                 instead of preparing again.",
                counts.prepared,
                if counts.prepared == 1 {
                    "plot"
                } else {
                    "plots"
                },
                counts.reused,
            ));
            ui.button("Close").clicked()
        });
        let chosen = match choice {
            Choice::Automatic => None,
            Choice::Custom => Some(megabytes),
            Choice::Off => Some(0),
        };
        if chosen != current {
            self.app_settings.background_memory_mb = chosen;
            self.background
                .set_limit(self.app_settings.background_limit());
        }
        if modal.inner || modal.should_close() {
            self.show_memory_settings = false;
            if let Err(error) = self.app_settings.save() {
                self.status = format!("{error:#}");
                self.error = true;
            }
        }
    }
}

impl Desktop {
    /// Settings → Assistant…: the model the Assistant section asks.
    pub(super) fn assistant_settings(&mut self, ctx: &egui::Context) {
        use crate::assistant::connection::{Provider, ANTHROPIC_URL};
        if !self.show_assistant_settings {
            return;
        }
        let settings = &mut self.app_settings.assistant;
        let session_key = &mut self.assistant_key;
        let local = &mut self.local_models;
        let mut local_action = None;
        let height = ctx.screen_rect().height() - 140.0;
        let modal = egui::Modal::new(egui::Id::new("assistant_settings")).show(ctx, |ui| {
            ui.set_width(640.0);
            ui.heading("Assistant");
            egui::ScrollArea::vertical()
                .max_height(height.max(200.0))
                .show(ui, |ui| {
                    ui.label(
                "The Assistant section of a view can ask a language model for steps, which \
                 the app checks before you apply them. The model is sent the view's columns, \
                 their types and units, metadata values such as site names, and the view's \
                 steps: never its readings.",
            );
                    ui.add_space(6.0);
                    let connection = &mut settings.connection;
                    ui.horizontal(|ui| {
                        for provider in [Provider::OpenAiCompatible, Provider::Anthropic] {
                            ui.radio_value(&mut connection.provider, provider, provider.label());
                        }
                    });
                    egui::Grid::new("assistant_connection")
                        .num_columns(2)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            ui.label("Address");
                            ui.vertical(|ui| {
                                let hint = match connection.provider {
                                    Provider::OpenAiCompatible => "http://localhost:8080/v1",
                                    Provider::Anthropic => ANTHROPIC_URL,
                                };
                                ui.add(
                                    egui::TextEdit::singleline(&mut connection.url)
                                        .hint_text(hint)
                                        .desired_width(300.0),
                                );
                                if connection.provider == Provider::OpenAiCompatible {
                                    ui.horizontal_wrapped(|ui| {
                                        for (name, url) in [
                                            ("llama.cpp", "http://localhost:8080/v1"),
                                            ("Ollama", "http://localhost:11434/v1"),
                                            ("LM Studio", "http://localhost:1234/v1"),
                                        ] {
                                            if ui.small_button(name).clicked() {
                                                connection.url = url.into();
                                            }
                                        }
                                    });
                                }
                            });
                            ui.end_row();
                            ui.label("Model");
                            ui.add(
                                egui::TextEdit::singleline(&mut connection.model)
                                    .hint_text("Its name, as the server lists it")
                                    .desired_width(300.0),
                            );
                            ui.end_row();
                            ui.label("API key");
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label("From the environment variable");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut connection.key_variable)
                                            .hint_text(match connection.provider {
                                                Provider::Anthropic => "ANTHROPIC_API_KEY",
                                                Provider::OpenAiCompatible => "none needed",
                                            })
                                            .desired_width(160.0),
                                    );
                                });
                                if !connection.key_variable.trim().is_empty() {
                                    ui.weak(if connection.key_from_environment().is_some() {
                                        "It is set."
                                    } else {
                                        "It is not set in the environment the app started in."
                                    });
                                }
                                ui.horizontal(|ui| {
                                    ui.label("or for this session only");
                                    ui.add(
                                        egui::TextEdit::singleline(session_key)
                                            .password(true)
                                            .desired_width(160.0),
                                    );
                                });
                                ui.weak("Keys are never saved by the app.");
                            });
                            ui.end_row();
                            ui.label("Corrections");
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut connection.corrections).range(0..=5),
                                );
                                ui.weak("times a reply that does not fit is sent back");
                            });
                            ui.end_row();
                            ui.label("Time limit");
                            ui.add(
                                egui::DragValue::new(&mut connection.timeout_seconds)
                                    .range(10..=3600)
                                    .suffix(" s"),
                            );
                            ui.end_row();
                        });
                    if connection.provider == Provider::OpenAiCompatible {
                        ui.separator();
                        local_action = super::local_models_panel::local_models_ui(ui, local);
                        ui.separator();
                        ui.checkbox(
                            &mut connection.constrain,
                            "Ask the server to keep replies to the format (structured output)",
                        );
                    }
                    ui.checkbox(
                        &mut settings.compact_prompt,
                        "Send the compact prompt, without the plot's styling settings",
                    );
                    if settings.connection.provider == Provider::OpenAiCompatible {
                        ui.weak(
                    "The prompt is about 15,000 tokens (11,000 compact). The app starts its \
                     own models with a context of 32,768 tokens. Give a server you run \
                     yourself as much: llama.cpp's server takes -c 32768, Ollama the \
                     OLLAMA_CONTEXT_LENGTH variable, and LM Studio a context length when it \
                     loads a model. A shorter context cuts the prompt.",
                );
                    }
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let close = ui.button("Close").clicked();
                if settings.connection.is_set() && ui.button("Disconnect").clicked() {
                    settings.connection.model.clear();
                }
                close
            })
            .inner
        });
        if let Some(action) = local_action {
            self.run_local_action(ctx, action);
        }
        if modal.inner || modal.should_close() {
            self.show_assistant_settings = false;
            if let Err(error) = self.app_settings.save() {
                self.status = format!("{error:#}");
                self.error = true;
            }
        }
    }
}
