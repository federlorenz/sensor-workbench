//! Tools → Analysis assistant…: ask a model, or a chat assistant, which
//! views would answer a question about the whole dataset; look over and edit
//! its plan; and open the views chosen, each with its info text, with the
//! plan's request waiting in its Assistant section.
use super::*;
use crate::assistant::{
    analysis::{self, MadeView, Plan, PlanLayout, PlannedView},
    connection::Attempt,
    links::AssistantLinks,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};

#[derive(Default)]
pub(super) struct AnalysisWindow {
    pub(super) open: bool,
    request: String,
    /// The model's reply, or one pasted from a chat assistant.
    reply: String,
    /// The plan read from the reply, as edited, with which views to open.
    plan: Option<EditedPlan>,
    /// Why the reply could not be read.
    unread: Option<String>,
    asking: Option<Asking>,
    /// How the last asking went, and whether it is a warning.
    asked: Option<(String, bool)>,
    /// The prompt shown in its window, when open.
    shown_prompt: Option<String>,
    /// Close the Reply section on the next frame, once a model's plan is in.
    fold_reply: bool,
    /// The plan's views being made, in the background.
    making: Option<Making>,
}

/// Views being made from a plan: each is opened as it is made.
struct Making {
    model: String,
    receiver: mpsc::Receiver<MakeEvent>,
    cancelled: Arc<AtomicBool>,
    /// The dataset the views are for.
    revision: Arc<Revision>,
    /// The plan's views being made, by their place in the plan.
    indices: Vec<usize>,
    done: usize,
    /// How many views were opened.
    opened: usize,
    report: Vec<super::views_file::ImportedView>,
    first: Option<u64>,
}

enum MakeEvent {
    Made(MadeView),
    Finished(Result<()>),
}

struct EditedPlan {
    plan: Plan,
    ticked: Vec<bool>,
}

impl EditedPlan {
    fn new(plan: Plan) -> Self {
        Self {
            ticked: vec![true; plan.views.len()],
            plan,
        }
    }

    /// The ticked views, as a plan of their own.
    fn chosen(&self) -> Plan {
        Plan {
            views: self
                .plan
                .views
                .iter()
                .zip(&self.ticked)
                .filter(|(_, ticked)| **ticked)
                .map(|(view, _)| view.clone())
                .collect(),
            ..self.plan.clone()
        }
    }
}

struct Asking {
    model: String,
    receiver: mpsc::Receiver<Result<(Attempt<Plan>, usize)>>,
    cancelled: Arc<AtomicBool>,
}

impl Desktop {
    /// Tools → Analysis assistant….
    pub(super) fn analysis_window(&mut self, ctx: &egui::Context) {
        self.collect_made_views();
        if !self.open.analysis.open {
            return;
        }
        self.collect_plan();
        let mut open = true;
        egui::Window::new("Analysis assistant")
            .open(&mut open)
            .default_size([600.0, 680.0])
            .max_width(720.0)
            .vscroll(true)
            .show(ctx, |ui| self.analysis_contents(ui));
        self.open.analysis.open &= open;
        self.analysis_prompt_window(ctx);
    }

