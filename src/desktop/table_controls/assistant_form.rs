//! The Assistant section: copy a prompt for an assistant, paste the steps it
//! replies with, check them against the view and apply them as ordinary
//! steps.
use eframe::egui;
use sensor_workbench::{
    assistant::{self, Checked, Reply, StepStatus},
    model::Revision,
    table_view::{TableEdit, TableHistory},
};

#[derive(Default)]
pub(super) struct AssistantForm {
    request: String,
    reply: String,
    /// The pasted reply's steps, or why it could not be read.
    parsed: Option<Result<Reply, String>>,
    /// The steps checked against a view's history, at the position they
    /// were checked at, so they are checked again when the view changes.
    checked: Option<(HistoryPosition, Checked)>,
    /// The steps last applied from a reply, to offer undoing them.
    applied: Option<Applied>,
}

/// A view, how many steps its history has and how many are applied.
type HistoryPosition = (u64, usize, usize);

fn position(view: u64, history: &TableHistory) -> HistoryPosition {
    (view, history.cursor(), history.edits().len())
}

struct Applied {
    view: u64,
    /// How many steps were applied before them.
    before: usize,
    steps: Vec<TableEdit>,
}

pub(super) enum Outcome {
    /// A message for the status bar, and whether it is an error.
    Status(String, bool),
    /// Apply these steps after the view's current step.
    Apply(Vec<TableEdit>),
    /// Go back to just after this many steps.
    UndoTo(usize),
}

impl AssistantForm {
    /// Note the steps a reply added, once they are in the view's history.
    /// The reply's check is cleared, so its steps are not applied twice.
    pub(super) fn applied(&mut self, view: u64, history: &TableHistory, count: usize) {
        self.parsed = None;
        self.checked = None;
        let before = history.cursor() - count;
        self.applied = Some(Applied {
            view,
            before,
            steps: history.edits()[before..history.cursor()].to_vec(),
        });
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        view: u64,
        history: &TableHistory,
        revision: &Revision,
        idle: bool,
    ) -> Option<Outcome> {
        let mut outcome = None;
        ui.weak(
            "Ask a chat assistant for steps: copy a prompt with your request and this \
             view's columns and steps, then paste its reply to check and apply.",
        );
        ui.label("Request");
        ui.add(
            egui::TextEdit::multiline(&mut self.request)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("For example: hourly mean PM2.5 by site, as a line plot"),
        );
        if ui
            .add_enabled(
                !self.request.trim().is_empty(),
                egui::Button::new("Copy prompt"),
            )
            .on_hover_text(
                "Copy instructions, the format of the steps, this view's columns and \
                 steps, and the request, to paste into an assistant",
            )
            .clicked()
        {
            outcome = Some(match assistant::prompt(revision, history, &self.request) {
                Ok(prompt) => {
                    let message = format!(
                        "Copied a prompt of {} characters. Paste it into an assistant, \
                         then paste its reply in the Assistant section.",
                        prompt.chars().count()
                    );
                    ui.ctx().copy_text(prompt);
                    Outcome::Status(message, false)
                }
                Err(error) => Outcome::Status(format!("{error:#}"), true),
            });
        }
        ui.label("Reply");
        // A long reply scrolls, rather than pushing the rest down.
        let edited = egui::ScrollArea::vertical()
            .id_salt("assistant_reply")
            .max_height(160.0)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.reply)
                        .code_editor()
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .hint_text("Paste the assistant's reply"),
                )
            })
            .inner;
        if edited.changed() {
            self.parsed = None;
            self.checked = None;
        }
        if ui
            .add_enabled(
                !self.reply.trim().is_empty(),
                egui::Button::new("Check steps"),
            )
            .clicked()
        {
            self.parsed =
                Some(assistant::parse_reply(&self.reply).map_err(|error| format!("{error:#}")));
            self.checked = None;
        }
        match &self.parsed {
            None => {}
            Some(Err(problem)) => {
                ui.colored_label(ui.visuals().error_fg_color, problem);
                if let Some(copied) = copy_problems(ui, problem) {
                    outcome = Some(copied);
                }
            }
            Some(Ok(reply)) => {
                let at = position(view, history);
                if self
                    .checked
                    .as_ref()
                    .is_none_or(|(checked_at, _)| *checked_at != at)
                {
                    self.checked = Some((at, assistant::check(history, revision, &reply.steps)));
                }
                let checked = &self.checked.as_ref().unwrap().1;
                if !reply.explanation.is_empty() {
                    ui.label(egui::RichText::new(&reply.explanation).italics());
                }
                if reply.steps.is_empty() {
                    ui.weak("The reply proposes no steps.");
                }
                for (index, step) in checked.steps.iter().enumerate() {
                    let text = format!("{}. {}", index + 1, step.label);
                    match step.status {
                        StepStatus::Fits => ui.colored_label(green(ui), format!("✔ {text}")),
                        StepStatus::Fails(_) => {
                            ui.colored_label(ui.visuals().error_fg_color, format!("✖ {text}"))
                        }
                        StepStatus::NotChecked => ui.weak(format!("– {text}")),
                    };
                }
                if let Some(problems) = checked.problems() {
                    ui.colored_label(ui.visuals().error_fg_color, &problems);
                    if let Some(copied) = copy_problems(ui, &problems) {
                        outcome = Some(copied);
                    }
                }
                let count = reply.steps.len();
                if checked.fits()
                    && count > 0
                    && ui
                        .add_enabled(
                            idle,
                            egui::Button::new(format!(
                                "Apply {count} step{}",
                                if count == 1 { "" } else { "s" }
                            )),
                        )
                        .clicked()
                {
                    outcome = Some(Outcome::Apply(reply.steps.clone()));
                }
            }
        }
        if let Some(before) = self.applied_before(view, history) {
            let count = history.cursor() - before;
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!(
                    "Applied {count} step{} from the reply.",
                    if count == 1 { "" } else { "s" }
                ));
                if ui
                    .add_enabled(idle, egui::Button::new("Undo them"))
                    .clicked()
                {
                    outcome = Some(Outcome::UndoTo(before));
                }
            });
        }
        outcome
    }

    /// While the steps last applied from a reply are the view's last applied
    /// steps, how many steps came before them, to undo back to.
    pub(super) fn applied_before(&self, view: u64, history: &TableHistory) -> Option<usize> {
        let applied = self.applied.as_ref()?;
        let end = applied.before + applied.steps.len();
        (applied.view == view
            && history.cursor() == end
            && history.edits().get(applied.before..end) == Some(&applied.steps[..]))
        .then_some(applied.before)
    }
}

fn green(ui: &egui::Ui) -> egui::Color32 {
    if ui.visuals().dark_mode {
        egui::Color32::from_rgb(120, 200, 130)
    } else {
        egui::Color32::from_rgb(30, 120, 50)
    }
}

/// A button that copies the problems as a message for the assistant.
fn copy_problems(ui: &mut egui::Ui, problems: &str) -> Option<Outcome> {
    ui.button("Copy problems")
        .on_hover_text("Copy the problems as a message asking the assistant to correct its steps")
        .clicked()
        .then(|| {
            ui.ctx().copy_text(format!(
                "Sensor Workbench could not apply your steps:\n{problems}\n\
                 Reply again with the corrected JSON object, and nothing else."
            ));
            Outcome::Status(
                "Copied the problems. Paste them into the assistant, then paste its new reply."
                    .into(),
                false,
            )
        })
}
