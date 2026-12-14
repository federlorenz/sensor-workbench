//! Tools → Analysis assistant…: ask a model, or a chat assistant, which
//! views would answer a question about the whole dataset; look over and edit
//! its plan; and open the views chosen, each with its info text, with the
//! plan's request waiting in its Assistant section.
use super::*;
use sensor_workbench::assistant::{
    analysis::{self, Plan, PlanLayout, PlannedView},
    connection::Attempt,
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
        if !self.analysis.open {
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
        self.analysis.open &= open;
        self.analysis_prompt_window(ctx);
    }

    fn analysis_contents(&mut self, ui: &mut egui::Ui) {
        let (true, Some(revision)) = (self.document.is_some(), self.revision.clone()) else {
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
        let info = self.document.as_ref().map_or("", |doc| doc.info());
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
            egui::TextEdit::multiline(&mut self.analysis.request)
                .id_salt("analysis_request")
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text(
                    "For example: an overview of what this dataset holds and how complete it is",
                ),
        );
        let has_request = !self.analysis.request.trim().is_empty();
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
            match (&self.analysis.asking, &local) {
                (Some(asking), _) => {
                    ui.spinner();
                    ui.label(format!("Asking {}…", asking.model));
                    if ui.button("Cancel").clicked() {
                        asking.cancelled.store(true, Ordering::Relaxed);
                        self.analysis.asking = None;
                        self.analysis.asked =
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
                        .add_enabled(has_request, egui::Button::new("Ask"))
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
            let doc = self.document.as_ref().unwrap();
            match analysis::prompt(doc, &revision, &self.analysis.request) {
                Ok(prompt) if show => self.analysis.shown_prompt = Some(prompt),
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
        if let Some((note, warning)) = &self.analysis.asked {
            if *warning {
                ui.colored_label(ui.visuals().warn_fg_color, note);
            } else {
                ui.weak(note);
            }
        }
        egui::CollapsingHeader::new("Reply")
            .id_salt("analysis_reply")
            .default_open(true)
            .open(std::mem::take(&mut self.analysis.fold_reply).then_some(false))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("analysis_reply_scroll")
                    .max_height(160.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.analysis.reply)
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
                        !self.analysis.reply.trim().is_empty(),
                        egui::Button::new("Read plan"),
                    )
                    .on_hover_text("Read the plan in the reply, replacing the one below")
                    .clicked()
                {
                    self.read_plan();
                }
            });
        if let Some(problem) = &self.analysis.unread {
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
        if self.analysis.plan.is_some() {
            ui.separator();
            self.plan_editor(ui);
        }
    }

    /// Read the reply's plan, replacing the one shown.
    fn read_plan(&mut self) {
        match analysis::parse_plan(&self.analysis.reply) {
            Ok(plan) => {
                self.analysis.plan = Some(EditedPlan::new(plan));
                self.analysis.unread = None;
            }
            Err(error) => {
                self.analysis.unread = Some(format!("{error:#}"));
            }
        }
    }

    fn start_planning(&mut self, ctx: &egui::Context, revision: &Revision) {
        let Some(doc) = &self.document else {
            return;
        };
        let settings = &self.app_settings.assistant;
        let parts = match analysis::prompt_parts(doc, revision, &self.analysis.request) {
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
        self.analysis.asked = None;
        self.analysis.asking = Some(Asking {
            model,
            receiver,
            cancelled,
        });
    }

    /// Take a finished answer as the reply, and its plan.
    fn collect_plan(&mut self) {
        let Some(asking) = &self.analysis.asking else {
            return;
        };
        let result = match asking.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("Asking the model stopped"))
            }
        };
        let asking = self.analysis.asking.take().unwrap();
        match result {
            Err(error) => self.analysis.asked = Some((format!("{error:#}"), true)),
            Ok((attempt, length)) => {
                self.analysis.reply = attempt.text().to_owned();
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
                self.analysis.asked = Some((note, warning.is_some()));
                self.read_plan();
                self.analysis.fold_reply = self.analysis.plan.is_some();
            }
        }
    }

    /// The plan, to edit, and the buttons that use it.
    fn plan_editor(&mut self, ui: &mut egui::Ui) {
        let names: Vec<String> = self
            .document
            .as_ref()
            .map(|doc| {
                analysis::dataset_views(doc)
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect()
            })
            .unwrap_or_default();
        let Some(edited) = &mut self.analysis.plan else {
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
        let open = ui
            .add_enabled(
                count > 0 && self.job.is_none(),
                egui::Button::new(format!(
                    "Open {count} view{}",
                    if count == 1 { "" } else { "s" }
                )),
            )
            .on_hover_text(
                "Open each ticked view with its info text. Its request waits in the view's \
                 Assistant section, to ask for its steps.",
            )
            .clicked();
        if add_notes {
            self.add_notes_to_info();
        }
        if open {
            if let Err(error) = self.open_plan() {
                self.show_error(error);
            }
        }
    }

    /// Add the plan's notes to the end of the dataset's info text.
    fn add_notes_to_info(&mut self) {
        let (Some(doc), Some(edited)) = (&mut self.document, &self.analysis.plan) else {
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
        if self.info_open && self.info_text.trim() == before {
            doc.info().clone_into(&mut self.info_text);
        }
        self.status = "Added the plan's notes to the dataset's info.".into();
        self.error = false;
    }

    /// Open the ticked views of the plan, each with its info text, and leave
    /// each view's request in its Assistant section.
    pub(super) fn open_plan(&mut self) -> Result<()> {
        let chosen = self
            .analysis
            .plan
            .as_ref()
            .context("There is no plan")?
            .chosen();
        let opened = self.open_views(&chosen.to_views(), "the plan")?;
        for (view, id) in chosen.views.iter().zip(&opened) {
            if let Some(id) = id {
                self.planned_requests
                    .insert(*id, view.request.trim().to_owned());
            }
        }
        // Views opened are unticked, so they are not opened twice.
        if let Some(edited) = &mut self.analysis.plan {
            let mut opened = opened.iter();
            for ticked in edited.ticked.iter_mut().filter(|ticked| **ticked) {
                if opened.next().is_some_and(Option::is_some) {
                    *ticked = false;
                }
            }
        }
        Ok(())
    }

    fn analysis_prompt_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.analysis.shown_prompt else {
            return;
        };
        let mut open = true;
        egui::Window::new("What is sent for a plan")
            .open(&mut open)
            .default_size([640.0, 480.0])
            .show(ctx, |ui| {
                ui.weak(format!(
                    "{} characters, about {} tokens. The dataset's description, columns, \
                     metadata values and views are sent, never its readings.",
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
            self.analysis.shown_prompt = None;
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
    use sensor_workbench::demo;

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
        app.analysis.open = true;
        app.analysis.request = "An overview of PM2.5".into();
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
        app.analysis.reply = format!("```json\n{}\n```", serde_json::to_string(&plan)?);
        app.read_plan();
        assert!(app.analysis.unread.is_none());
        let edited = app.analysis.plan.as_mut().unwrap();
        assert_eq!(edited.plan, plan);
        edited.ticked[1] = false;
        edited.plan.views[0].name = "Hourly PM2.5 by site".into();
        frame(&mut app);

        let before = app.document.as_ref().unwrap().views().len();
        app.open_plan()?;
        let doc = app.document.as_ref().unwrap();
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
            app.planned_requests.get(&first).map(String::as_str),
            Some("Aggregate particle-monitor_PM2.5 by site in 1-hour windows.")
        );
        assert!(app.views_report.is_some());
        // Opened views are unticked; the one left out stays as it was.
        assert_eq!(
            app.analysis.plan.as_ref().unwrap().ticked,
            [false, false, false]
        );

        // The notes go to the end of the dataset's info.
        app.document.as_mut().unwrap().set_info("Demo logs.");
        app.add_notes_to_info();
        assert_eq!(
            app.document.as_ref().unwrap().info(),
            "Demo logs.\n\nTwo sites are too few to compare statistically."
        );

        // A reply without a plan is reported, and the plan kept.
        app.analysis.reply = "I can't.".into();
        app.read_plan();
        assert!(app
            .analysis
            .unread
            .as_deref()
            .unwrap()
            .starts_with("The reply has no JSON"));
        assert!(app.analysis.plan.is_some());
        Ok(())
    }
}
