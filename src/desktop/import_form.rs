//! **Dataset → Import CSV or Excel…**: read one file, show each column's
//! inferred type and role to correct, then import it as a scan would.
use super::{browsable_path_input, browse_path, Desktop, Finished, PathDialog};
use anyhow::Context;
use eframe::egui;
use sensor_workbench::ingest::{
    table_import::{
        self, ColumnType, ImportFile, ImportPlan, ImportSettings, Inspection, Layout, Role,
    },
    ScanCancellation,
};
use std::{path::PathBuf, sync::Arc};

/// What the import screen holds between frames.
#[derive(Default)]
pub(super) struct ImportForm {
    pub(super) path: String,
    /// The workbook's worksheets, read when it is chosen.
    sheets: Vec<String>,
    sheet: Option<String>,
    /// The file the worksheets were read from.
    sheets_of: String,
    pub(super) inspection: Option<Arc<Inspection>>,
    pub(super) plan: Option<ImportPlan>,
    /// The layout being edited, used when the file is read again.
    layout: Layout,
    blanks: String,
    datetime_format: String,
    time_zone: String,
    source_time_zone: String,
    settings_path: String,
    /// Saved settings to apply once the file is read again with their layout.
    pending_settings: Option<ImportSettings>,
    pub(super) message: Option<(String, bool)>,
    /// The form started the running job, so its failure is shown here.
    started: bool,
    /// The file was just read: the column grid sizes its rows a frame late.
    fresh: bool,
}

impl ImportForm {
    fn file(&self) -> ImportFile {
        ImportFile {
            path: PathBuf::from(self.path.trim()),
            sheet: self.sheet.clone(),
        }
    }

    /// Show what reading the file found, with the first choices in `plan`;
    /// without, keep the choices, when only the grouping changed.
    pub(super) fn read(&mut self, inspection: Inspection, plan: Option<ImportPlan>) {
        if let Some(mut plan) = plan {
            {
                if let Some(settings) = self.pending_settings.take() {
                    let matched = plan.apply(&settings);
                    self.time_zone = settings
                        .time_zone
                        .map(|zone| zone.to_string())
                        .unwrap_or_default();
                    self.source_time_zone = settings
                        .source_time_zone
                        .map(|zone| zone.to_string())
                        .unwrap_or_default();
                    self.message = Some((
                        format!(
                            "Applied saved settings to {matched} of {} columns.",
                            plan.columns.len()
                        ),
                        false,
                    ));
                }
                self.layout = plan.layout.clone();
                self.blanks = self.layout.blanks.join(", ");
                self.datetime_format = self.layout.datetime_format.clone().unwrap_or_default();
                self.plan = Some(plan);
            }
        }
        self.inspection = Some(Arc::new(inspection));
        self.fresh = true;
    }

    /// The layout as edited.
    fn edited_layout(&self) -> Layout {
        let mut layout = self.layout.clone();
        layout.blanks = self
            .blanks
            .split(',')
            .map(str::trim)
            .filter(|blank| !blank.is_empty())
            .map(str::to_owned)
            .collect();
        let format = self.datetime_format.trim();
        layout.datetime_format = (!format.is_empty()).then(|| format.to_owned());
        layout
    }
}

fn zone(text: &str, label: &str) -> anyhow::Result<Option<chrono_tz::Tz>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<chrono_tz::Tz>()
        .map(Some)
        .map_err(|_| anyhow::anyhow!("{label}: unknown IANA time zone {text:?}"))
}

fn delimiter_label(delimiter: char) -> &'static str {
    match delimiter {
        ',' => "Comma",
        ';' => "Semicolon",
        '\t' => "Tab",
        '|' => "Bar",
        _ => "Other",
    }
}

