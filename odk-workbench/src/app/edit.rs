//! Changing the open dataset's server: **Change on the server…** for a
//! row or every row of a table, **Restore deleted…** and **Add entities…**.
//!
//! Each goes the same way: choose what to do, look at every change from
//! what to what as the server has it now, then send. Nothing is sent before
//! that, and what was sent is said row by row.
use anyhow::{Context, Result};
use eframe::egui;
use odk_workbench::{
    answers,
    central::{NewEntity, Session, SessionEnded, Unsure},
    edits::{self, Entities, Place, Planned, Review, Submissions},
    form::{FieldKind, Form},
};
use sensor_workbench::{desktop::TableReader, ingest::ScanCancellation};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

/// What becomes of a window once drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown {
    Open,
    Closed,
    /// Closed, to refresh the dataset with what was changed.
    Refresh,
}

/// What a window needs to know of the form or list first.
enum Details {
    Form(Box<Form>),
    Properties(Vec<String>),
    /// What was deleted, to restore.
    Deleted(Vec<Planned>),
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Review,
    Comment,
    Answer,
    Label,
    Property,
    Delete,
}

impl Act {
    const SUBMISSIONS: [(Self, &str); 4] = [
        (Self::Review, "Review state"),
        (Self::Comment, "Comment"),
        (Self::Answer, "Change an answer"),
        (Self::Delete, "Delete"),
    ];
    const ENTITIES: [(Self, &str); 3] = [
        (Self::Property, "Change a property"),
        (Self::Label, "Change the label"),
        (Self::Delete, "Delete"),
    ];
}

/// A change as sent: made, or why not.
type Outcome = (usize, Result<(), String>);

enum Stage {
    Loading(mpsc::Receiver<Result<Details>>),
    Choosing,
    Planning {
        planned: mpsc::Receiver<Result<Vec<Planned>>>,
        cancellation: Arc<ScanCancellation>,
        looked_at: Arc<AtomicU64>,
    },
    Preview,
    Sending {
        outcomes: mpsc::Receiver<Outcome>,
        cancellation: Arc<ScanCancellation>,
    },
    Done,
    Failed(String),
}

/// **Change on the server…** and **Restore deleted…**.
pub struct EditWindow {
    session: Session,
    place: Place,
    /// Whether the rows are entities.
    list: bool,
    /// The rows to change; none when restoring.
    table: Option<TableReader>,
    /// The row and column right-clicked, and whether to change only it.
    row: Option<(usize, String)>,
    only_row: bool,
    stage: Stage,
    form: Option<Box<Form>>,
    properties: Vec<String>,
    act: Act,
    review: Review,
    text: String,
    question: Option<Vec<String>>,
    property: Option<String>,
    value: String,
    planned: Vec<Planned>,
    picked: Vec<bool>,
    outcomes: BTreeMap<usize, Result<(), String>>,
    sure: bool,
    message: Option<String>,
}

impl EditWindow {
    /// The window to change the rows of `table`: the one right-clicked, or
    /// all of them.
    pub fn change(
        session: Session,
        place: Place,
        list: bool,
        table: TableReader,
        row: Option<(usize, String)>,
    ) -> Self {
        let (asking, at) = (session.clone(), place.clone());
        let loading = in_background(move || {
            Ok(if list {
                Details::Properties(asking.entity_properties(at.project, &at.name)?)
            } else {
                let go = ScanCancellation::default();
                let definition = asking.definition(at.project, &at.name, &[], &go)?;
                Details::Form(Box::new(definition.form()?))
            })
        });
        let mut window = Self::new(session, place, list, loading);
        window.table = Some(table);
        window.only_row = row.is_some();
        window.row = row;
        window
    }

    /// The window to restore what was deleted.
    pub fn restore(session: Session, place: Place, list: bool) -> Self {
        let (asking, at) = (session.clone(), place.clone());
        let loading = in_background(move || {
            Ok(Details::Deleted(if list {
                edits::deleted_entities(&asking, &at)?
            } else {
                edits::deleted_submissions(&asking, &at)?
            }))
        });
        Self::new(session, place, list, loading)
    }

