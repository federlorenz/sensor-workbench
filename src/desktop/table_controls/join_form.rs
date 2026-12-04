//! **Join table**: bring columns into the view from a CSV table, matching
//! one of its columns with one of the view's.
use super::column_edits::TableContext;
use super::column_picker;
use super::TableVersion;
use anyhow::{Context, Result};
use eframe::egui;
use sensor_workbench::{
    lookup::LookupFile,
    query::{join_matches, JoinMatches},
    records::ReadCancellation,
    table_view::ColumnEdit,
};
use serde::{Deserialize, Serialize};
use std::sync::{mpsc, Arc};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct JoinForm {
    path: String,
    /// The file's key column, and the view's.
    table_key: String,
    key: String,
    /// The file's columns to bring in.
    columns: Vec<String>,
    #[serde(skip)]
    file: Option<Result<LookupFile, String>>,
    #[serde(skip)]
    check: Option<Check>,
}

/// A check of how the file's keys match the view, made in the background.
struct Check {
    /// The keys and table it was made for.
    made_for: (String, String, TableVersion),
    cancel: Arc<ReadCancellation>,
    state: CheckState,
}

enum CheckState {
    Pending(mpsc::Receiver<Result<JoinMatches>>),
    Done(Result<JoinMatches, String>),
}