impl Desktop {
    /// Read the file: detect its layout unless `layout` is given, and
    /// suggest each column's choices; or, with `keep`, read it again for a
    /// new grouping and keep the choices.
    pub(super) fn read_import_file(
        &mut self,
        ctx: &egui::Context,
        layout: Option<Layout>,
        keep: bool,
    ) {
        let form = &mut self.import_form;
        let file = form.file();
        if file.is_excel() && form.sheets_of != form.path {
            match table_import::worksheets(&file.path) {
                Ok(sheets) => {
                    form.sheet = sheets.first().cloned();
                    form.sheets = sheets;
                    form.sheets_of = form.path.clone();
                }
                Err(error) => {
                    form.message = Some((format!("{error:#}"), true));
                    return;
                }
            }
        } else if !file.is_excel() {
            form.sheets.clear();
            form.sheet = None;
            form.sheets_of.clear();
        }
        let file = form.file();
        form.message = None;
        let grouping = keep
            .then(|| form.plan.as_ref().map(ImportPlan::grouping))
            .flatten();
        let kept_layout = form
            .inspection
            .as_ref()
            .map(|inspection| inspection.layout.clone());
        form.started = true;
        self.run(ctx, "Reading the file…", move || {
            let cancellation = ScanCancellation::default();
            Ok(match grouping {
                Some((identifier, sensor)) => {
                    let layout = kept_layout.context("Read the file first")?;
                    let inspection =
                        table_import::inspect(&file, &layout, identifier, sensor, &cancellation)?;
                    Finished::ImportRead(Box::new(inspection), None)
                }
                None => {
                    let (inspection, plan) = table_import::read(&file, layout, &cancellation)?;
                    Finished::ImportRead(Box::new(inspection), Some(Box::new(plan)))
                }
            })
        });
    }

    fn start_import(&mut self, ctx: &egui::Context) {
        let form = &mut self.import_form;
        let Some(mut plan) = form.plan.clone() else {
            return;
        };
        let zones = zone(&form.time_zone, "Timestamps without an offset").and_then(|time_zone| {
            Ok((
                time_zone,
                zone(&form.source_time_zone, "Sources time zone")?,
            ))
        });
        match zones {
            Ok((time_zone, source_time_zone)) => {
                plan.time_zone = time_zone;
                plan.source_time_zone = source_time_zone;
            }
            Err(error) => {
                form.message = Some((format!("{error:#}"), true));
                return;
            }
        }
        let cache = PathBuf::from(self.cache.trim());
        form.started = true;
        form.message = None;
        self.run_scan_job(
            ctx,
            cache.clone(),
            false,
            "Importing the file…",
            move |cancellation, _progress| {
                std::fs::create_dir_all(&cache)?;
                table_import::import(&plan, &cache, cancellation)
            },
        );
    }