    fn new(
        session: Session,
        place: Place,
        list: bool,
        loading: mpsc::Receiver<Result<Details>>,
    ) -> Self {
        Self {
            session,
            place,
            list,
            table: None,
            row: None,
            only_row: false,
            stage: Stage::Loading(loading),
            form: None,
            properties: Vec::new(),
            act: if list { Act::Property } else { Act::Review },
            review: Review::Approved,
            text: String::new(),
            question: None,
            property: None,
            value: String::new(),
            planned: Vec::new(),
            picked: Vec::new(),
            outcomes: BTreeMap::new(),
            sure: false,
            message: None,
        }
    }

    fn take_details(&mut self, details: Details) {
        self.stage = Stage::Choosing;
        let column = self.row.as_ref().map(|(_, column)| column.as_str());
        match details {
            Details::Form(form) => {
                // Right-clicking an answer most likely means that one.
                if let Some(question) =
                    column.and_then(|column| answers::question_of_column(&form, column))
                {
                    self.question = Some(question.path.clone());
                    self.act = Act::Answer;
                }
                self.form = Some(form);
            }
            Details::Properties(properties) => {
                if column == Some("label") {
                    self.act = Act::Label;
                }
                self.property = column
                    .and_then(|column| properties.iter().find(|name| *name == column))
                    .cloned();
                self.properties = properties;
            }
            Details::Deleted(planned) => {
                self.picked = vec![false; planned.len()];
                self.planned = planned;
                self.stage = Stage::Preview;
            }
        }
    }

    /// Look at the rows on the server, and plan their changes.
    fn plan(&mut self) {
        let Some(table) = self.table.clone() else {
            return;
        };
        let submissions = match self.act {
            Act::Review => Some(Submissions::Review(self.review)),
            Act::Comment => Some(Submissions::Comment(self.text.clone())),
            Act::Answer => match &self.question {
                Some(path) => Some(Submissions::Answer {
                    path: path.clone(),
                    value: self.value.clone(),
                }),
                None => {
                    self.message = Some("Choose a question".into());
                    return;
                }
            },
            Act::Delete if !self.list => Some(Submissions::Delete),
            _ => None,
        };
        let entities = match self.act {
            Act::Label => Entities::Label(self.value.clone()),
            Act::Property => match &self.property {
                Some(name) => Entities::Property {
                    name: name.clone(),
                    value: self.value.clone(),
                },
                None => {
                    self.message = Some("Choose a property".into());
                    return;
                }
            },
            _ => Entities::Delete,
        };
        self.message = None;
        let rows = match &self.row {
            Some((row, _)) if self.only_row => *row..*row + 1,
            _ => 0..table.row_count(),
        };
        let (session, place, form) = (self.session.clone(), self.place.clone(), self.form.clone());
        let cancellation = Arc::new(ScanCancellation::default());
        let looked_at = Arc::new(AtomicU64::new(0));
        let (stop, count) = (Arc::clone(&cancellation), Arc::clone(&looked_at));
        let planned = in_background(move || {
            let column = if submissions.is_some() {
                "KEY"
            } else {
                "entity_id"
            };
            let keys = table.read(column, rows)?.with_context(|| {
                format!(
                    "The table shown has no {column} column, which says which row is which: show \
                     that column, or a view that has it"
                )
            })?;
            match (submissions, form) {
                (Some(what), Some(form)) => {
                    edits::plan_submissions(&session, &place, &form, &keys, &what, &stop, &count)
                }
                _ => edits::plan_entities(&session, &place, &keys, &entities, &stop, &count),
            }
        });
        self.stage = Stage::Planning {
            planned,
            cancellation,
            looked_at,
        };
    }

    /// Send the changes picked, one after another.
    fn send(&mut self) {
        let changes: Vec<(usize, Planned)> = self
            .planned
            .iter()
            .enumerate()
            .filter(|(index, planned)| self.picked[*index] && planned.change.is_ok())
            .map(|(index, planned)| (index, planned.clone()))
            .collect();
        let (session, place) = (self.session.clone(), self.place.clone());
        let cancellation = Arc::new(ScanCancellation::default());
        let stop = Arc::clone(&cancellation);
        let (send, outcomes) = mpsc::channel();
        std::thread::spawn(move || {
            for (index, change) in changes {
                if stop.requested() {
                    break;
                }
                let sent = change.send(&session, &place);
                // Without a server or a session the rest would go the same
                // way.
                let give_up = sent
                    .as_ref()
                    .is_err_and(|error| error.is::<Unsure>() || error.is::<SessionEnded>());
                let _ = send.send((index, sent.map_err(|error| format!("{error:#}"))));
                if give_up {
                    break;
                }
            }
        });
        self.outcomes.clear();
        self.stage = Stage::Sending {
            outcomes,
            cancellation,
        };
    }

