//! The scan form, the scan itself and its report: choosing folders and
//! schemas, running the scan in the background, its activity log, the
//! files that need attention and the Scan report tab.
use super::*;

/// The last folder or file of a path, for a dataset's name until it is
/// saved.
pub(super) fn last_part(path: &str) -> String {
    Path::new(path.trim())
        .file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Desktop {
    pub(super) fn scan_options(&mut self, ui: &mut egui::Ui, parent: &eframe::Frame) {
        self.choose_destination(ui);
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.include_bundled_schemas, "Bundled monitor schemas")
                .on_hover_text(format!(
                    "The schemas built into the app: {}",
                    bundled_schemas::summary()
                ));
            if ui
                .small_button("Bundled schemas…")
                .on_hover_text("List the built-in schemas and their columns, or save a copy")
                .clicked()
            {
                self.show_bundled_schemas = true;
            }
            ui.checkbox(&mut self.use_custom_schemas, "Custom schemas");
        });
        let source_width = (ui.available_width() - 220.0).clamp(100.0, 390.0);
        egui::Grid::new("project")
                .num_columns(2)
                .spacing([14.0, 7.0])
                .show(ui, |ui| {
                    browsable_path_input(parent, ui, "Source folder", &mut self.root, source_width, PathDialog::Folder);
                    if self.use_custom_schemas {
                        ui.label("Schema location");
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.schema_folder, true, "Folder");
                            ui.selectable_value(&mut self.schema_folder, false, "TOML file");
                        });
                        ui.end_row();
                        let (label, dialog) = if self.schema_folder {
                            ("Schema folder", PathDialog::Folder)
                        } else {
                            ("Schema TOML", PathDialog::Open(&["toml"]))
                        };
                        browsable_path_input(parent, ui, label, &mut self.schemas, source_width, dialog);
                    }
                    ui.label("Folder tag levels");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.folder_tag_levels)
                            .desired_width(source_width)
                            .hint_text("Use schema defaults"),
                    )
                    .on_hover_text("Enter comma-separated names from the scan root down, such as site, room. Applies on the next scan.");
                    ui.end_row();
                    ui.label("Sources time zone");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.source_time_zone)
                            .desired_width(source_width)
                            .hint_text("Use schema time zone"),
                    )
                    .on_hover_text("IANA time zone for tables and aggregation, such as Africa/Dar_es_Salaam or Europe/London.");
                    ui.end_row();
                    browsable_path_input(parent, ui, "Cache folder", &mut self.cache, source_width, PathDialog::Folder);
                });
        ui.checkbox(&mut self.all_variables, "All variables")
            .on_hover_text("Keep additional source columns as text");
        ui.checkbox(
            &mut self.median_gap_length,
            "Use median gap to calculate length",
        )
        .on_hover_text(
            "Length = distinct timestamps × median positive interval. \
                 Unchecked, Length sums the intervals that are not gaps.",
        );
        ui.checkbox(&mut self.verify_scan_contents, "Verify source contents")
            .on_hover_text("Hash every source file, including files whose size and timestamps match the scan cache.");
        if self.adds_to_open() {
            ui.checkbox(
                &mut self.import_again,
                "Import files already in the dataset again",
            )
            .on_hover_text(
                "When adding to the open dataset, files whose contents (and worksheet or \
                 SUMs mission) are already in it are skipped and listed under Needs \
                 attention. Check this to import them again as new sources.",
            );
        }
        if ui.button("Add metadata tag").clicked() {
            self.scan_metadata.push((String::new(), String::new()));
        }
        if !self.scan_metadata.is_empty() {
            let mut remove = None;
            egui::ScrollArea::vertical()
                .id_salt("scan_metadata_tags")
                .max_height(140.0)
                .show(ui, |ui| {
                    for (index, (name, value)) in self.scan_metadata.iter_mut().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(name)
                                        .hint_text("Tag name")
                                        .desired_width(125.0),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(value)
                                        .hint_text("Tag value")
                                        .desired_width(200.0),
                                );
                                if ui.small_button("Remove").clicked() {
                                    remove = Some(index);
                                }
                            });
                        });
                    }
                });
            if let Some(index) = remove {
                self.scan_metadata.remove(index);
            }
        }
    }

    /// Point the default paths at the user's folders rather than the
    /// working folder, which an app started from Finder, Explorer or a
    /// desktop menu can't write to: the cache in the app's data folder,
    /// saved files in Documents, and the scan form at the unpacked demo.
    pub(super) fn use_user_folders(&mut self) {
        if let Some(data) = app_settings::AppSettings::data_folder() {
            self.cache = data.join("cache").display().to_string();
        }
        if let Some(documents) = app_settings::AppSettings::documents_folder() {
            for path in [
                &mut self.open.project_path,
                &mut self.open.document_path,
                &mut self.table_path,
                &mut self.proposal_path,
            ] {
                *path = documents.join(path.as_str()).display().to_string();
            }
        }
        let demo = crate::demo::folder();
        self.root = demo.join("logs").display().to_string();
        self.schemas = demo.join("schemas.toml").display().to_string();
        self.schema_folder = false;
    }

    pub(super) fn start_scan(&mut self, ctx: &egui::Context) {
        let (root, schemas, cache) = (self.root.clone(), self.schemas.clone(), self.cache.clone());
        let metadata = self.scan_metadata.clone();
        let folder_tag_levels = self.folder_tag_levels.clone();
        let all_variables = self.all_variables;
        let source_time_zone = self.source_time_zone.trim().to_owned();
        let median_gap_length = self.median_gap_length;
        let include_bundled = self.include_bundled_schemas;
        let use_custom = self.use_custom_schemas;
        self.making_from = last_part(&self.root);
        self.run_scan(ctx, PathBuf::from(cache), None, move || {
            // The scan form starts at the demo, unpacked when first scanned.
            let demo = crate::demo::folder();
            if Path::new(&root).starts_with(&demo) || Path::new(&schemas).starts_with(&demo) {
                crate::demo::unpack(&demo)?;
            }
            let source_time_zone = (!source_time_zone.is_empty())
                .then(|| {
                    source_time_zone
                        .parse::<chrono_tz::Tz>()
                        .with_context(|| format!("Unknown IANA time zone {source_time_zone:?}"))
                })
                .transpose()?;
            let config =
                Config::for_scan(use_custom.then(|| Path::new(&schemas)), include_bundled)?
                    .with_folder_tag_levels(&folder_tag_levels)?;
            Ok(ScanSettings {
                root: PathBuf::from(root),
                config,
                metadata,
                all_variables,
                source_time_zone,
                median_gap_length,
            })
        });
    }

    pub(super) fn run_scan(
        &mut self,
        ctx: &egui::Context,
        cache: PathBuf,
        repair: Option<ImportRepair>,
        settings: impl FnOnce() -> Result<ScanSettings> + Send + 'static,
    ) {
        let verify_contents = self.verify_scan_contents;
        // Missions already in the dataset are skipped when appending.
        let known_missions: BTreeSet<String> = self
            .open
            .revision
            .as_ref()
            .filter(|_| repair.is_none() && self.adds_to_open() && !self.import_again)
            .map(|revision| {
                revision
                    .sources
                    .iter()
                    .filter(|source| source.schema.sums_export.is_some())
                    .filter_map(|source| source.tags.get("mission_id"))
                    .map(|id| id.to_uppercase())
                    .collect()
            })
            .unwrap_or_default();
        let pending = Arc::clone(&self.processor_choice);
        let ask_repaint = ctx.clone();
        let repaired = repair.is_some();
        let scan_cache = cache.clone();
        self.run_scan_job(
            ctx,
            cache,
            repaired,
            "Scanning source logs…",
            move |cancellation, progress| {
                let asking = Arc::clone(cancellation);
                // Runs on the scan thread: show the question and wait for the answer.
                let choose_processors =
                    move |question: &ingest::ProcessorQuestion| -> Result<Vec<String>> {
                        let (reply, answer) = mpsc::channel();
                        *pending.lock().expect("processor choice") = Some(ProcessorChoice {
                            selected: vec![true; question.processors.len()],
                            question: question.clone(),
                            reply,
                        });
                        ask_repaint.request_repaint();
                        loop {
                            match answer.recv_timeout(std::time::Duration::from_millis(200)) {
                                Ok(Some(chosen)) => return Ok(chosen),
                                Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                                    asking.cancel()
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) if !asking.requested() => {
                                    continue
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => {}
                            }
                            pending.lock().expect("processor choice").take();
                            ask_repaint.request_repaint();
                            anyhow::bail!(ingest::ScanCancelled);
                        }
                    };
                let settings = settings()?;
                ingest::scan_with_options(
                    &settings.root,
                    &scan_cache,
                    &settings.config,
                    ingest::ScanOptions {
                        metadata: &settings.metadata,
                        all_variables: settings.all_variables,
                        source_time_zone: settings.source_time_zone,
                        median_gap_length: settings.median_gap_length,
                        repair: repair.as_ref(),
                        verify_contents,
                        choose_processors: Some(&choose_processors),
                        known_missions: Some(&known_missions),
                        mission_progress: Some(progress),
                    },
                    cancellation,
                    progress,
                )
            },
        );
    }

    /// Run a scan, or an import (`produce`) into the scan cache `cache`,
    /// with its progress and cancellation; then add the sources to the open
    /// dataset, unless `repaired`.
    pub(super) fn run_scan_job(
        &mut self,
        ctx: &egui::Context,
        cache: PathBuf,
        repaired: bool,
        status: &str,
        produce: impl FnOnce(
                &Arc<ingest::ScanCancellation>,
                &(dyn Fn(ingest::ScanProgress) + Sync),
            ) -> Result<Revision>
            + Send
            + 'static,
    ) {
        let import_again = self.import_again;
        let active = if !repaired && self.adds_to_open() {
            self.open.revision.clone().map(|revision| {
                (
                    self.open.revision_cache.clone(),
                    revision,
                    self.open.project_workspace.clone(),
                )
            })
        } else {
            None
        };
        let (send, recv) = mpsc::channel();
        self.scan_progress = Some(recv);
        self.scan_log = Some(ScanLog::default());
        let cancellation = Arc::new(ingest::ScanCancellation::default());
        self.scan_cancellation = Some(Arc::clone(&cancellation));
        let repaint = ctx.clone();
        let send = std::sync::Mutex::new(send);
        let progress = move |event: ingest::ScanProgress| {
            let _ = send.lock().expect("scan progress").send(event);
            repaint.request_repaint();
        };
        self.run(ctx, status, move || {
            let scan = produce(&cancellation, &progress)?;
            let workspace = cache.canonicalize()?;
            let appended = match active {
                Some((target, current, _keep_alive)) if !scan.sources.is_empty() => {
                    Some(crate::dataset::append_scan(
                        &target,
                        &current,
                        &workspace,
                        &scan,
                        import_again,
                        &cancellation,
                    )?)
                }
                _ => None,
            };
            Ok(Finished::Scanned {
                workspace,
                scan: Box::new(scan),
                repaired,
                appended: appended.map(Box::new),
            })
        });
    }

    pub(super) fn poll_scan_progress(&mut self) {
        if let (Some(progress), Some(log)) = (&self.scan_progress, &mut self.scan_log) {
            for event in progress.try_iter() {
                log.record(event);
            }
        }
    }

    pub(super) fn scan_activity(&self, ui: &mut egui::Ui) {
        let Some(log) = &self.scan_log else { return };
        if self.scan_progress.is_some() {
            if let Some(cancellation) = &self.scan_cancellation {
                if ui
                    .add_enabled(!cancellation.requested(), egui::Button::new("Cancel scan"))
                    .clicked()
                {
                    cancellation.cancel();
                }
                if cancellation.requested() {
                    ui.weak("Cancelling scan…");
                }
            }
            match log.total {
                Some(total) => {
                    // A zip being imported counts by the share of its missions done.
                    let partial: f32 = log
                        .missions
                        .values()
                        .map(|&(done, all)| done as f32 / all.max(1) as f32)
                        .sum();
                    let fraction = (log.completed as f32 + partial) / total.max(1) as f32;
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .text(format!("{} / {total} files processed", log.completed)),
                    );
                    match log.active_files.as_slice() {
                        [] => {}
                        [path] => {
                            let label = match log.missions.get(path) {
                                Some((done, all)) => format!("{path} · {done} / {all} missions"),
                                None => path.clone(),
                            };
                            ui.add(egui::Label::new(&label).truncate())
                                .on_hover_text(label);
                        }
                        paths => {
                            ui.label(format!("Processing {} files…", paths.len()))
                                .on_hover_text(paths.join("\n"));
                        }
                    }
                }
                None => {
                    ui.weak("Discovering supported files…");
                }
            }
        }
        ui.collapsing("Scan log", |ui| {
            if log.omitted > 0 {
                ui.weak(format!("{} earlier entries omitted", log.omitted));
            }
            egui::ScrollArea::vertical()
                .max_height(150.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in &log.lines {
                        ui.label(line);
                    }
                });
        });
    }

    pub(super) fn report(&mut self, ui: &mut egui::Ui) {
        let scan = self
            .open
            .repaired_revision
            .as_ref()
            .or(self.open.latest_scan.as_ref());
        let can_review = scan.is_some() || self.open.project_workspace.is_none();
        let (cache, revision) = if let Some((cache, revision)) = scan {
            (cache.clone(), Arc::clone(revision))
        } else if let Some(revision) = &self.open.revision {
            (self.open.revision_cache.clone(), Arc::clone(revision))
        } else {
            return;
        };
        if !self.open.sources_open && ui.button("Show Sources").clicked() {
            self.open.sources_open = true;
            self.open.tab = Tab::Sources;
        }
        if self.open.repaired_revision.is_some() && !revision.sources.is_empty() {
            ui.label("Open the repaired revision as a new dataset. Save your current dataset before switching.");
            if ui.button("Open repaired revision").clicked() {
                let doc = Document::new(cache.clone(), revision.id.clone());
                self.open.repaired_revision = None;
                self.open.view_displays.clear();
                self.open.plot_controls.clear();
                self.open.plot_display = plot_display::PlotDisplay::default();
                self.open.hidden_views.clear();
                self.start_document(doc, (*revision).clone());
                self.open.tab = Tab::Sources;
                return;
            }
        }
        if self.open.latest_scan.is_some() && self.open.repaired_revision.is_none() {
            ui.label("Latest scan");
        }
        let rows: usize = revision
            .sources
            .iter()
            .flat_map(|s| &s.shards)
            .map(|shard| shard.rows)
            .sum();
        ui.heading(format!(
            "{} sources · {} records",
            revision.sources.len(),
            rows
        ));
        ui.weak(format!("Revision {}", &revision.id[..12]));
        egui::ScrollArea::vertical().show(ui, |ui| {
            if !revision.issues.is_empty() {
                ui.heading("Needs attention");
            }
            for issue in &revision.issues {
                ui.strong(&issue.path);
                ui.label(&issue.detail);
                if let (Some(input), Some(_), true) =
                    (&issue.input, &revision.scan_settings, can_review)
                {
                    ui.push_id((&input.file, &input.sheet, "issue"), |ui| {
                        if ui.button("Review import").clicked() {
                            self.select_attention(input.clone(), &revision);
                        }
                    });
                }
                ui.separator();
            }
            if !revision.import_decisions.is_empty() {
                ui.collapsing("File import settings", |ui| {
                    for repair in &revision.import_decisions {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(repair.input.file.display().to_string());
                            if let Some(sheet) = &repair.input.sheet {
                                ui.label(sheet);
                            }
                            if !can_review {
                                return;
                            }
                            ui.push_id(
                                (&repair.input.file, &repair.input.sheet, "override"),
                                |ui| {
                                    if ui.button("Review settings").clicked() {
                                        self.select_attention(repair.input.clone(), &revision);
                                    }
                                },
                            );
                        });
                    }
                });
            }
            for source in &revision.sources {
                ui.label(format!(
                    "{} · {} v{} · {}",
                    records::source_label(source),
                    source.schema.id,
                    source.schema.version,
                    source
                        .tags
                        .iter()
                        .map(|(tag, value)| format!("{tag}={value}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        });
    }

    pub(super) fn show_attention_dialog(&mut self, ctx: &egui::Context) {
        if self.open.attention.is_none() {
            return;
        }
        let scan = self
            .open
            .repaired_revision
            .as_ref()
            .or(self.open.latest_scan.as_ref());
        let (cache, revision) = if let Some((cache, revision)) = scan {
            (cache.clone(), Arc::clone(revision))
        } else if let Some(revision) = &self.open.revision {
            (self.open.revision_cache.clone(), Arc::clone(revision))
        } else {
            return;
        };
        if let Some(settings) = &revision.scan_settings {
            self.attention_dialog(ctx, cache, settings);
        }
    }

    pub(super) fn select_attention(&mut self, input: ScanInput, revision: &Revision) {
        let (schema, offset, zone, accept_unset_clock) = revision
            .import_decisions
            .iter()
            .find(|repair| repair.input == input)
            .and_then(|repair| match &repair.decision {
                Some(ImportDecision::UseSettings {
                    schema,
                    utc_offset_minutes,
                    time_zone,
                    accept_unset_clock,
                }) => Some((
                    schema.clone(),
                    utc_offset_minutes
                        .map(|offset| offset.to_string())
                        .unwrap_or_default(),
                    time_zone.map(|zone| zone.to_string()).unwrap_or_default(),
                    *accept_unset_clock,
                )),
                _ => None,
            })
            .unwrap_or_default();
        let clock_unset = revision
            .issues
            .iter()
            .any(|issue| issue.clock_unset && issue.input.as_ref() == Some(&input));
        self.open.attention = Some(AttentionForm {
            input,
            clock_unset: clock_unset || accept_unset_clock,
            accept_unset_clock,
            schema,
            offset,
            zone,
            checks: Vec::new(),
            draft_timestamp: String::new(),
            draft_delimiter: ",".into(),
            draft_header_row: 1,
            draft_data_row: 2,
            draft_toml: None,
            preview: None,
        });
    }

    pub(super) fn attention_dialog(
        &mut self,
        ctx: &egui::Context,
        cache: PathBuf,
        settings: &ScanSettings,
    ) {
        let Some(form) = &mut self.open.attention else {
            return;
        };
        let is_excel = form
            .input
            .file
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"));
        let mut check = None;
        let mut draft = false;
        let reply = egui::Modal::new(egui::Id::new("import_attention")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 48.0).clamp(300.0, 620.0));
            ui.heading("Review import");
            ui.label(form.input.file.display().to_string());
            if let Some(sheet) = &form.input.sheet {
                ui.label(format!("Worksheet: {sheet}"));
            }
            ui.add_enabled_ui(self.job.is_none(), |ui| {
                let before = form.schema.clone();
                egui::ComboBox::from_label("Schema")
                    .selected_text(form.schema.as_ref().map_or_else(
                        || "Automatic".into(),
                        |(id, version)| format!("{id} v{version}"),
                    ))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut form.schema, None, "Automatic");
                        for schema in &settings.config.schemas {
                            if (!is_excel && schema.sheet.is_none())
                                || (is_excel
                                    && form.input.sheet.as_ref().is_some_and(|sheet| {
                                        schema.sheet.as_ref().is_none_or(|target| target == sheet)
                                    }))
                            {
                                ui.selectable_value(
                                    &mut form.schema,
                                    Some((schema.id.clone(), schema.version)),
                                    format!("{} v{}", schema.id, schema.version),
                                );
                            }
                        }
                    });
                if before != form.schema {
                    form.preview = None;
                }
                ui.horizontal(|ui| {
                    ui.label("IANA time zone");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut form.zone)
                                .desired_width(175.0)
                                .hint_text("e.g. Europe/London"),
                        )
                        .changed()
                    {
                        form.checks.clear();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("UTC offset (minutes)");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut form.offset)
                                .desired_width(135.0)
                                .hint_text("Schema default"),
                        )
                        .changed()
                    {
                        form.checks.clear();
                    }
                });
                ui.weak("Applies to timestamps without an explicit time zone.");
                if form.clock_unset || form.accept_unset_clock {
                    ui.checkbox(
                        &mut form.accept_unset_clock,
                        "Include timestamps before 2000",
                    );
                }
            });
            let available = self.job.is_none() && (!is_excel || form.input.sheet.is_some());
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(available, egui::Button::new("Check all schemas"))
                    .clicked()
                {
                    check = Some(None);
                }
                if ui
                    .add_enabled(
                        available && form.schema.is_some(),
                        egui::Button::new("Test selected schema"),
                    )
                    .clicked()
                {
                    check = Some(form.schema.clone());
                }
            });
            if !form.checks.is_empty() {
                egui::ScrollArea::vertical()
                    .id_salt("schema_checks")
                    .max_height(125.0)
                    .show(ui, |ui| {
                        for schema in &form.checks {
                            ui.strong(format!("{} v{}", schema.id, schema.version));
                            match &schema.result {
                                Ok(rows) => {
                                    ui.label(format!("{rows} sample records passed"));
                                }
                                Err(reason) => {
                                    ui.label(reason);
                                }
                            }
                        }
                    });
            }
            ui.collapsing("Draft a schema from this file", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Timestamp header");
                    ui.text_edit_singleline(&mut form.draft_timestamp);
                    if !is_excel {
                        ui.label("CSV delimiter");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.draft_delimiter)
                                .desired_width(32.0),
                        );
                    }
                });
                if !is_excel {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Header row");
                        ui.add(
                            egui::DragValue::new(&mut form.draft_header_row)
                                .range(1..=u32::MAX - 1),
                        );
                        ui.label("First data row");
                        ui.add(egui::DragValue::new(&mut form.draft_data_row).range(2..=u32::MAX));
                    });
                }
                draft = ui
                    .add_enabled(
                        available && !form.draft_timestamp.trim().is_empty(),
                        egui::Button::new("Generate draft TOML"),
                    )
                    .clicked();
                if let Some(toml) = &form.draft_toml {
                    if ui.button("Copy draft TOML").clicked() {
                        ui.ctx().copy_text(toml.clone());
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("schema_draft")
                        .max_height(105.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut toml.as_str())
                                    .code_editor()
                                    .desired_rows(4),
                            );
                        });
                }
            });
            if let Some(rows) = &form.preview {
                egui::ScrollArea::both()
                    .id_salt("import_preview")
                    .max_height(155.0)
                    .show(ui, |ui| {
                        egui::Grid::new("source_sample")
                            .striped(true)
                            .show(ui, |ui| {
                                for row in rows {
                                    for cell in row {
                                        ui.monospace(cell.chars().take(120).collect::<String>());
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            }
            if self.job.is_some() || self.error {
                ui.label(&self.status);
            }
            if let Some(cancel) = &self.scan_cancellation {
                if ui
                    .add_enabled(!cancel.requested(), egui::Button::new("Cancel scan"))
                    .clicked()
                {
                    cancel.cancel();
                }
            }
            ui.horizontal_wrapped(|ui| {
                let available = self.job.is_none();
                let can_preview = !is_excel || form.input.sheet.is_some();
                let can_apply = can_preview
                    && (form.schema.is_some()
                        || !form.offset.trim().is_empty()
                        || !form.zone.trim().is_empty()
                        || form.accept_unset_clock);
                (
                    ui.add_enabled(available && can_preview, egui::Button::new("Preview rows"))
                        .clicked(),
                    ui.add_enabled(
                        available && can_apply,
                        egui::Button::new("Apply and rescan"),
                    )
                    .clicked(),
                    ui.add_enabled(available, egui::Button::new("Set aside"))
                        .clicked(),
                    ui.add_enabled(available, egui::Button::new("Reset to automatic"))
                        .clicked(),
                    ui.button("Close").clicked(),
                )
            })
            .inner
        });
        let (preview, apply, aside, reset, close) = reply.inner;
        if close || reply.should_close() {
            self.open.attention = None;
        } else if draft {
            let delimiter = form.draft_delimiter.chars().next().unwrap_or(',');
            let timestamp = form.draft_timestamp.trim().to_owned();
            let layout = if is_excel {
                CsvLayout::default()
            } else {
                CsvLayout {
                    header_row: (form.draft_header_row != 1).then_some(form.draft_header_row),
                    data_row: (form.draft_data_row != form.draft_header_row + 1)
                        .then_some(form.draft_data_row),
                    ..Default::default()
                }
            };
            let input = form.input.clone();
            let settings = settings.clone();
            form.draft_toml = None;
            self.run(ctx, "Drafting schema…", move || {
                Ok(Finished::ImportDraft(ingest::propose_for_input(
                    &settings, &input, &timestamp, delimiter, layout,
                )?))
            });
        } else if let Some(selected) = check {
            let (offset, zone) = match form.time_settings() {
                Ok(settings) => settings,
                Err(error) => {
                    self.show_error(error);
                    return;
                }
            };
            let input = form.input.clone();
            let settings = settings.clone();
            self.run(ctx, "Checking schema samples…", move || {
                Ok(Finished::SchemasChecked(ingest::check_schemas(
                    &settings,
                    &input,
                    selected.as_ref(),
                    offset,
                    zone,
                )?))
            });
        } else if preview {
            let (input, schema) = (form.input.clone(), form.schema.clone());
            let settings = settings.clone();
            self.run(ctx, "Reading source preview…", move || {
                Ok(Finished::Inspected(ingest::inspect_input(
                    &settings,
                    &input,
                    schema.as_ref(),
                )?))
            });
        } else if apply || aside || reset {
            let (offset, zone) = if apply {
                match form.time_settings() {
                    Ok(settings) => settings,
                    Err(error) => {
                        self.show_error(error);
                        return;
                    }
                }
            } else {
                (None, None)
            };
            let decision = if apply {
                Some(ImportDecision::UseSettings {
                    schema: form.schema.clone(),
                    utc_offset_minutes: offset,
                    time_zone: zone,
                    accept_unset_clock: form.accept_unset_clock,
                })
            } else if aside {
                Some(ImportDecision::SetAside)
            } else {
                None
            };
            let repair = ImportRepair {
                input: form.input.clone(),
                decision,
            };
            let settings = settings.clone();
            self.run_scan(ctx, cache, Some(repair), || Ok(settings));
        }
    }
}
