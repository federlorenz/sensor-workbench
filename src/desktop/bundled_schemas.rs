//! The schemas built into the app, listed from the scan form: each one's
//! columns, and a copy to save as the start of a custom schema.
use super::{app_settings, choose_path, Desktop, PathDialog};
use eframe::egui;
use sensor_workbench::model::{Config, Kind, MetadataColumn};

/// The bundled schemas by name and version, such as "lascar v1, lcm v1, …",
/// for the scan form's hover text.
pub(super) fn summary() -> String {
    match Config::bundled() {
        Ok(config) => config
            .schemas
            .iter()
            .map(|schema| format!("{} v{}", schema.id, schema.version))
            .collect::<Vec<_>>()
            .join(", "),
        Err(error) => format!("{error:#}"),
    }
}

fn kind(kind: &Kind) -> &'static str {
    match kind {
        Kind::Number => "number",
        Kind::Text => "text",
        Kind::Datetime => "datetime",
    }
}

impl Desktop {
    /// **Bundled schemas…** in the scan form: every built-in schema, its
    /// columns, and **Save a copy…** of the file it is written in.
    pub(super) fn bundled_schemas_dialog(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        if !self.show_bundled_schemas {
            return;
        }
        let schemas = Config::bundled_files();
        let mut save = None;
        let modal = egui::Modal::new(egui::Id::new("bundled_schemas")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 80.0).clamp(320.0, 720.0));
            ui.heading("Bundled schemas");
            ui.label(
                "Built into the app, and used when Bundled monitor schemas is ticked. A file is \
                 matched to the schema whose required columns it has. To change one, save a \
                 copy, edit it (give it another version, or another id), and choose it under \
                 Custom schemas, on its own as a TOML file or in a folder of schemas.",
            );
            ui.add_space(4.0);
            let schemas = match &schemas {
                Ok(schemas) => schemas,
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                    return ui.button("Close").clicked();
                }
            };
            egui::ScrollArea::vertical()
                .max_height((ctx.screen_rect().height() - 220.0).max(160.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, (schema, file, text)) in schemas.iter().enumerate() {
                        egui::CollapsingHeader::new(format!(
                            "{} v{} · {} columns",
                            schema.id,
                            schema.version,
                            schema.fields.len()
                        ))
                        .id_salt(("bundled_schema", index))
                        .show(ui, |ui| {
                            let mut timestamp = format!("Timestamp column: {}", schema.timestamp);
                            if let Some(format) = &schema.timestamp_format {
                                timestamp.push_str(&format!(", written as {format}"));
                            }
                            if let Some(seconds) = schema.sampling_seconds {
                                timestamp.push_str(&format!("; a reading every {seconds} s"));
                            }
                            ui.label(timestamp);
                            if let Some(row) = schema.csv.header_row {
                                ui.label(format!("Column names on row {row}"));
                            }
                            if schema.sums_export.is_some() {
                                ui.label("Reads SUMs export zips: one source per mission.");
                            }
                            egui::Grid::new(("bundled_schema_fields", index))
                                .num_columns(4)
                                .striped(true)
                                .spacing([12.0, 3.0])
                                .show(ui, |ui| {
                                    for heading in ["Column", "In the file", "Type", "Unit"] {
                                        ui.strong(heading);
                                    }
                                    ui.end_row();
                                    for field in &schema.fields {
                                        let name = if field.optional {
                                            format!("{} (optional)", field.name)
                                        } else {
                                            field.name.clone()
                                        };
                                        ui.label(name);
                                        ui.weak(&field.source);
                                        ui.label(kind(&field.kind));
                                        ui.label(&field.unit);
                                        ui.end_row();
                                    }
                                });
                            if !schema.metadata_columns.is_empty() {
                                let columns: Vec<_> = schema
                                    .metadata_columns
                                    .iter()
                                    .map(|column| match column {
                                        MetadataColumn::Name(name) => name.clone(),
                                        MetadataColumn::Typed((name, column_kind))
                                        | MetadataColumn::WithUnit((name, column_kind, _)) => {
                                            format!("{name} ({})", kind(column_kind))
                                        }
                                    })
                                    .collect();
                                ui.label(format!("Metadata columns: {}", columns.join(", ")));
                            }
                            for calculated in &schema.calculated_columns {
                                ui.label(format!(
                                    "Calculated: {} = {}",
                                    calculated.name, calculated.expression
                                ));
                            }
                            if ui
                                .button("Save a copy…")
                                .on_hover_text(format!(
                                    "Save {file}, the schema's file, to edit as a custom schema"
                                ))
                                .clicked()
                            {
                                save = Some((
                                    format!("{} v{}", schema.id, schema.version),
                                    *file,
                                    *text,
                                ));
                            }
                        });
                    }
                });
            ui.separator();
            ui.button("Close").clicked()
        });
        if modal.inner || modal.should_close() {
            self.show_bundled_schemas = false;
        }
        if let Some((name, file, text)) = save {
            let suggested = app_settings::AppSettings::documents_folder()
                .unwrap_or_default()
                .join(file);
            let Some(mut path) = choose_path(
                parent,
                &suggested.to_string_lossy(),
                &format!("Save a copy of {name}"),
                PathDialog::Save("toml"),
            ) else {
                return;
            };
            if path.extension().is_none() {
                path.set_extension("toml");
            }
            match std::fs::write(&path, text) {
                Ok(()) => {
                    self.status = format!("Saved a copy of {name} to {}.", path.display());
                    self.error = false;
                }
                Err(error) => self.show_error(anyhow::anyhow!(
                    "Could not save {}: {error}",
                    path.display()
                )),
            }
        }
    }
}