    fn poll(&mut self) {
        match &self.stage {
            Stage::Loading(loading) => match loading.try_recv() {
                Ok(Ok(details)) => self.take_details(details),
                Ok(Err(error)) => self.stage = Stage::Failed(format!("{error:#}")),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.stage = Stage::Failed("It stopped".into())
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Planning { planned, .. } => match planned.try_recv() {
                Ok(Ok(planned)) => {
                    self.picked = planned
                        .iter()
                        .map(|planned| planned.change.is_ok())
                        .collect();
                    self.planned = planned;
                    self.sure = false;
                    self.stage = Stage::Preview;
                }
                Ok(Err(error)) => {
                    self.message = Some(format!("{error:#}"));
                    self.stage = Stage::Choosing;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.message = Some("It stopped".into());
                    self.stage = Stage::Choosing;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
            Stage::Sending { outcomes, .. } => loop {
                match outcomes.try_recv() {
                    Ok((index, outcome)) => {
                        self.outcomes.insert(index, outcome);
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.stage = Stage::Done;
                        break;
                    }
                }
            },
            _ => {}
        }
    }

    /// Draw it.
    pub fn show(&mut self, ctx: &egui::Context) -> Shown {
        self.poll();
        let mut open = true;
        let mut shown = Shown::Open;
        let restoring = self.table.is_none();
        let title = if restoring {
            "Restore deleted"
        } else {
            "Change on the server"
        };
        let sending = matches!(self.stage, Stage::Sending { .. });
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(680.0)
            .show(ctx, |ui| {
                ui.set_width(680.0);
                ui.label(format!(
                    "{} {} on {}",
                    if self.list { "The list" } else { "The form" },
                    self.place.name,
                    self.session.server().host()
                ));
                ui.add_space(6.0);
                match &self.stage {
                    Stage::Loading(_) => spinner(ui, "Asking the server…"),
                    Stage::Failed(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    Stage::Choosing => {
                        if self.choose(ui) {
                            self.plan();
                        }
                    }
                    Stage::Planning {
                        looked_at,
                        cancellation,
                        ..
                    } => {
                        let count = looked_at.load(Ordering::Relaxed);
                        spinner(
                            ui,
                            &format!("Looking at the rows as they are now: {count} so far…"),
                        );
                        if ui.button("Stop").clicked() {
                            cancellation.cancel();
                        }
                    }
                    Stage::Preview | Stage::Sending { .. } | Stage::Done => {
                        shown = self.preview(ui, restoring);
                    }
                }
            });
        if !matches!(
            self.stage,
            Stage::Choosing | Stage::Preview | Stage::Done | Stage::Failed(_)
        ) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        // What is being sent goes on, and is said, until stopped.
        if !open && !sending {
            if let Stage::Planning { cancellation, .. } = &self.stage {
                cancellation.cancel();
            }
            return Shown::Closed;
        }
        shown
    }

    /// The choices; returns whether to look at the changes.
    fn choose(&mut self, ui: &mut egui::Ui) -> bool {
        let rows = self.table.as_ref().map_or(0, TableReader::row_count);
        egui::Grid::new("odk_change")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Rows");
                ui.horizontal(|ui| {
                    if let Some((row, _)) = &self.row {
                        ui.radio_value(&mut self.only_row, true, format!("Row {}", row + 1));
                    }
                    ui.radio_value(
                        &mut self.only_row,
                        false,
                        format!("All {rows} rows of the table shown"),
                    )
                    .on_hover_text("Filter the view to choose which");
                });
                ui.end_row();
                ui.label("Change");
                ui.horizontal(|ui| {
                    let acts: &[(Act, &str)] = if self.list {
                        &Act::ENTITIES
                    } else {
                        &Act::SUBMISSIONS
                    };
                    for (act, label) in acts {
                        ui.selectable_value(&mut self.act, *act, *label);
                    }
                });
                ui.end_row();
                match self.act {
                    Act::Review => {
                        ui.label("To");
                        ui.horizontal(|ui| {
                            for review in Review::ALL {
                                ui.radio_value(&mut self.review, review, review.label());
                            }
                        });
                        ui.end_row();
                    }
                    Act::Comment => {
                        ui.label("Comment");
                        ui.add(
                            egui::TextEdit::multiline(&mut self.text)
                                .desired_rows(3)
                                .desired_width(520.0),
                        );
                        ui.end_row();
                    }
                    Act::Answer => self.answer(ui),
                    Act::Property => {
                        ui.label("Property");
                        egui::ComboBox::from_id_salt("odk_property")
                            .selected_text(self.property.as_deref().unwrap_or("Choose…"))
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                for name in &self.properties {
                                    ui.selectable_value(
                                        &mut self.property,
                                        Some(name.clone()),
                                        name,
                                    );
                                }
                            });
                        ui.end_row();
                        value_field(ui, &mut self.value, "Blank empties it");
                    }
                    Act::Label => value_field(ui, &mut self.value, ""),
                    Act::Delete => {}
                }
            });
        ui.add_space(4.0);
        let note = match self.act {
            Act::Review => "Approving can create entities, if the form is set to.",
            Act::Comment => "Others on the project see comments, under your name.",
            Act::Answer => {
                "Only this answer changes: questions calculated from it, or shown because of it, \
                 aren't worked out again. The server keeps the version before, and marks the \
                 submission as edited."
            }
            Act::Label | Act::Property => "The server keeps the version before.",
            Act::Delete => {
                "Deletes the whole submission or entity, for everyone. It can be restored for \
                 30 days."
            }
        };
        ui.weak(note);
        if let Some(message) = &self.message {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
        ui.add_space(6.0);
        ui.button("See the changes…")
            .on_hover_text("Look at each change first: nothing is sent yet")
            .clicked()
    }

    /// The question to answer, and its answer.
    fn answer(&mut self, ui: &mut egui::Ui) {
        let Some(form) = &self.form else {
            return;
        };
        let text = |path: &Vec<String>| {
            let label = form.field(path).and_then(|field| {
                let language = form.language(None);
                field
                    .labels
                    .get(language.unwrap_or_default())
                    .or_else(|| field.labels.values().next())
            });
            match label {
                Some(label) => format!("{}: {label}", path.join("/")),
                None => path.join("/"),
            }
        };
        ui.label("Question");
        let before = self.question.clone();
        egui::ComboBox::from_id_salt("odk_question")
            .selected_text(self.question.as_ref().map_or("Choose…".into(), text))
            .width(520.0)
            .show_ui(ui, |ui| {
                for field in form
                    .fields
                    .iter()
                    .filter(|field| answers::can_change(field))
                {
                    ui.selectable_value(
                        &mut self.question,
                        Some(field.path.clone()),
                        text(&field.path),
                    );
                }
            });
        if self.question != before {
            self.value.clear();
        }
        ui.end_row();
        let Some(field) = self.question.as_ref().and_then(|path| form.field(path)) else {
            return;
        };
        let choices = field
            .choice_list
            .as_ref()
            .and_then(|list| form.choices.get(list))
            .filter(|choices| !choices.is_empty());
        let label = |name: &str| {
            field
                .choice_list
                .as_ref()
                .and_then(|list| form.choice_label(list, name, None))
                .map_or_else(|| name.to_owned(), |label| format!("{label} ({name})"))
        };
        match (field.kind, choices) {
            (FieldKind::SelectOne, Some(choices)) => {
                ui.label("New answer");
                egui::ComboBox::from_id_salt("odk_choice")
                    .selected_text(if self.value.is_empty() {
                        "No answer".to_owned()
                    } else {
                        label(&self.value)
                    })
                    .width(300.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.value, String::new(), "No answer");
                        for choice in choices {
                            ui.selectable_value(
                                &mut self.value,
                                choice.name.clone(),
                                label(&choice.name),
                            );
                        }
                    });
                ui.end_row();
            }
            (FieldKind::SelectMultiple, Some(choices)) => {
                ui.label("New answer");
                ui.horizontal_wrapped(|ui| {
                    let chosen: Vec<String> =
                        self.value.split_whitespace().map(str::to_owned).collect();
                    let mut now = Vec::new();
                    for choice in choices {
                        let mut on = chosen.contains(&choice.name);
                        ui.checkbox(&mut on, label(&choice.name));
                        if on {
                            now.push(choice.name.as_str());
                        }
                    }
                    self.value = now.join(" ");
                });
                ui.end_row();
            }
            (kind, _) => value_field(
                ui,
                &mut self.value,
                match kind {
                    FieldKind::Date => "2026-03-09; blank for no answer",
                    FieldKind::DateTime => "2026-03-09T14:02:00.000+03:00",
                    FieldKind::Time => "14:02:00.000+03:00",
                    FieldKind::Geopoint => "Latitude longitude altitude accuracy",
                    FieldKind::Boolean => "true or false",
                    _ => "Blank for no answer",
                },
            ),
        }
    }

    /// The changes planned, being sent or sent.
    fn preview(&mut self, ui: &mut egui::Ui, restoring: bool) -> Shown {
        let mut shown = Shown::Open;
        if self.planned.is_empty() {
            ui.label("Nothing deleted can be restored.");
            return shown;
        }
        let choosing = matches!(self.stage, Stage::Preview);
        let ready = self
            .planned
            .iter()
            .filter(|planned| planned.change.is_ok())
            .count();
        let picked = (0..self.planned.len())
            .filter(|&index| self.picked[index] && self.planned[index].change.is_ok())
            .count();
        let made = self.outcomes.values().filter(|sent| sent.is_ok()).count();
        let failed = self.outcomes.len() - made;
        ui.horizontal(|ui| {
            ui.strong(match self.stage {
                Stage::Preview if restoring => format!("{ready} deleted, {picked} chosen"),
                Stage::Preview => format!("{picked} to change, of {}", self.planned.len()),
                Stage::Sending { .. } => format!("Sending: {} of {picked}", self.outcomes.len()),
                _ => {
                    let left = picked - self.outcomes.len();
                    let mut said = format!("{made} made");
                    if failed > 0 {
                        said.push_str(&format!(", {failed} not made"));
                    }
                    if left > 0 {
                        said.push_str(&format!(", {left} not sent"));
                    }
                    said
                }
            });
            if choosing {
                if ui.small_button("All").clicked() {
                    self.picked.fill(true);
                }
                if ui.small_button("None").clicked() {
                    self.picked.fill(false);
                }
            }
        });
        ui.add_space(4.0);
        let cell = |ui: &mut egui::Ui, width: f32, text: egui::RichText| {
            let hover = text.text().to_owned();
            ui.allocate_ui_with_layout(
                egui::vec2(width, 18.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(width);
                    let label = ui.add(egui::Label::new(text).truncate());
                    if !hover.is_empty() {
                        label.on_hover_text(hover);
                    }
                },
            );
        };
        ui.horizontal(|ui| {
            ui.add_space(24.0);
            for (width, heading) in [
                (170.0, if self.list { "Entity" } else { "Submission" }),
                (125.0, "Now"),
                (125.0, "To"),
                (180.0, ""),
            ] {
                cell(ui, width, egui::RichText::new(heading).weak());
            }
        });
        let error = ui.visuals().error_fg_color;
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .auto_shrink([false, true])
            .show_rows(ui, 20.0, self.planned.len(), |ui, rows| {
                for index in rows {
                    let planned = &self.planned[index];
                    ui.horizontal(|ui| {
                        let mut on = self.picked[index] && planned.change.is_ok();
                        let can = choosing && planned.change.is_ok();
                        if ui
                            .add_enabled(can, egui::Checkbox::without_text(&mut on))
                            .changed()
                        {
                            self.picked[index] = on;
                        }
                        let about = if planned.about.is_empty() {
                            &planned.id
                        } else {
                            &planned.about
                        };
                        cell(ui, 170.0, egui::RichText::new(about));
                        let blank = |text: &str| {
                            if text.is_empty() {
                                "—".to_owned()
                            } else {
                                text.to_owned()
                            }
                        };
                        cell(ui, 125.0, egui::RichText::new(blank(&planned.before)));
                        cell(ui, 125.0, egui::RichText::new(blank(&planned.after)));
                        let note = match (&planned.change, self.outcomes.get(&index)) {
                            (Err(why), _) => egui::RichText::new(why).weak(),
                            (_, Some(Ok(()))) => egui::RichText::new("Made"),
                            (_, Some(Err(why))) => egui::RichText::new(why).color(error),
                            (_, None) => egui::RichText::new(""),
                        };
                        cell(ui, 180.0, note);
                    });
                }
            });
        ui.add_space(8.0);
        let host = self.session.server().host().to_owned();
        match &self.stage {
            Stage::Preview => {
                let deleting = !restoring && self.act == Act::Delete;
                if deleting {
                    ui.checkbox(
                        &mut self.sure,
                        format!("Delete these {picked} for everyone on {host}"),
                    );
                }
                // As easily done by mistake, for many at once.
                let emptying = !restoring
                    && matches!(self.act, Act::Answer | Act::Property)
                    && self.value.is_empty();
                if emptying {
                    ui.checkbox(
                        &mut self.sure,
                        format!("Leave these {picked} without a value"),
                    );
                }
                let mut send = false;
                ui.horizontal(|ui| {
                    let label = match (restoring, deleting) {
                        (true, _) => format!("Restore {picked} on {host}"),
                        (_, true) => format!("Delete {picked} on {host}"),
                        _ => format!(
                            "Send {picked} change{} to {host}",
                            if picked == 1 { "" } else { "s" }
                        ),
                    };
                    send = ui
                        .add_enabled(
                            picked > 0 && (!(deleting || emptying) || self.sure),
                            egui::Button::new(label),
                        )
                        .clicked();
                    if !restoring && ui.button("Back").clicked() {
                        self.stage = Stage::Choosing;
                    }
                });
                if send {
                    self.send();
                }
            }
            Stage::Sending { cancellation, .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    if ui
                        .button("Stop")
                        .on_hover_text("Send no more; what was sent stays")
                        .clicked()
                    {
                        cancellation.cancel();
                    }
                });
            }
            _ => {
                ui.horizontal(|ui| {
                    if ui
                        .button("Refresh the dataset")
                        .on_hover_text("Download what changed, so the tables show it")
                        .clicked()
                    {
                        shown = Shown::Refresh;
                    }
                    if ui.button("Close").clicked() {
                        shown = Shown::Closed;
                    }
                });
                ui.weak("The tables show the changes once refreshed.");
            }
        }
        shown
    }
}