    /// The import screen, while **Dataset → Import CSV or Excel…** is open.
    pub(super) fn import_dialog(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let busy = self.job.is_some();
        if !busy && std::mem::take(&mut self.import_form.started) && self.error {
            self.import_form.message = Some((self.status.clone(), true));
        }
        if std::mem::take(&mut self.import_form.fresh) {
            ctx.request_repaint();
        }
        let mut read = None;
        let mut import = false;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::new("import_dialog")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 40.0).clamp(320.0, 1100.0));
            ui.heading("Import CSV or Excel");
            if self.document.is_some() {
                ui.label("The import adds sources to the open dataset.");
            }
            let width = (ui.available_width() - 330.0).clamp(120.0, 520.0);
            ui.add_enabled_ui(!busy, |ui| {
                egui::Grid::new("import_file")
                    .num_columns(2)
                    .spacing([14.0, 7.0])
                    .show(ui, |ui| {
                        ui.label("File");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.import_form.path)
                                    .desired_width(width)
                                    .hint_text("A .csv, .txt, .tsv or .xlsx file"),
                            );
                            if ui.button("Browse…").clicked() {
                                browse_path(
                                    parent,
                                    &mut self.import_form.path,
                                    "Import CSV or Excel",
                                    PathDialog::Open(&["csv", "txt", "tsv", "xlsx"]),
                                );
                            }
                            if ui
                                .add_enabled(
                                    !self.import_form.path.trim().is_empty(),
                                    egui::Button::new("Read file"),
                                )
                                .clicked()
                            {
                                read = Some((None, false));
                            }
                        });
                        ui.end_row();
                        let form = &mut self.import_form;
                        if !form.sheets.is_empty() && form.sheets_of == form.path {
                            ui.label("Worksheet");
                            let before = form.sheet.clone();
                            egui::ComboBox::from_id_salt("import_sheet")
                                .selected_text(form.sheet.clone().unwrap_or_default())
                                .show_ui(ui, |ui| {
                                    for sheet in &form.sheets {
                                        ui.selectable_value(
                                            &mut form.sheet,
                                            Some(sheet.clone()),
                                            sheet,
                                        );
                                    }
                                });
                            if form.sheet != before {
                                read = Some((None, false));
                            }
                            ui.end_row();
                        }
                    });
            });
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(&self.status);
                });
            }
            if let Some((message, error)) = &self.import_form.message {
                if *error {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                } else {
                    ui.label(message);
                }
            }
            let Some(inspection) = self.import_form.inspection.clone() else {
                ui.separator();
                close = ui.button("Cancel").clicked();
                return;
            };
            ui.separator();
            ui.add_enabled_ui(!busy, |ui| {
                if let Some(layout) = self.layout_controls(ui, &inspection) {
                    read = Some((Some(layout), false));
                }
            });
            let Some(plan) = self.import_form.plan.as_mut() else {
                return;
            };
            ui.add_space(4.0);
            let table_height = (ctx.screen_rect().height() - 470.0).clamp(120.0, 520.0);
            egui::ScrollArea::both()
                .id_salt("import_columns")
                .max_height(table_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add_enabled_ui(!busy, |ui| column_grid(ui, plan, &inspection));
                });
            ui.separator();
            let form = &mut self.import_form;
            let plan = form.plan.as_mut().expect("shown above");
            ui.add_enabled_ui(!busy, |ui| {
                egui::Grid::new("import_options")
                    .num_columns(2)
                    .spacing([14.0, 7.0])
                    .show(ui, |ui| {
                        ui.label("Timestamps without an offset are in");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.time_zone)
                                .desired_width(width)
                                .hint_text("UTC"),
                        )
                        .on_hover_text(
                            "IANA time zone of timestamps written without an offset, such as \
                             Europe/London. Timestamps with an offset or Z are read as written.",
                        );
                        ui.end_row();
                        ui.label("Sources time zone");
                        ui.add(
                            egui::TextEdit::singleline(&mut form.source_time_zone)
                                .desired_width(width)
                                .hint_text("Use the timestamps' time zone"),
                        )
                        .on_hover_text(
                            "IANA time zone for tables and aggregation, such as \
                             Africa/Dar_es_Salaam, as when scanning.",
                        );
                        ui.end_row();
                        if plan.grouping().1.is_none() {
                            ui.label("Sensor type");
                            ui.add(
                                egui::TextEdit::singleline(&mut plan.sensor_type)
                                    .desired_width(width),
                            )
                            .on_hover_text(
                                "Without a Sensor column, every source has this sensor type. \
                                 Columns are named after it, such as kitchen_temperature.",
                            );
                            ui.end_row();
                        }
                    });
                if ui.button("Add metadata tag").clicked() {
                    plan.tags.push((String::new(), String::new()));
                }
                let mut remove = None;
                for (index, (name, value)) in plan.tags.iter_mut().enumerate() {
                    ui.push_id(("import_tag", index), |ui| {
                        ui.horizontal(|ui| {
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
                if let Some(index) = remove {
                    plan.tags.remove(index);
                }
            });
            ui.add_enabled_ui(!busy, |ui| {
                egui::Grid::new("import_cache")
                    .num_columns(2)
                    .spacing([14.0, 7.0])
                    .show(ui, |ui| {
                        browsable_path_input(
                            parent,
                            ui,
                            "Cache folder",
                            &mut self.cache,
                            width,
                            PathDialog::Folder,
                        );
                        browsable_path_input(
                            parent,
                            ui,
                            "Settings file",
                            &mut self.import_form.settings_path,
                            width,
                            PathDialog::Save("toml"),
                        );
                    });
                if self.document.is_some() {
                    ui.checkbox(
                        &mut self.import_again,
                        "Import files already in the dataset again",
                    )
                    .on_hover_text(
                        "A file whose contents (and worksheet) are already in the dataset is \
                             skipped and listed under Needs attention. Check this to import it \
                             again as new sources.",
                    );
                }
            });
            let form = &mut self.import_form;
            let plan = form.plan.clone().expect("shown above");
            ui.add_space(4.0);
            ui.label(egui::RichText::new(plan.preview(&inspection)).strong());
            let check = plan.check();
            if let Err(error) = &check {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            }
            ui.separator();
            ui.horizontal(|ui| {
                import = ui
                    .add_enabled(!busy && check.is_ok(), egui::Button::new("Import"))
                    .clicked();
                let has_path = !form.settings_path.trim().is_empty();
                if ui
                    .add_enabled(!busy && has_path, egui::Button::new("Save settings"))
                    .on_hover_text(
                        "Save these choices to the settings file, to import other files written \
                         the same way without correcting them again.",
                    )
                    .clicked()
                {
                    let mut settings = plan.settings();
                    settings.layout = form.edited_layout();
                    let saved = zone(&form.time_zone, "Timestamps without an offset").and_then(
                        |time_zone| {
                            settings.time_zone = time_zone;
                            settings.source_time_zone =
                                zone(&form.source_time_zone, "Sources time zone")?;
                            settings.save(std::path::Path::new(form.settings_path.trim()))
                        },
                    );
                    form.message = Some(match saved {
                        Ok(()) => (
                            format!("Saved settings to {}.", form.settings_path.trim()),
                            false,
                        ),
                        Err(error) => (format!("{error:#}"), true),
                    });
                }
                if ui
                    .add_enabled(!busy && has_path, egui::Button::new("Apply saved settings"))
                    .on_hover_text(
                        "Read the settings file and apply it to the columns with the same names.",
                    )
                    .clicked()
                {
                    match ImportSettings::load(std::path::Path::new(form.settings_path.trim())) {
                        Ok(settings) => {
                            let layout = settings.layout.clone();
                            form.pending_settings = Some(settings);
                            read = Some((Some(layout), false));
                        }
                        Err(error) => form.message = Some((format!("{error:#}"), true)),
                    }
                }
                close = ui.button("Cancel").clicked();
            });
        });
        // Choosing another identifier or sensor column splits the rows
        // differently: read the file again, keeping the choices.
        let regroup = self
            .import_form
            .plan
            .as_ref()
            .zip(self.import_form.inspection.as_ref())
            .is_some_and(|(plan, inspection)| {
                plan.grouping() != (inspection.identifier, inspection.sensor)
            });
        if let Some((layout, keep)) = read {
            self.read_import_file(ctx, layout, keep);
        } else if regroup && !busy {
            self.read_import_file(ctx, None, true);
        }
        if import && !busy {
            self.start_import(ctx);
        } else if close || (modal.should_close() && !busy) {
            self.dataset_dialog = None;
        }
    }

    /// The file's layout, to correct before reading it again. Returns the
    /// layout when **Read again** is clicked.
    fn layout_controls(&mut self, ui: &mut egui::Ui, inspection: &Inspection) -> Option<Layout> {
        let form = &mut self.import_form;
        let mut again = false;
        ui.horizontal_wrapped(|ui| {
            if !inspection.file.is_excel() {
                ui.label("Delimiter");
                egui::ComboBox::from_id_salt("import_delimiter")
                    .selected_text(delimiter_label(form.layout.delimiter))
                    .width(100.0)
                    .show_ui(ui, |ui| {
                        for delimiter in [',', ';', '\t', '|'] {
                            ui.selectable_value(
                                &mut form.layout.delimiter,
                                delimiter,
                                delimiter_label(delimiter),
                            );
                        }
                    });
            }
            ui.label("Header row");
            ui.add(egui::DragValue::new(&mut form.layout.header_row).range(1..=100_000));
            if !inspection.file.is_excel() {
                ui.checkbox(&mut form.layout.decimal_comma, "Decimal comma")
                    .on_hover_text("Numbers are written with a comma for decimals, as 12,5.");
            }
            ui.label("Blank values");
            ui.add(egui::TextEdit::singleline(&mut form.blanks).desired_width(150.0))
                .on_hover_text(
                    "Values that mean blank besides empty cells, separated by commas, ignoring \
                     case, such as NA, -9999.",
                );
            ui.label("Datetime format");
            ui.add(
                egui::TextEdit::singleline(&mut form.datetime_format)
                    .desired_width(130.0)
                    .hint_text("Detected"),
            )
            .on_hover_text(
                "A layout for datetimes this screen doesn't read, tried first, such as \
                 %d/%m/%Y %Hh%M: %Y year, %m month, %d day, %H hour, %M minute, %S second.",
            );
            let edited = form.edited_layout();
            again = ui
                .add_enabled(edited != inspection.layout, egui::Button::new("Read again"))
                .clicked();
        });
        ui.weak(format!(
            "{} · {} rows",
            inspection.file.label(),
            inspection.rows
        ));
        again.then(|| form.edited_layout())
    }
}

