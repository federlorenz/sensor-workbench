//! The Assistant section: ask a model for steps, or copy a prompt for a
//! chat assistant and paste its reply; then check the steps against the
//! view and apply them as ordinary steps.
use crate::{
    assistant::{
        self,
        connection::{ask_for_steps, correction, Attempt, Connection},
        links::{several_in_words, AssistantLinks},
        Checked, PromptStyle, Reply, StepStatus,
    },
    model::Revision,
    projects::ProjectLink,
    table_view::{TableEdit, TableHistory},
};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Default)]
pub(super) struct AssistantForm {
    request: String,
    reply: String,
    /// The reply's steps, or why it could not be read.
    parsed: Option<Result<Reply, String>>,
    /// The steps checked against a view's history, at the position they
    /// were checked at, so they are checked again when the view changes.
    checked: Option<(HistoryPosition, Checked)>,
    /// The steps last applied from a reply, to offer undoing them.
    applied: Option<Applied>,
    /// A model being asked.
    asking: Option<Asking>,
    /// How the last asking went, and whether it is a warning.
    asked: Option<(String, bool)>,
    /// The prompt shown in its window, when open.
    shown_prompt: Option<String>,
}

/// What the section needs to ask a model.
pub(super) struct ModelAccess<'a> {
    pub connection: &'a Connection,
    pub key: Option<String>,
    pub style: PromptStyle,
    /// Whether a local model the app serves is ready.
    pub local: &'a super::super::local_models_panel::LocalStatus,
}

/// The view's workspace, and the project's links that it could use.
type Offered<'a> = (&'a Path, &'a [(String, PathBuf, ProjectLink)]);

/// Those links as an assistant can use them. The user sees its steps before
/// applying them, so it may propose what to do with several matches.
fn links_in((workspace, offers): Offered<'_>) -> AssistantLinks {
    AssistantLinks::read(workspace, offers, true)
}

struct Asking {
    view: u64,
    model: String,
    receiver: mpsc::Receiver<anyhow::Result<(Attempt, usize)>>,
    cancelled: Arc<AtomicBool>,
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
    /// Start the server with the chosen local model.
    StartLocal(&'static crate::local_models::LocalModel),
}

impl AssistantForm {
    /// Put a request in the form, as an analysis plan leaves it for a view,
    /// clearing the reply to it.
    pub(super) fn set_request(&mut self, request: String) {
        self.request = request;
        self.reply.clear();
        self.parsed = None;
        self.checked = None;
        self.asked = None;
    }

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