/// **Add entities…**: one, written here, or a CSV file's.
pub struct AddWindow {
    session: Session,
    place: Place,
    loading: Option<mpsc::Receiver<Result<Vec<String>>>>,
    properties: Vec<String>,
    from_file: bool,
    label: String,
    data: BTreeMap<String, String>,
    file: Option<PathBuf>,
    /// The entities to add, once looked at.
    ready: Option<Vec<NewEntity>>,
    sending: Option<mpsc::Receiver<Result<()>>>,
    added: Option<usize>,
    message: Option<String>,
}

impl AddWindow {
    pub fn new(session: Session, place: Place) -> Self {
        let (asking, at) = (session.clone(), place.clone());
        Self {
            loading: Some(in_background(move || {
                asking.entity_properties(at.project, &at.name)
            })),
            session,
            place,
            properties: Vec::new(),
            from_file: false,
            label: String::new(),
            data: BTreeMap::new(),
            file: None,
            ready: None,
            sending: None,
            added: None,
            message: None,
        }
    }

    fn look(&mut self) {
        let read = match (&self.file, self.from_file) {
            (Some(file), true) => edits::entities_from_csv(file, &self.properties),
            (None, true) => Err(anyhow::anyhow!("Choose a file")),
            _ => edits::new_entity(&self.label, &self.data).map(|entity| vec![entity]),
        };
        match read {
            Ok(entities) => {
                self.ready = Some(entities);
                self.message = None;
            }
            Err(error) => self.message = Some(format!("{error:#}")),
        }
    }

