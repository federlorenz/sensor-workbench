//! The **Form** tab: the Excel file the open dataset's form was written in,
//! to read. Its sheets are listed in the left sidebar.
//!
//! The file comes with the dataset. For one made before datasets kept it,
//! it is read from where the dataset was made from: the form's file, or the
//! server while signed in to it.
use anyhow::Result;
use eframe::egui;
use egui_extras::{Column, TableBuilder};
use odk_workbench::{
    central::Session,
    dataset::{self, Origin, Source},
    form::Form,
    workbook::{Sheet, Workbook},
};
use sensor_workbench::ingest::ScanCancellation;
use std::{path::PathBuf, sync::mpsc, time::Duration};

/// A form's file, read, and where it came from when not the dataset's own.
struct Loaded {
    workbook: Workbook,
    sheets: Vec<Sheet>,
    note: Option<&'static str>,
}

enum State {
    Loading(mpsc::Receiver<Result<Option<Loaded>>>),
    Shown(Loaded),
    /// There is none, and why.
    Missing(String),
}

pub struct FormView {
    origin: Origin,
    dataset: Option<PathBuf>,
    /// Whether a session on the dataset's server was there to ask.
    asked_server: bool,
    state: State,
    sheet: usize,
}

const ROW_HEIGHT: f32 = 20.0;

impl FormView {
    pub fn new(origin: Origin, dataset: Option<PathBuf>, session: Option<Session>) -> Self {
        let asked_server = session.is_some();
        let (send, loading) = mpsc::channel();
        let (from, path) = (origin.clone(), dataset.clone());
        std::thread::spawn(move || {
            let _ = send.send(load(&from, path, session));
        });
        Self {
            origin,
            dataset,
            asked_server,
            state: State::Loading(loading),
            sheet: 0,
        }
    }

    /// Look again once signed in, if the server may have the file.
    pub fn retry(&mut self, session: Option<Session>) {
        if matches!(self.state, State::Missing(_)) && !self.asked_server && session.is_some() {
            *self = Self::new(self.origin.clone(), self.dataset.clone(), session);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let State::Loading(loading) = &self.state else {
            return;
        };
        self.state = match loading.try_recv() {
            Ok(Ok(Some(loaded))) => State::Shown(loaded),
            Ok(Ok(None)) => State::Missing(match &self.origin.source {
                Source::Server { url, .. } if !self.asked_server => format!(
                    "This dataset doesn't have its form's Excel file yet. Sign in to {url} in \
                     the Server tab to see it, or refresh the dataset to keep it."
                ),
                Source::Server { .. } => {
                    "The server has no Excel file for this form: it was made another way.".into()
                }
                _ => "This dataset was made from the form's XML, not its Excel file. To see that, \
                      choose the .xlsx in ODK → Update from export…"
                    .into(),
            }),
            Ok(Err(error)) => State::Missing(format!("{error:#}")),
            Err(mpsc::TryRecvError::Disconnected) => State::Missing("It stopped".into()),
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
        };
    }

    /// The sheets, to choose one.
    pub fn sidebar(&mut self, ui: &mut egui::Ui) {
        self.poll(ui.ctx());
        let State::Shown(loaded) = &self.state else {
            return;
        };
        ui.strong("Sheets");
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            for (index, sheet) in loaded.sheets.iter().enumerate() {
                let rows = sheet.rows.len();
                if ui
                    .selectable_label(self.sheet == index, &sheet.name)
                    .on_hover_text(format!("{rows} row{}", if rows == 1 { "" } else { "s" }))
                    .clicked()
                {
                    self.sheet = index;
                }
            }
        });
        ui.add_space(10.0);
        if ui
            .button("Save a copy…")
            .on_hover_text("Save the form's Excel file, to open or change it elsewhere")
            .clicked()
        {
            let extension = loaded.workbook.extension();
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Excel file", &[extension])
                .set_file_name(format!("{}.{extension}", self.origin.form_id))
                .save_file()
            {
                if let Err(error) = std::fs::write(&path, loaded.workbook.bytes()) {
                    self.state = State::Missing(format!("Could not write {path:?}: {error}"));
                }
            }
        }
    }

    /// The sheet chosen.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.poll(ui.ctx());
        let loaded = match &self.state {
            State::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading the form…");
                });
                return;
            }
            State::Missing(why) => {
                ui.label(why);
                return;
            }
            State::Shown(loaded) => loaded,
        };
        ui.horizontal(|ui| {
            ui.label(format!(
                "{}, version {}",
                self.origin.form_id, self.origin.form_version
            ));
            if let Some(note) = loaded.note {
                ui.weak(note);
            }
        });
        let Some(sheet) = loaded.sheets.get(self.sheet).or(loaded.sheets.first()) else {
            ui.weak("The file has no sheets.");
            return;
        };
        ui.add_space(4.0);
        if sheet.headers.is_empty() {
            ui.weak(format!("The sheet {} is empty.", sheet.name));
            return;
        }
        show_sheet(ui, sheet);
    }
}