impl Drop for Check {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl JoinForm {
    pub(super) fn reset(&mut self) {
        *self = Self {
            path: std::mem::take(&mut self.path),
            ..Self::default()
        };
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        idle: bool,
        table: &TableContext<'_>,
    ) -> Option<Result<ColumnEdit>> {
        ui.label("Table file (CSV)");
        ui.add(
            egui::TextEdit::singleline(&mut self.path)
                .desired_width(f32::INFINITY)
                .hint_text("households.csv"),
        );
        ui.horizontal(|ui| {
            if ui.button("Browse…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_title("Join table")
                    .pick_file()
                {
                    self.path = path.display().to_string();
                    self.load();
                }
            }
            if ui
                .add_enabled(!self.path.trim().is_empty(), egui::Button::new("Load"))
                .clicked()
            {
                self.load();
            }
        });
        let file = match &self.file {
            None => {
                ui.weak(
                    "A table with one row per key, such as households with their stove type, \
                     or devices with their calibration.",
                );
                return None;
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return None;
            }
            Some(Ok(file)) => file,
        };
        ui.weak(format!(
            "{}: {} rows, {} columns",
            file.name,
            file.row_count(),
            file.headers.len()
        ));
        ui.label("Match its column");
        column_picker(ui, "join_table_key", &mut self.table_key, &file.headers);
        // A view column of the same name is the likely match.
        if !table.columns.contains(&self.key) && table.columns.contains(&self.table_key) {
            self.key = self.table_key.clone();
        }
        ui.label("with the view's column");
        column_picker(ui, "join_view_key", &mut self.key, table.columns);
        ui.label("Bring in");
        for header in &file.headers {
            if *header == self.table_key {
                continue;
            }
            let clashes = table.columns.contains(header);
            let mut chosen = self.columns.contains(header);
            let response = ui.add_enabled(!clashes, egui::Checkbox::new(&mut chosen, header));
            if clashes {
                response.on_disabled_hover_text(
                    "The view has a column of this name already. Rename it in the file to bring \
                     it in.",
                );
            } else if response.changed() {
                if chosen {
                    self.columns.push(header.clone());
                } else {
                    self.columns.retain(|column| column != header);
                }
            }
        }
        self.columns
            .retain(|column| *column != self.table_key && !table.columns.contains(column));
        let made_for = (self.table_key.clone(), self.key.clone(), table.version);
        if self
            .check
            .as_ref()
            .is_some_and(|check| check.made_for != made_for)
        {
            self.check = None;
        }
        let ready = !self.table_key.is_empty() && !self.key.is_empty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    ready && self.check.is_none(),
                    egui::Button::new("Check matches"),
                )
                .on_hover_text("Count the file's keys found in the view, without joining")
                .clicked()
            {
                self.start_check(table, made_for);
            }
        });
        self.show_check(ui);
        ui.weak(
            "Rows whose key the file lacks get blanks. The file is kept in the step, so the \
             view works without it.",
        );
        let join = ui
            .add_enabled(
                idle && ready && !self.columns.is_empty(),
                egui::Button::new("Join"),
            )
            .clicked();
        join.then(|| self.edit())
    }

    fn load(&mut self) {
        let path = std::path::PathBuf::from(self.path.trim());
        self.check = None;
        self.file = Some(LookupFile::read(&path).map_err(|error| format!("{error:#}")));
        if let Some(Ok(file)) = &self.file {
            // Match on the first column, and bring in the rest, until chosen.
            if !file.headers.contains(&self.table_key) {
                self.table_key = file.headers[0].clone();
            }
            self.columns = file
                .headers
                .iter()
                .filter(|header| **header != self.table_key)
                .cloned()
                .collect();
        }
    }

    fn edit(&self) -> Result<ColumnEdit> {
        let file = self
            .file
            .as_ref()
            .and_then(|file| file.as_ref().ok())
            .context("Load a table file first")?;
        // Keep the file's column order.
        let columns: Vec<String> = file
            .headers
            .iter()
            .filter(|header| self.columns.contains(header))
            .cloned()
            .collect();
        Ok(ColumnEdit::Join {
            key: self.key.clone(),
            table: Box::new(file.table(&self.table_key, &columns)?),
        })
    }

    fn start_check(&mut self, table: &TableContext<'_>, made_for: (String, String, TableVersion)) {
        let joined = match self.file.as_ref().and_then(|file| file.as_ref().ok()) {
            Some(file) => file.keys(&self.table_key),
            None => return,
        };
        let cancel = Arc::new(ReadCancellation::default());
        let (send, receive) = mpsc::channel();
        match joined {
            Err(error) => {
                let _ = send.send(Err(error));
            }
            Ok(joined) => {
                let revision = Arc::clone(table.revision);
                let settings = table.settings.clone();
                let workspace = table.workspace.to_path_buf();
                let keep_alive = table.keep_alive.clone();
                let key = self.key.clone();
                let token = Arc::clone(&cancel);
                std::thread::spawn(move || {
                    let _keep_alive = keep_alive;
                    let result =
                        token.run(|| join_matches(&workspace, &revision, &settings, &key, &joined));
                    let _ = send.send(result);
                });
            }
        }
        self.check = Some(Check {
            made_for,
            cancel,
            state: CheckState::Pending(receive),
        });
    }

    fn show_check(&mut self, ui: &mut egui::Ui) {
        let Some(check) = &mut self.check else {
            return;
        };
        if let CheckState::Pending(receive) = &check.state {
            match receive.try_recv() {
                Ok(result) => {
                    check.state = CheckState::Done(result.map_err(|error| format!("{error:#}")))
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Checking…");
                    });
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    check.state = CheckState::Done(Err("The check stopped.".into()))
                }
            }
        }
        let CheckState::Done(result) = &check.state else {
            return;
        };
        match result {
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            Ok(matches) => {
                ui.label(format!(
                    "{} of the file's {} rows match the view.",
                    matches.matched, matches.rows
                ));
                if !matches.table_examples.is_empty() {
                    ui.weak(format!(
                        "Not in the view: {}",
                        examples(&matches.table_examples, matches.rows - matches.matched)
                    ));
                }
                if matches.unmatched_values > 0 {
                    ui.weak(format!(
                        "{} of the view's {} values have no row, such as {}.",
                        matches.unmatched_values,
                        matches.values,
                        examples(&matches.view_examples, matches.unmatched_values)
                    ));
                }
            }
        }
    }
}

/// `H1, H2 and 3 more`.
fn examples(shown: &[String], total: usize) -> String {
    let list = shown.join(", ");
    match total.saturating_sub(shown.len()) {
        0 => list,
        more => format!("{list} and {more} more"),
    }
}