/// One row per column: its name in the file, sample values, type, role,
/// name and unit in the dataset, and what will go wrong.
fn column_grid(ui: &mut egui::Ui, plan: &mut ImportPlan, inspection: &Inspection) {
    let mut chosen = None;
    let problems: Vec<_> = (0..plan.columns.len())
        .map(|index| plan.problem(inspection, index))
        .collect();
    egui::Grid::new("import_column_grid")
        .num_columns(7)
        .striped(true)
        .spacing([12.0, 5.0])
        .show(ui, |ui| {
            for heading in [
                "Column",
                "Sample values",
                "Type",
                "Role",
                "Name",
                "Unit",
                "Problems",
            ] {
                ui.strong(heading);
            }
            ui.end_row();
            for (index, (column, problem)) in plan.columns.iter_mut().zip(problems).enumerate() {
                let stats = &inspection.columns[index];
                ui.label(&column.header);
                let mut samples = stats.samples.join(", ");
                if samples.chars().count() > 32 {
                    samples = samples.chars().take(30).collect::<String>() + "…";
                }
                let blanks = if stats.blanks > 0 {
                    format!(" · {} blank", stats.blanks)
                } else {
                    String::new()
                };
                ui.label(egui::RichText::new(format!("{samples}{blanks}")).weak())
                    .on_hover_text(stats.samples.join("\n"));
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt(("import_type", index))
                        .selected_text(column.kind.label())
                        .width(96.0)
                        .show_ui(ui, |ui| {
                            for kind in ColumnType::ALL {
                                ui.selectable_value(&mut column.kind, kind, kind.label());
                            }
                        });
                    if column.kind == ColumnType::Datetime {
                        let format = stats
                            .datetime
                            .as_ref()
                            .map(|(format, _)| format.clone())
                            .unwrap_or_default();
                        column.format.clone_from(&format);
                        ui.weak(table_import::datetime_format_label(format.as_deref()))
                            .on_hover_text("How the datetimes are written");
                    }
                });
                egui::ComboBox::from_id_salt(("import_role", index))
                    .selected_text(column.role.label())
                    .width(110.0)
                    .show_ui(ui, |ui| {
                        for role in Role::ALL {
                            if ui
                                .selectable_value(&mut column.role, role, role.label())
                                .changed()
                            {
                                chosen = Some(index);
                            }
                        }
                    });
                let named = matches!(column.role, Role::Measurement | Role::Metadata);
                // Sized, since a grid cell offers only last frame's width.
                ui.add_enabled_ui(named, |ui| {
                    ui.add_sized([110.0, 20.0], egui::TextEdit::singleline(&mut column.name));
                });
                ui.add_enabled_ui(named, |ui| {
                    ui.add_sized([60.0, 20.0], egui::TextEdit::singleline(&mut column.unit));
                });
                match problem {
                    Some(problem) => {
                        let text = egui::RichText::new(&problem.message)
                            .color(ui.visuals().error_fg_color);
                        let label = ui
                            .allocate_ui(egui::vec2(200.0, 0.0), |ui| {
                                ui.set_max_width(200.0);
                                ui.add(egui::Label::new(text).wrap())
                            })
                            .inner;
                        if !problem.examples.is_empty() {
                            label.on_hover_text(problem.examples.join("\n"));
                        }
                    }
                    None => {
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
    // One timestamp, identifier and sensor column: choosing another makes
    // the old one a measurement.
    if let Some(index) = chosen {
        let role = plan.columns[index].role;
        match role {
            Role::Timestamp => plan.columns[index].kind = ColumnType::Datetime,
            Role::Identifier | Role::Sensor => plan.columns[index].kind = ColumnType::Text,
            _ => {}
        }
        if matches!(role, Role::Timestamp | Role::Identifier | Role::Sensor) {
            for (other, column) in plan.columns.iter_mut().enumerate() {
                if other != index && column.role == role {
                    column.role = Role::Measurement;
                }
            }
        }
    }
}