    fn analysis_contents(&mut self, ui: &mut egui::Ui) {
        let (true, Some(revision)) = (self.open.document.is_some(), self.open.revision.clone())
        else {
            ui.weak("Open a dataset to ask about it.");
            return;
        };
        ui.weak(
            "Ask which views would answer a question about the whole dataset. The \
             assistant reads the dataset's info text, its columns and its views, never \
             its readings, and proposes views to make, each with its info text.",
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong("About the dataset");
            if ui
                .small_button("Edit info")
                .on_hover_text("Open the dataset's Info tab")
                .clicked()
            {
                self.open_info();
            }
        });
        let info = self.open.document.as_ref().map_or("", |doc| doc.info());
        if info.is_empty() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "The dataset has no info text. Describing what it holds, how it was \
                 collected and what you want to learn from it helps the assistant plan.",
            );
        } else {
            let lines: Vec<&str> = info.lines().take(4).collect();
            let more = info.lines().count() > lines.len();
            ui.weak(format!(
                "{}{}",
                lines.join("\n"),
                if more { "\n…" } else { "" }
            ));
        }
        ui.add_space(6.0);
        ui.strong("Request");
        ui.add(
            egui::TextEdit::multiline(&mut self.open.analysis.request)
                .id_salt("analysis_request")
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text(
                    "For example: an overview of what this dataset holds and how complete it is",
                ),
        );
        let has_request = !self.open.analysis.request.trim().is_empty();
        let local = self.local_status();
        let connected = self.app_settings.assistant.connection.is_set();
        let model_name = self
            .app_settings
            .assistant
            .connection
            .model
            .trim()
            .to_owned();
        let mut start = false;
        let mut start_local = None;
        let mut copy = false;
        let mut show = false;
        ui.horizontal_wrapped(|ui| {
            use super::local_models_panel::LocalStatus;
            match (&self.open.analysis.asking, &local) {
                (Some(asking), _) => {
                    ui.spinner();
                    ui.label(format!("Asking {}…", asking.model));
                    if ui.button("Cancel").clicked() {
                        asking.cancelled.store(true, Ordering::Relaxed);
                        self.open.analysis.asking = None;
                        self.open.analysis.asked =
                            Some(("Stopped waiting for the model's answer.".into(), false));
                    }
                }
                (None, LocalStatus::Starting(model)) if connected => {
                    ui.spinner();
                    ui.label(format!("Starting {}…", model.name));
                }
                (None, LocalStatus::Stopped(model)) if connected => {
                    if ui
                        .button(format!("Start {}", model.name))
                        .on_hover_text(format!(
                            "Load {} into memory (about {:.0} GB) to ask it",
                            model.name, model.size_gb
                        ))
                        .clicked()
                    {
                        start_local = Some(*model);
                    }
                }
                (None, _) if connected => {
                    start = ui
                        .add_enabled(
                            has_request && self.open.analysis.making.is_none(),
                            egui::Button::new("Ask"),
                        )
                        .on_hover_text(format!(
                            "Ask {} for a plan; plans that cannot be read or have problems \
                             are sent back to be corrected",
                            model_name
                        ))
                        .clicked();
                }
                (None, _) => {}
            }
            copy = ui
                .add_enabled(has_request, egui::Button::new("Copy prompt"))
                .on_hover_text(
                    "Copy instructions, the plan's format, the dataset's description, \
                     columns and views, and the request, to paste into a chat assistant",
                )
                .clicked();
            show = ui
                .add_enabled(has_request, egui::Button::new("Show prompt"))
                .on_hover_text("Show what is sent")
                .clicked();
        });
        if copy || show {
            let links = self.planning_links();
            let doc = self.open.document.as_ref().unwrap();
            match analysis::prompt(doc, &revision, &self.open.analysis.request, &links) {
                Ok(prompt) if show => self.open.analysis.shown_prompt = Some(prompt),
                Ok(prompt) => {
                    self.status = format!(
                        "Copied a prompt of {} characters. Paste it into an assistant, \
                         then paste its reply in the Analysis assistant.",
                        prompt.chars().count()
                    );
                    self.error = false;
                    ui.ctx().copy_text(prompt);
                }
                Err(error) => self.show_error(error),
            }
        }
        if !connected {
            ui.weak("Settings → Assistant… connects a model to ask from here.");
        }
        if let Some(model) = start_local {
            let ctx = ui.ctx().clone();
            self.run_local_action(&ctx, super::local_models_panel::LocalAction::Use(model));
        }
        if start {
            self.start_planning(ui.ctx(), &revision);
        }
        if let Some((note, warning)) = &self.open.analysis.asked {
            if *warning {
                ui.colored_label(ui.visuals().warn_fg_color, note);
            } else {
                ui.weak(note);
            }
        }
        egui::CollapsingHeader::new("Reply")
            .id_salt("analysis_reply")
            .default_open(true)
            .open(std::mem::take(&mut self.open.analysis.fold_reply).then_some(false))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("analysis_reply_scroll")
                    .max_height(160.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.open.analysis.reply)
                                .code_editor()
                                .desired_rows(4)
                                .desired_width(f32::INFINITY)
                                .hint_text(
                                    "The model's reply, or one pasted from a chat assistant",
                                ),
                        );
                    });
                if ui
                    .add_enabled(
                        !self.open.analysis.reply.trim().is_empty()
                            && self.open.analysis.making.is_none(),
                        egui::Button::new("Read plan"),
                    )
                    .on_hover_text("Read the plan in the reply, replacing the one below")
                    .clicked()
                {
                    self.read_plan();
                }
            });
        if let Some(problem) = &self.open.analysis.unread {
            ui.colored_label(ui.visuals().error_fg_color, problem);
            if ui
                .button("Copy problems")
                .on_hover_text(
                    "Copy the problems as a message asking the assistant to correct its plan",
                )
                .clicked()
            {
                ui.ctx().copy_text(analysis::correction(problem));
            }
        }
        if self.open.analysis.plan.is_some() {
            ui.separator();
            self.plan_editor(ui);
        }
    }

    /// Read the reply's plan, replacing the one shown.
    fn read_plan(&mut self) {
        match analysis::parse_plan(&self.open.analysis.reply) {
            Ok(plan) => {
                self.open.analysis.plan = Some(EditedPlan::new(plan));
                self.open.analysis.unread = None;
            }
            Err(error) => {
                self.open.analysis.unread = Some(format!("{error:#}"));
            }
        }
    }

    /// The project's links for planned views, whose steps are applied
    /// without being seen first: what to do with a row that matches several
    /// is left to the user where a link does not say.
    fn planning_links(&self) -> AssistantLinks {
        let Some(document) = &self.open.document else {
            return AssistantLinks::default();
        };
        AssistantLinks::read(&document.workspace, &self.link_offers().links, false)
    }

    fn start_planning(&mut self, ctx: &egui::Context, revision: &Revision) {
        let links = self.planning_links();
        let Some(doc) = &self.open.document else {
            return;
        };
        let settings = &self.app_settings.assistant;
        let request = &self.open.analysis.request;
        let parts = match analysis::prompt_parts(doc, revision, request, &links) {
            Ok(parts) => parts,
            Err(error) => {
                self.show_error(error);
                return;
            }
        };
        let names: Vec<String> = analysis::dataset_views(doc)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let connection = settings.connection.clone();
        let key = Some(self.assistant_key.trim().to_owned())
            .filter(|key| !key.is_empty())
            .or_else(|| connection.key_from_environment());
        let (sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancelled);
        let model = connection.model.trim().to_owned();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let length = parts.fixed.len() + parts.view.len();
            let result =
                analysis::ask_for_plan(&connection, key.as_deref(), parts, &names, &|| {
                    stop.load(Ordering::Relaxed)
                })
                .map(|attempt| (attempt, length));
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        self.open.analysis.asked = None;
        self.open.analysis.asking = Some(Asking {
            model,
            receiver,
            cancelled,
        });
    }

    /// Take a finished answer as the reply, and its plan.
    fn collect_plan(&mut self) {
        let Some(asking) = &self.open.analysis.asking else {
            return;
        };
        let result = match asking.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Asking the model stopped"))
            }
        };
        let asking = self.open.analysis.asking.take().unwrap();
        match result {
            Err(error) => self.open.analysis.asked = Some((format!("{error:#}"), true)),
            Ok((attempt, length)) => {
                self.open.analysis.reply = attempt.text().to_owned();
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
                let warning = attempt.cut_prompt(length);
                if let Some(warning) = &warning {
                    note.push(' ');
                    note.push_str(warning);
                }
                self.open.analysis.asked = Some((note, warning.is_some()));
                self.read_plan();
                self.open.analysis.fold_reply = self.open.analysis.plan.is_some();
            }
        }
    }

    /// The plan, to edit, and the buttons that use it.
    fn plan_editor(&mut self, ui: &mut egui::Ui) {
        let names: Vec<String> = self
            .open
            .document
            .as_ref()
            .map(|doc| {
                analysis::dataset_views(doc)
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect()
            })
            .unwrap_or_default();
        let Some(edited) = &mut self.open.analysis.plan else {
            return;
        };
        ui.strong("Plan");
        if !edited.plan.explanation.trim().is_empty() {
            ui.label(egui::RichText::new(edited.plan.explanation.trim()).italics());
        }
        let mut add_notes = false;
        if !edited.plan.notes.trim().is_empty() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(egui::RichText::new("Notes").strong());
                ui.add(
                    egui::Label::new(edited.plan.notes.trim())
                        .wrap()
                        .selectable(true),
                );
                add_notes = ui
                    .small_button("Add to dataset info")
                    .on_hover_text("Add the notes to the end of the dataset's info text")
                    .clicked();
            });
        }
        if edited.plan.views.is_empty() {
            ui.weak("The plan has no views.");
        }
        for (index, (view, ticked)) in edited
            .plan
            .views
            .iter_mut()
            .zip(&mut edited.ticked)
            .enumerate()
        {
            planned_view_editor(ui, index, view, ticked);
        }
        if let Some(problems) = analysis::check_plan(&edited.chosen(), &names) {
            ui.colored_label(ui.visuals().warn_fg_color, problems);
        }
        let count = edited.ticked.iter().filter(|ticked| **ticked).count();
        let views = format!("{count} view{}", if count == 1 { "" } else { "s" });
        let idle = self.job.is_none() && self.open.analysis.making.is_none();
        let connected = self.app_settings.assistant.connection.is_set();
        let mut open = false;
        let mut make = false;
        if let Some(making) = &self.open.analysis.making {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(format!(
                    "Making views with {}: {} of {} done…",
                    making.model,
                    making.done,
                    making.indices.len()
                ));
                if ui
                    .button("Cancel")
                    .on_hover_text("Stop after the view being made; views made so far stay")
                    .clicked()
                {
                    making.cancelled.store(true, Ordering::Relaxed);
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                if connected {
                    make = ui
                        .add_enabled(
                            count > 0 && idle,
                            egui::Button::new(format!("Make {views}")),
                        )
                        .on_hover_text(
                            "Make each ticked view in turn: its info text, then the steps the \
                             model proposes for its request, keeping those that fit. Views \
                             open as they are made.",
                        )
                        .clicked();
                }
                open = ui
                    .add_enabled(
                        count > 0 && idle,
                        egui::Button::new(format!("Open {views}")),
                    )
                    .on_hover_text(
                        "Open each ticked view with only its info text. Its request waits in \
                         the view's Assistant section, to ask for its steps there.",
                    )
                    .clicked();
            });
        }
        if add_notes {
            self.add_notes_to_info();
        }
        if open {
            if let Err(error) = self.open_plan() {
                self.show_error(error);
            }
        }
        if make {
            let ctx = ui.ctx().clone();
            self.make_plan(&ctx);
        }
    }

    /// Add the plan's notes to the end of the dataset's info text.
    fn add_notes_to_info(&mut self) {
        let (Some(doc), Some(edited)) = (&mut self.open.document, &self.open.analysis.plan) else {
            return;
        };
        let before = doc.info().to_owned();
        let notes = edited.plan.notes.trim();
        let info = if before.is_empty() {
            notes.to_owned()
        } else {
            format!("{before}\n\n{notes}")
        };
        doc.set_info(&info);
        // An Info tab showing the text as it was follows it.
        if self.open.info_open && self.open.info_text.trim() == before {
            doc.info().clone_into(&mut self.open.info_text);
        }
        self.status = "Added the plan's notes to the dataset's info.".into();
        self.error = false;
    }

    /// Open the ticked views of the plan, each with its info text, and leave
    /// each view's request in its Assistant section.
    pub(super) fn open_plan(&mut self) -> Result<()> {
        let chosen = self
            .open
            .analysis
            .plan
            .as_ref()
            .context("There is no plan")?
            .chosen();
        let opened = self.open_views(&chosen.to_views(), "the plan")?;
        for (view, id) in chosen.views.iter().zip(&opened) {
            if let Some(id) = id {
                self.open
                    .planned_requests
                    .insert(*id, view.request.trim().to_owned());
            }
        }
        // Views opened are unticked, so they are not opened twice.
        if let Some(edited) = &mut self.open.analysis.plan {
            let mut opened = opened.iter();
            for ticked in edited.ticked.iter_mut().filter(|ticked| **ticked) {
                if opened.next().is_some_and(Option::is_some) {
                    *ticked = false;
                }
            }
        }
        Ok(())
    }

    /// Make the ticked views of the plan in the background, asking the
    /// model for each one's steps in turn.
    pub(super) fn make_plan(&mut self, ctx: &egui::Context) {
        let links = self.planning_links();
        let (Some(doc), Some(revision), Some(edited)) = (
            &self.open.document,
            self.open.revision.clone(),
            &self.open.analysis.plan,
        ) else {
            return;
        };
        let plan = edited.chosen();
        let indices: Vec<usize> = edited
            .ticked
            .iter()
            .enumerate()
            .filter(|(_, ticked)| **ticked)
            .map(|(index, _)| index)
            .collect();
        let dataset_views = analysis::dataset_views(doc);
        let settings = &self.app_settings.assistant;
        let connection = settings.connection.clone();
        let style = settings.style();
        let key = Some(self.assistant_key.trim().to_owned())
            .filter(|key| !key.is_empty())
            .or_else(|| connection.key_from_environment());
        let (sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancelled);
        let model = connection.model.trim().to_owned();
        let thread_revision = Arc::clone(&revision);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = analysis::make_views(
                &connection,
                key.as_deref(),
                &thread_revision,
                &plan,
                |name| {
                    dataset_views
                        .iter()
                        .find(|(view, _)| view == name)
                        .map(|(_, history)| history.clone())
                },
                style,
                &links,
                &|| stop.load(Ordering::Relaxed),
                |view| {
                    let _ = sender.send(MakeEvent::Made(view));
                    ctx.request_repaint();
                },
            );
            let _ = sender.send(MakeEvent::Finished(result));
            ctx.request_repaint();
        });
        self.status = format!("Making {} views with {model}…", indices.len());
        self.error = false;
        self.open.analysis.making = Some(Making {
            model,
            receiver,
            cancelled,
            revision,
            indices,
            done: 0,
            opened: 0,
            report: Vec::new(),
            first: None,
        });
    }

    /// Open each view made since the last frame, and finish when all are.
    fn collect_made_views(&mut self) {
        loop {
            let Some(making) = &mut self.open.analysis.making else {
                return;
            };
            let same_dataset = self
                .open
                .revision
                .as_ref()
                .is_some_and(|revision| Arc::ptr_eq(revision, &making.revision));
            if !same_dataset {
                // The dataset was closed or replaced: its views are not wanted.
                making.cancelled.store(true, Ordering::Relaxed);
                self.open.analysis.making = None;
                return;
            }
            let event = match making.receiver.try_recv() {
                Ok(event) => event,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    MakeEvent::Finished(Err(anyhow::anyhow!("Making the views stopped")))
                }
            };
            match event {
                MakeEvent::Made(view) => {
                    let index = making.indices.get(making.done).copied();
                    making.done += 1;
                    let mut summary = view.summary.clone();
                    let doc = self.open.document.as_mut().expect("the dataset is open");
                    if view.made {
                        // Views open behind the one shown, which stays.
                        let shown = doc.active_view();
                        match doc.add_named_table(&view.name, view.history.clone()) {
                            Ok(id) => {
                                making.first.get_or_insert(id);
                                making.opened += 1;
                                let name = doc
                                    .views()
                                    .into_iter()
                                    .find(|(found, _, _)| *found == id)
                                    .map(|(_, name, _)| name)
                                    .unwrap_or_default();
                                if name != view.name {
                                    summary.push_str(&format!(" Opened as “{name}”."));
                                }
                                if !view.complete {
                                    self.open.planned_requests.insert(id, view.request.clone());
                                }
                            }
                            Err(error) => summary = format!("{}: {error:#}", view.name),
                        }
                        doc.select_view(shown);
                    }
                    if let (Some(index), Some(edited)) = (index, &mut self.open.analysis.plan) {
                        if view.made {
                            if let Some(ticked) = edited.ticked.get_mut(index) {
                                *ticked = false;
                            }
                        }
                    }
                    let complete = view.complete;
                    let making = self.open.analysis.making.as_mut().unwrap();
                    making
                        .report
                        .push(super::views_file::ImportedView::new(summary, complete));
                    self.status = format!(
                        "Making views with {}: {} of {} done…",
                        making.model,
                        making.done,
                        making.indices.len()
                    );
                }
                MakeEvent::Finished(result) => {
                    let making = self.open.analysis.making.take().unwrap();
                    let total = making.indices.len();
                    let made = making.opened;
                    let complete = making
                        .report
                        .iter()
                        .filter(|line| line.is_complete())
                        .count();
                    if let Some(first) = making.first {
                        if let Some(doc) = &mut self.open.document {
                            doc.select_view(first);
                        }
                        self.activate_view();
                        self.table_session = self.table_session.wrapping_add(1);
                    }
                    self.status = match &result {
                        Ok(()) => format!(
                            "Made {made} of {total} views; {complete} in full. Views not made \
                             in full have their request in their Assistant section."
                        ),
                        Err(error) => format!("{error:#}. Made {made} of {total} views."),
                    };
                    self.error = result.is_err() || complete < total;
                    if !making.report.is_empty() {
                        self.views_report = Some(making.report);
                    }
                    return;
                }
            }
        }
    }

    fn analysis_prompt_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.open.analysis.shown_prompt else {
            return;
        };
        let mut open = true;
        egui::Window::new("What is sent for a plan")
            .open(&mut open)
            .default_size([640.0, 480.0])
            .show(ctx, |ui| {
                ui.weak(format!(
                    "{} characters, about {} tokens. The dataset's description, columns, \
                     metadata values and views are sent, with the columns of datasets its \
                     project links, never readings.",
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
            self.open.analysis.shown_prompt = None;
        }
    }
}

/// One planned view: whether to open it, and its name, layout, info and
/// request, to change.
fn planned_view_editor(ui: &mut egui::Ui, index: usize, view: &mut PlannedView, ticked: &mut bool) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.checkbox(ticked, format!("{}.", index + 1));
            ui.add(
                egui::TextEdit::singleline(&mut view.name)
                    .id_salt(("planned_name", index))
                    .desired_width(f32::INFINITY),
            );
        });
        ui.horizontal_wrapped(|ui| match &view.start_from {
            Some(base) if !base.trim().is_empty() => {
                ui.weak(format!(
                    "Starts from “{}”, with its steps and columns.",
                    base.trim()
                ));
            }
            _ => {
                ui.label("Layout");
                let label = match view.layout {
                    Some(PlanLayout::Simplified) => "Simplified",
                    _ => "Full",
                };
                egui::ComboBox::from_id_salt(("planned_layout", index))
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut view.layout, Some(PlanLayout::Full), "Full");
                        ui.selectable_value(
                            &mut view.layout,
                            Some(PlanLayout::Simplified),
                            "Simplified",
                        );
                    });
            }
        });
        ui.add_enabled_ui(*ticked, |ui| {
            ui.label("Info");
            ui.add(
                egui::TextEdit::multiline(&mut view.info)
                    .id_salt(("planned_info", index))
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            ui.label("Request");
            ui.add(
                egui::TextEdit::multiline(&mut view.request)
                    .id_salt(("planned_request", index))
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo, table_view::TableEdit};

    fn demo_app() -> Desktop {
        let ctx = egui::Context::default();
        let mut app = Desktop::default();
        app.open_demo(&ctx, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.job.is_some() && std::time::Instant::now() < deadline {
            app.poll();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.demo_is_open(), "{}", app.status);
        app
    }

    fn frame(app: &mut Desktop) {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| app.analysis_window(ctx));
    }

    #[test]
    fn a_pasted_plan_is_read_edited_and_opened_as_views() -> Result<()> {
        let mut app = demo_app();
        app.open.analysis.open = true;
        app.open.analysis.request = "An overview of PM2.5".into();
        frame(&mut app);
        let plan = Plan {
            explanation: "PM2.5 over the day, by site.".into(),
            notes: "Two sites are too few to compare statistically.".into(),
            views: vec![
                PlannedView {
                    name: "Hourly PM2.5".into(),
                    layout: Some(PlanLayout::Full),
                    start_from: None,
                    info: "Hourly mean PM2.5 at each site.".into(),
                    request: "Aggregate particle-monitor_PM2.5 by site in 1-hour windows.".into(),
                },
                PlannedView {
                    name: "Left out".into(),
                    layout: None,
                    start_from: None,
                    info: "i".into(),
                    request: "r".into(),
                },
                PlannedView {
                    name: "Hourly means, annotated".into(),
                    layout: None,
                    start_from: Some(demo::HOURLY_VIEW.into()),
                    info: "The demo's hourly means.".into(),
                    request: "Sort by the mean, highest first.".into(),
                },
            ],
        };
        app.open.analysis.reply = format!("```json\n{}\n```", serde_json::to_string(&plan)?);
        app.read_plan();
        assert!(app.open.analysis.unread.is_none());
        let edited = app.open.analysis.plan.as_mut().unwrap();
        assert_eq!(edited.plan, plan);
        edited.ticked[1] = false;
        edited.plan.views[0].name = "Hourly PM2.5 by site".into();
        frame(&mut app);

        let before = app.open.document.as_ref().unwrap().views().len();
        app.open_plan()?;
        let doc = app.open.document.as_ref().unwrap();
        let views = doc.views();
        let opened: Vec<_> = views[before..]
            .iter()
            .map(|(_, name, _)| name.as_str())
            .collect();
        assert_eq!(opened, ["Hourly PM2.5 by site", "Hourly means, annotated"]);
        let (first, second) = (views[before].0, views[before + 1].0);
        assert_eq!(
            doc.table_history(first).unwrap().info(),
            "Hourly mean PM2.5 at each site."
        );
        let annotated = doc.table_history(second).unwrap();
        assert_eq!(annotated.info(), "The demo's hourly means.");
        assert_eq!(
            annotated.edits()[..annotated.cursor() - 1],
            doc.saved_table(demo::HOURLY_VIEW).unwrap().edits()[..]
        );
        assert_eq!(
            app.open.planned_requests.get(&first).map(String::as_str),
            Some("Aggregate particle-monitor_PM2.5 by site in 1-hour windows.")
        );
        assert!(app.views_report.is_some());
        // Opened views are unticked; the one left out stays as it was.
        assert_eq!(
            app.open.analysis.plan.as_ref().unwrap().ticked,
            [false, false, false]
        );

        // The notes go to the end of the dataset's info.
        app.open.document.as_mut().unwrap().set_info("Demo logs.");
        app.add_notes_to_info();
        assert_eq!(
            app.open.document.as_ref().unwrap().info(),
            "Demo logs.\n\nTwo sites are too few to compare statistically."
        );

        // A reply without a plan is reported, and the plan kept.
        app.open.analysis.reply = "I can't.".into();
        app.read_plan();
        assert!(app
            .open
            .analysis
            .unread
            .as_deref()
            .unwrap()
            .starts_with("The reply has no JSON"));
        assert!(app.open.analysis.plan.is_some());
        Ok(())
    }

    /// A server answering every request as an OpenAI-compatible model with
    /// `reply`; returns its address.
    fn serve(reply: &'static str) -> String {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let answer = serde_json::json!({
                    "choices": [{"message": {"role": "assistant", "content": reply}}],
                    "usage": {"prompt_tokens": 15000, "completion_tokens": 50},
                })
                .to_string();
                let mut stream = stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        format!("http://{address}/v1")
    }

    #[test]
    fn made_views_open_in_turn_with_their_steps_behind_the_view_shown() -> Result<()> {
        const HOURLY: &str = r#"{"steps":[{"operation":"aggregate","specification":{
            "group_by":["site"],"values":["particle-monitor_PM2.5"],"statistics":["mean"],
            "time":{"field":"timestamp","amount":1,"unit":"hour"},"confidence":95,
            "time_basis":"source_local"}}],"explanation":"Hourly means."}"#;
        let mut app = demo_app();
        app.app_settings.assistant.connection = crate::assistant::connection::Connection {
            url: serve(HOURLY),
            model: "fake".into(),
            constrain: false,
            corrections: 0,
            ..Default::default()
        };
        let planned = |name: &str, start_from: Option<&str>| PlannedView {
            name: name.into(),
            layout: Some(PlanLayout::Full),
            start_from: start_from.map(Into::into),
            info: format!("About {name}."),
            request: "Hourly means by site.".into(),
        };
        app.open.analysis.plan = Some(EditedPlan::new(Plan {
            views: vec![
                planned("Hourly", None),
                planned("Skipped", None),
                // The reply's aggregation does not fit after another one.
                planned("Hourly again", Some("Hourly")),
                planned("Lost", Some("Nowhere")),
            ],
            ..Plan::default()
        }));
        app.open.analysis.plan.as_mut().unwrap().ticked[1] = false;
        let shown = app.open.document.as_ref().unwrap().active_view();
        let before = app.open.document.as_ref().unwrap().views().len();
        let ctx = egui::Context::default();
        app.make_plan(&ctx);
        assert!(app.open.analysis.making.is_some());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.open.analysis.making.is_some() && std::time::Instant::now() < deadline {
            // While views are made, the view shown stays.
            if app
                .open
                .analysis
                .making
                .as_ref()
                .is_some_and(|making| making.opened == 1)
            {
                assert_eq!(app.open.document.as_ref().unwrap().active_view(), shown);
            }
            app.collect_made_views();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.open.analysis.making.is_none(), "{}", app.status);
        let doc = app.open.document.as_ref().unwrap();
        let views = doc.views();
        let opened: Vec<_> = views[before..]
            .iter()
            .map(|(_, name, _)| name.as_str())
            .collect();
        assert_eq!(opened, ["Hourly", "Hourly again"]);
        let (hourly, again) = (views[before].0, views[before + 1].0);
        let history = doc.table_history(hourly).unwrap();
        assert_eq!(history.cursor(), 2);
        assert_eq!(history.info(), "About Hourly.");
        assert!(matches!(history.edits()[1], TableEdit::Aggregate { .. }));
        // The second starts from the first as made; its own step did not fit.
        let history = doc.table_history(again).unwrap();
        assert_eq!(history.cursor(), 3);
        assert_eq!(history.info(), "About Hourly again.");
        // The first view made is shown once all are.
        assert_eq!(doc.active_view(), hourly);
        // A view not made in full has its request waiting.
        assert!(!app.open.planned_requests.contains_key(&hourly));
        assert_eq!(
            app.open.planned_requests.get(&again).map(String::as_str),
            Some("Hourly means by site.")
        );
        assert_eq!(
            app.open.analysis.plan.as_ref().unwrap().ticked,
            [false, false, false, true]
        );
        assert!(
            app.status.starts_with("Made 2 of 3 views; 1 in full."),
            "{}",
            app.status
        );
        let report = app.views_report.as_ref().unwrap();
        assert_eq!(report.len(), 3);
        assert!(report[0].is_complete() && !report[1].is_complete());
        Ok(())
    }
}