fn show_sheet(ui: &mut egui::Ui, sheet: &Sheet) {
    // As wide as what most of it holds, within reason; the rest is cut, and
    // shown in full on hovering.
    let widths: Vec<f32> = (0..sheet.headers.len())
        .map(|column| {
            let longest = sheet
                .rows
                .iter()
                .take(300)
                .map(|(_, cells)| cells[column].chars().count())
                .chain([sheet.headers[column].chars().count()])
                .max()
                .unwrap_or(0);
            (longest as f32 * 7.5 + 12.0).clamp(60.0, 320.0)
        })
        .collect();
    egui::ScrollArea::horizontal()
        .id_salt(("odk_sheet", &sheet.name))
        .show(ui, |ui| {
            let mut table = TableBuilder::new(ui)
                .id_salt(("odk_sheet_table", &sheet.name))
                .striped(true)
                .column(Column::exact(38.0));
            for width in &widths {
                table = table.column(
                    Column::initial(*width)
                        .at_least(32.0)
                        .clip(true)
                        .resizable(true),
                );
            }
            table
                .header(24.0, |mut header| {
                    header.col(|_| {});
                    for name in &sheet.headers {
                        header.col(|ui| {
                            ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate())
                                .on_hover_text(name);
                        });
                    }
                })
                .body(|body| {
                    body.rows(ROW_HEIGHT, sheet.rows.len(), |mut row| {
                        let (number, cells) = &sheet.rows[row.index()];
                        row.col(|ui| {
                            ui.weak(number.to_string());
                        });
                        for cell in cells {
                            row.col(|ui| {
                                if !cell.is_empty() {
                                    let line = cell.lines().next().unwrap_or_default();
                                    ui.add(egui::Label::new(line).truncate())
                                        .on_hover_text(cell);
                                }
                            });
                        }
                    });
                });
        });
}

fn load(
    origin: &Origin,
    dataset: Option<PathBuf>,
    session: Option<Session>,
) -> Result<Option<Loaded>> {
    let kept = match dataset.filter(|path| path.is_file()) {
        Some(path) => dataset::workbook(&path, origin)?,
        None => None,
    };
    let (workbook, note) = match (kept, &origin.source, session) {
        (Some(workbook), ..) => (workbook, None),
        (
            None,
            Source::Files {
                form: Some(path), ..
            },
            _,
        ) if path.is_file() => match Form::read(path)?.workbook {
            Some(workbook) => (workbook, Some("(from the file the dataset was made with)")),
            None => return Ok(None),
        },
        (None, Source::Server { project, form, .. }, Some(session)) => {
            let go = ScanCancellation::default();
            match session.form_workbook(*project, form, &go)? {
                Some(workbook) => (workbook, Some("(the version on the server now)")),
                None => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(Loaded {
        sheets: workbook.sheets()?,
        workbook,
        note,
    }))
}
