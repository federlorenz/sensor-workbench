//! Exporting tables to CSV or Parquet and metadata to CSV, and importing
//! metadata back.
use super::*;

impl Desktop {
    pub(super) fn table_export(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        parent: &eframe::Frame,
    ) {
        let local_time = self
            .revision
            .as_ref()
            .is_some_and(|revision| revision.has_local_time());
        let configured = self
            .active_table_state()
            .filter(|state| local_time || state.settings != Default::default());
        if self.document.is_none() || self.revision.is_none() {
            return;
        }
        let label = if configured.is_some() {
            "Export table view"
        } else {
            "Export imported records"
        };
        ui.label("CSV or Parquet path");
        path_field(
            parent,
            ui,
            &mut self.table_path,
            label,
            PathDialog::SaveTable,
        );
        if ui.button(label).clicked() {
            let path = PathBuf::from(self.table_path.trim());
            self.export_table(ctx, path);
        }
    }

    /// The current table view as a CSV file (its rows and columns as set
    /// up, or the imported records when the table is as imported), or as a
    /// Parquet file with typed columns when the name ends in `.parquet`.
    pub(super) fn export_table(&mut self, ctx: &egui::Context, path: PathBuf) {
        let local_time = self
            .revision
            .as_ref()
            .is_some_and(|revision| revision.has_local_time());
        let configured = self
            .active_table_state()
            .filter(|state| local_time || state.settings != Default::default());
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return;
        };
        let doc = doc.clone();
        let revision = Arc::clone(revision);
        let prepared = self
            .prepared_for_current_view()
            .and_then(|prepared| prepared.result.as_ref().ok())
            .map(|table| Arc::clone(&table.index));
        let workspace = self.project_workspace.clone();
        let parquet = path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("parquet"));
        let settings = self
            .active_table_state()
            .map(|state| state.settings.clone())
            .unwrap_or_default();
        self.run_query(ctx, "Exporting table…", move || {
            let _workspace = workspace;
            if parquet {
                match prepared.as_deref() {
                    Some(TableRows::View(index)) => {
                        index.export_parquet(&doc.workspace, &revision, &path)?
                    }
                    _ => sensor_workbench::query::ViewIndex::new(
                        &doc.workspace,
                        &revision,
                        &settings,
                    )?
                    .export_parquet(&doc.workspace, &revision, &path)?,
                }
            } else if let Some(state) = configured {
                if let Some(TableRows::View(index)) = prepared.as_deref() {
                    index.export_csv(&doc.workspace, &revision, &path)?;
                } else {
                    sensor_workbench::query::ViewIndex::new(
                        &doc.workspace,
                        &revision,
                        &state.settings,
                    )?
                    .export_csv(&doc.workspace, &revision, &path)?;
                }
            } else {
                records::export_csv(&doc, &revision, &path)?;
            }
            Ok(Finished::Exported(path))
        });
    }

    /// The toolbar's export button: ask for the file's name and folder,
    /// suggesting the view's name in the folder last exported to, then
    /// export the table there.
    pub(super) fn export_table_with_dialog(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let name: String = self
            .view_name
            .chars()
            .map(|c| {
                if r#"\/:*?"<>|"#.contains(c) || c.is_control() {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let name = if name.trim().is_empty() {
            "table".to_owned()
        } else {
            name.trim().to_owned()
        };
        let folder = Path::new(self.table_path.trim())
            .parent()
            .filter(|folder| folder.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_default();
        // The format last chosen, by the last export's extension.
        let extension = Path::new(self.table_path.trim())
            .extension()
            .filter(|extension| extension.eq_ignore_ascii_case("parquet"))
            .map_or("csv", |_| "parquet");
        let suggested = folder.join(format!("{name}.{extension}"));
        let Some(mut path) = choose_path(
            parent,
            &suggested.to_string_lossy(),
            "Export table as CSV or Parquet",
            PathDialog::SaveTable,
        ) else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("csv");
        }
        self.table_path = path.to_string_lossy().into_owned();
        self.export_table(ctx, path);
    }

    pub(super) fn export_metadata(&mut self, parent: &eframe::Frame) {
        let Some(revision) = self.revision.clone() else {
            return;
        };
        let Some(mut path) = choose_path(
            parent,
            &self.metadata_path,
            "Export metadata columns",
            PathDialog::Save("csv"),
        ) else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("csv");
            if path.exists() {
                self.show_error(anyhow::anyhow!(
                    "{} already exists. Select the .csv file explicitly to replace it.",
                    path.display()
                ));
                return;
            }
        }
        self.metadata_path = path.to_string_lossy().into_owned();
        match metadata::export(&revision, &path) {
            Ok(count) => {
                self.status = format!(
                    "Exported metadata for {count} sources to {}.",
                    path.display()
                );
                self.error = false;
            }
            Err(error) => self.show_error(error),
        }
    }

    pub(super) fn import_metadata(&mut self, parent: &eframe::Frame) {
        let Some(revision) = self.revision.clone() else {
            return;
        };
        let Some(path) = choose_path(
            parent,
            &self.metadata_path,
            "Import metadata columns",
            PathDialog::Open(&["csv"]),
        ) else {
            return;
        };
        self.metadata_path = path.to_string_lossy().into_owned();
        let result = (|| {
            let plan = metadata::plan_import(&revision, &path)?;
            if !plan.assignments.is_empty() || !plan.new_columns.is_empty() {
                let new_columns: Vec<_> = plan.new_columns.iter().map(String::as_str).collect();
                let assignments: Vec<_> = plan
                    .assignments
                    .iter()
                    .map(|(key, name, value)| (key.as_str(), name.as_str(), value.as_str()))
                    .collect();
                self.apply_source_edit(SourceEdit::SetMetadata {
                    new_columns: &new_columns,
                    assignments: &assignments,
                })?;
            }
            Ok::<_, anyhow::Error>(plan)
        })();
        match result {
            Ok(plan) => {
                let mut status = if plan.assignments.is_empty() && plan.new_columns.is_empty() {
                    "No metadata values changed.".to_owned()
                } else {
                    format!(
                        "Updated {} values in {} sources. Save dataset to keep the changes.",
                        plan.assignments.len(),
                        plan.sources
                    )
                };
                if !plan.new_columns.is_empty() {
                    status += &format!(" Added columns: {}.", plan.new_columns.join(", "));
                }
                if plan.unmatched_rows > 0 {
                    status += &format!(" {} CSV rows matched no source.", plan.unmatched_rows);
                }
                if !plan.ignored_columns.is_empty() {
                    status += &format!(
                        " Ignored columns with reserved or blank names: {}.",
                        plan.ignored_columns.join(", ")
                    );
                }
                self.status = status;
                self.error = false;
            }
            Err(error) => self.show_error(error),
        }
    }
}