    fn send(&mut self) {
        let Some(entities) = self.ready.clone() else {
            return;
        };
        let (session, place) = (self.session.clone(), self.place.clone());
        let source = match (&self.file, self.from_file) {
            (Some(file), true) => file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            _ => "ODK Workbench".into(),
        };
        self.message = None;
        self.sending = Some(in_background(move || {
            edits::add_entities(&session, &place, &entities, &source)
        }));
    }

    /// Draw it.
    pub fn show(&mut self, ctx: &egui::Context) -> Shown {
        if let Some(loading) = &self.loading {
            match loading.try_recv() {
                Ok(Ok(properties)) => {
                    self.properties = properties;
                    self.loading = None;
                }
                Ok(Err(error)) => {
                    self.message = Some(format!("{error:#}"));
                    self.loading = None;
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }
        if let Some(sending) = &self.sending {
            match sending.try_recv() {
                Ok(sent) => {
                    self.sending = None;
                    match sent {
                        Ok(()) => self.added = self.ready.as_ref().map(Vec::len),
                        Err(error) => self.message = Some(format!("{error:#}")),
                    }
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }
        let mut open = true;
        let mut shown = Shown::Open;
        let host = self.session.server().host().to_owned();
        egui::Window::new("Add entities")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.label(format!("To the list {} on {host}", self.place.name));
                ui.add_space(6.0);
                if self.loading.is_some() {
                    spinner(ui, "Asking the server…");
                } else if let Some(added) = self.added {
                    ui.label(format!("{added} added."));
                    ui.horizontal(|ui| {
                        if ui.button("Refresh the dataset").clicked() {
                            shown = Shown::Refresh;
                        }
                        if ui.button("Close").clicked() {
                            shown = Shown::Closed;
                        }
                    });
                } else if self.ready.is_some() {
                    self.confirm(ui, &host);
                } else {
                    self.write(ui);
                }
                if let Some(message) = &self.message {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                }
            });
        if !open && self.sending.is_none() {
            return Shown::Closed;
        }
        shown
    }

    fn write(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.from_file, false, "One entity");
            ui.selectable_value(&mut self.from_file, true, "From a CSV file");
        });
        ui.add_space(4.0);
        if self.from_file {
            ui.weak(format!(
                "A file with a label column, and columns for any of the list's properties: {}.",
                self.properties.join(", ")
            ));
            ui.horizontal(|ui| {
                if ui.button("Browse…").clicked() {
                    self.file = rfd::FileDialog::new()
                        .add_filter("CSV", &["csv"])
                        .pick_file()
                        .or(self.file.take());
                }
                if let Some(file) = &self.file {
                    ui.label(file.display().to_string());
                }
            });
        } else {
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    egui::Grid::new("odk_add_entity")
                        .num_columns(2)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.strong("label");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.label).desired_width(320.0),
                            );
                            ui.end_row();
                            for name in &self.properties {
                                ui.label(name);
                                let value = self.data.entry(name.clone()).or_default();
                                ui.add(egui::TextEdit::singleline(value).desired_width(320.0));
                                ui.end_row();
                            }
                        });
                });
        }
        ui.add_space(6.0);
        if ui.button("See what will be added…").clicked() {
            self.look();
        }
    }

    fn confirm(&mut self, ui: &mut egui::Ui, host: &str) {
        let Some(entities) = &self.ready else {
            return;
        };
        ui.strong(match entities.len() {
            1 => "1 entity to add".to_owned(),
            many => format!("{many} entities to add: all of them, or none if one can't be"),
        });
        egui::ScrollArea::vertical().max_height(260.0).show_rows(
            ui,
            18.0,
            entities.len(),
            |ui, rows| {
                for entity in &entities[rows] {
                    let data: Vec<String> = entity
                        .data
                        .iter()
                        .map(|(name, value)| format!("{name}: {value}"))
                        .collect();
                    let text = format!("{}  ·  {}", entity.label, data.join(", "));
                    ui.add(egui::Label::new(text.as_str()).truncate())
                        .on_hover_text(text);
                }
            },
        );
        ui.add_space(6.0);
        let label = format!("Add {} to {host}", entities.len());
        if self.sending.is_some() {
            spinner(ui, "Adding…");
            return;
        }
        ui.horizontal(|ui| {
            if ui.button(label).clicked() {
                self.send();
            }
            if ui.button("Back").clicked() {
                self.ready = None;
            }
        });
    }
}

fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> mpsc::Receiver<Result<T>> {
    let (send, done) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(work());
    });
    done
}

fn spinner(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(text);
    });
}

fn value_field(ui: &mut egui::Ui, value: &mut String, hint: &str) {
    ui.label("New value");
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(520.0),
    );
    ui.end_row();
}