    fn start_asking(
        &mut self,
        ctx: &egui::Context,
        view: u64,
        history: &TableHistory,
        revision: &Arc<Revision>,
        access: &ModelAccess,
        offered: Offered<'_>,
    ) {
        let (sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancelled);
        let (connection, key, style) =
            (access.connection.clone(), access.key.clone(), access.style);
        let (revision, history, request) =
            (Arc::clone(revision), history.clone(), self.request.clone());
        let (workspace, offers) = (offered.0.to_owned(), offered.1.to_vec());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let links = links_in((&workspace, &offers));
                let prompt = assistant::prompt_with(&revision, &history, &request, style, &links)?;
                let attempt = ask_for_steps(
                    &connection,
                    key.as_deref(),
                    &revision,
                    &history,
                    &request,
                    style,
                    &links,
                    &|| stop.load(Ordering::Relaxed),
                )?;
                Ok((attempt, prompt.len()))
            })();
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.asked = None;
        self.asking = Some(Asking {
            view,
            model: access.connection.model.trim().to_owned(),
            receiver,
            cancelled,
        });
    }

    /// Take a finished answer for `view` as the reply.
    fn collect_answer(&mut self, view: u64) -> Option<Outcome> {
        let asking = self.asking.as_ref()?;
        let result = match asking.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Asking the model stopped"))
            }
        };
        let asking = self.asking.take().unwrap();
        match result {
            Err(error) => {
                let message = format!("{error:#}");
                self.asked = Some((message.clone(), true));
                Some(Outcome::Status(message, true))
            }
            Ok(_) if asking.view != view => Some(Outcome::Status(
                "The model's answer came for another view, so it was set aside.".into(),
                true,
            )),
            Ok((attempt, prompt_length)) => {
                self.reply = attempt.text().to_owned();
                let unread = attempt
                    .rounds
                    .last()
                    .and_then(|round| round.problems.clone());
                self.parsed = Some(match &attempt.reply {
                    Some((reply, _)) => Ok(reply.clone()),
                    None => Err(unread.unwrap_or_default()),
                });
                self.checked = None;
                let rounds = attempt.rounds.len();
                let mut note = format!(
                    "{} answered in {:.1} s{}",
                    asking.model,
                    attempt.seconds(),
                    match rounds {
                        1 => String::new(),
                        2 => ", after 1 correction".into(),
                        _ => format!(", after {} corrections", rounds - 1),
                    }
                );
                if let (Some(input), Some(output)) = attempt.tokens() {
                    note.push_str(&format!(", reading {input} tokens and writing {output}"));
                }
                note.push('.');
                let warning = attempt.cut_prompt(prompt_length);
                if let Some(warning) = &warning {
                    note.push(' ');
                    note.push_str(warning);
                }
                self.asked = Some((note.clone(), warning.is_some()));
                Some(Outcome::Status(note, warning.is_some()))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        view: u64,
        history: &TableHistory,
        revision: &Arc<Revision>,
        access: Option<ModelAccess>,
        offered: Offered<'_>,
        idle: bool,
    ) -> Option<Outcome> {
        use super::super::local_models_panel::LocalStatus;
        let local = access
            .as_ref()
            .map_or(&LocalStatus::None, |access| access.local);
        let mut outcome = self.collect_answer(view);
        ui.label("Request");
        ui.add(
            egui::TextEdit::multiline(&mut self.request)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("For example: hourly mean PM2.5 by site, as a line plot"),
        );
        let has_request = !self.request.trim().is_empty();
        let style = access
            .as_ref()
            .map_or(PromptStyle::default(), |access| access.style);
        let mut start = false;
        ui.horizontal_wrapped(|ui| {
            match (&access, &self.asking) {
                (_, Some(asking)) => {
                    ui.spinner();
                    ui.label(format!("Asking {}…", asking.model));
                    if ui.button("Cancel").clicked() {
                        asking.cancelled.store(true, Ordering::Relaxed);
                        self.asking = None;
                        outcome = Some(Outcome::Status(
                            "Stopped waiting for the model's answer.".into(),
                            false,
                        ));
                    }
                }
                (Some(_), None) if matches!(local, LocalStatus::Starting(_)) => {
                    ui.spinner();
                    if let LocalStatus::Starting(model) = local {
                        ui.label(format!("Starting {}…", model.name));
                    }
                }
                (Some(_), None) if matches!(local, LocalStatus::Stopped(_)) => {
                    if let LocalStatus::Stopped(model) = local {
                        if ui
                            .button(format!("Start {}", model.name))
                            .on_hover_text(format!(
                                "Load {} into memory (about {:.0} GB) to ask it; it stays \
                                 there until you stop it in Settings → Assistant… or close \
                                 the app",
                                model.name, model.size_gb
                            ))
                            .clicked()
                        {
                            outcome = Some(Outcome::StartLocal(model));
                        }
                    }
                }
                (Some(access), None) => {
                    start = ui
                        .add_enabled(idle && has_request, egui::Button::new("Ask"))
                        .on_hover_text(format!(
                            "Ask {} for steps, with this view's columns and steps; \
                             replies that do not fit are sent back to be corrected",
                            access.connection.model.trim()
                        ))
                        .clicked();
                }
                (None, None) => {}
            }
            if ui
                .add_enabled(has_request, egui::Button::new("Copy prompt"))
                .on_hover_text(
                    "Copy instructions, the format of the steps, this view's columns and \
                     steps, and the request, to paste into a chat assistant",
                )
                .clicked()
            {
                outcome = Some(
                    match assistant::prompt_with(
                        revision,
                        history,
                        &self.request,
                        style,
                        &links_in(offered),
                    ) {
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
                    },
                );
            }
            if ui
                .add_enabled(has_request, egui::Button::new("Show prompt"))
                .on_hover_text("Show what is sent: the prompt, with this view's context")
                .clicked()
            {
                self.shown_prompt = assistant::prompt_with(
                    revision,
                    history,
                    &self.request,
                    style,
                    &links_in(offered),
                )
                .ok();
            }
        });
        if let (true, Some(access)) = (start, &access) {
            self.start_asking(ui.ctx(), view, history, revision, access, offered);
        }
        if access.is_none() {
            ui.weak("Settings → Assistant… connects a model to ask from here.");
        }
        if let Some((note, warning)) = &self.asked {
            if *warning {
                ui.colored_label(ui.visuals().warn_fg_color, note);
            } else {
                ui.weak(note);
            }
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
                        .hint_text("The model's reply, or one pasted from a chat assistant"),
                )
            })
            .inner;
        if edited.changed() {
            self.parsed = None;
            self.checked = None;
        }
        if self.parsed.is_none()
            && ui
                .add_enabled(
                    !self.reply.trim().is_empty(),
                    egui::Button::new("Check steps"),
                )
                .clicked()
        {
            self.parsed = Some(
                assistant::parse_reply_with(&self.reply, &links_in(offered))
                    .map_err(|error| format!("{error:#}")),
            );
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
                    let steps = assistant::steps_for(history, reply);
                    self.checked = Some((at, assistant::check(history, revision, &steps)));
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
                    if let Some(several) = reply.steps.get(index).and_then(several_in_words) {
                        ui.weak(several);
                    }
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
                    outcome = Some(Outcome::Apply(assistant::steps_for(history, reply)));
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
        self.prompt_window(ui.ctx());
        outcome
    }

    fn prompt_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.shown_prompt else {
            return;
        };
        let mut open = true;
        egui::Window::new("What is sent")
            .open(&mut open)
            .default_size([640.0, 480.0])
            .show(ctx, |ui| {
                ui.weak(format!(
                    "{} characters, about {} tokens. The view's columns, metadata values and \
                     steps are sent, with the columns of datasets its project links, never \
                     readings.",
                    prompt.chars().count(),
                    prompt.len() / 4
                ));
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(prompt.as_str()).monospace()).wrap(),
                    );
                });
            });
        if !open {
            self.shown_prompt = None;
        }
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
            ui.ctx().copy_text(correction(problems));
            Outcome::Status(
                "Copied the problems. Paste them into the assistant, then paste its new reply."
                    .into(),
                false,
            )
        })
}
