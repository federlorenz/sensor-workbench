//! Models on this computer, in Settings → Assistant…: download the
//! suggested models and llama.cpp's server, and start and stop the server
//! with one of them, which the Assistant then asks.
use super::*;
use sensor_workbench::local_models::{
    self, LocalModel, ModelState, Progress, Server, Sources, Store, MODELS,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};

/// The local models' state, kept while the app runs.
#[derive(Default)]
pub(super) struct LocalModels {
    task: Option<Task>,
    /// The server, while it runs.
    server: Option<Server>,
    /// The last outcome, and whether it is an error.
    message: Option<(String, bool)>,
    /// A model whose deletion awaits a second click.
    confirm_delete: Option<&'static str>,
}

/// A download, or a server starting, running in the background.
struct Task {
    model: &'static LocalModel,
    starting: bool,
    progress: Arc<Mutex<Option<Progress>>>,
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<Option<Server>>>,
}

/// What the panel asks for.
pub(super) enum LocalAction {
    Download(&'static LocalModel),
    Use(&'static LocalModel),
    Cancel,
    Stop,
    Delete(&'static LocalModel),
}

/// Whether the Assistant's local model is ready to ask.
pub(super) enum LocalStatus {
    /// The connection is not to a local model.
    None,
    /// The model is chosen, but its server is not running.
    Stopped(&'static LocalModel),
    Starting(&'static LocalModel),
    Running,
}

impl LocalModels {
    /// The model running, if any.
    pub(super) fn running(&mut self) -> Option<&'static LocalModel> {
        let server = self.server.as_mut()?;
        if server.is_running() {
            Some(server.model)
        } else {
            let tail = server.log_tail();
            let name = server.model.name;
            self.server = None;
            self.message = Some((format!("{name}'s server stopped:\n{tail}"), true));
            None
        }
    }
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

impl Desktop {
    /// The local model the Assistant's connection names, if any.
    pub(super) fn local_model_chosen(&self) -> Option<&'static LocalModel> {
        let connection = &self.app_settings.assistant.connection;
        (connection.provider == sensor_workbench::assistant::connection::Provider::OpenAiCompatible)
            .then(|| local_models::model(connection.model.trim()))
            .flatten()
            .filter(|model| self.app_settings.assistant.local_model == model.id)
    }

    pub(super) fn local_status(&mut self) -> LocalStatus {
        let Some(model) = self.local_model_chosen() else {
            return LocalStatus::None;
        };
        if self.local_models.running() == Some(model) {
            LocalStatus::Running
        } else if self
            .local_models
            .task
            .as_ref()
            .is_some_and(|task| task.starting && task.model.id == model.id)
        {
            LocalStatus::Starting(model)
        } else {
            LocalStatus::Stopped(model)
        }
    }

    /// Take a finished download or start.
    pub(super) fn poll_local_models(&mut self) {
        let Some(task) = &self.local_models.task else {
            return;
        };
        let result = match task.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("The task stopped")),
        };
        let task = self.local_models.task.take().unwrap();
        let name = task.model.name;
        self.local_models.message = Some(match result {
            Err(error) => (format!("{error:#}"), true),
            Ok(None) => (format!("{name} is downloaded."), false),
            Ok(Some(server)) => {
                let settings = &mut self.app_settings.assistant;
                settings.connection = server.connection(&settings.connection);
                settings.local_model = task.model.id.to_owned();
                self.local_models.server = Some(server);
                if let Err(error) = self.app_settings.save() {
                    self.status = format!("{error:#}");
                    self.error = true;
                }
                (
                    format!("{name} is running. The Assistant section asks it."),
                    false,
                )
            }
        });
        let (message, error) = self.local_models.message.clone().unwrap();
        self.status = message.lines().next().unwrap_or_default().to_owned();
        self.error = error;
    }

    pub(super) fn run_local_action(&mut self, ctx: &egui::Context, action: LocalAction) {
        let Some(store) = Store::default_store() else {
            self.local_models.message =
                Some(("There is no folder for the app's data.".into(), true));
            return;
        };
        match action {
            LocalAction::Cancel => {
                if let Some(task) = &self.local_models.task {
                    task.cancel.store(true, Ordering::Relaxed);
                }
            }
            LocalAction::Stop => {
                self.local_models.server = None;
                self.local_models.message = Some(("The model's server is stopped.".into(), false));
            }
            LocalAction::Delete(model) => {
                self.local_models.confirm_delete = None;
                self.local_models.message = Some(match store.remove(model) {
                    Ok(()) => (format!("Deleted {}.", model.name), false),
                    Err(error) => (format!("{error:#}"), true),
                });
            }
            LocalAction::Download(model) | LocalAction::Use(model) => {
                if self.local_models.task.is_some() {
                    return;
                }
                let starting = matches!(action, LocalAction::Use(_));
                if starting {
                    // One model in memory at a time.
                    self.local_models.server = None;
                }
                let (sender, receiver) = mpsc::channel();
                let progress = Arc::new(Mutex::new(None));
                let cancel = Arc::new(AtomicBool::new(false));
                let (shown, stop) = (Arc::clone(&progress), Arc::clone(&cancel));
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let mut report = |step: Progress| {
                        *shown.lock().unwrap() = Some(step);
                        ctx.request_repaint();
                    };
                    let result = if starting {
                        report(Progress {
                            stage: format!("Starting {}: loading it into memory", model.name),
                            done: 0,
                            total: None,
                        });
                        Server::start(&store, model, &stop).map(Some)
                    } else {
                        let sources = Sources::default();
                        store
                            .install_runtime(&sources, &mut report, &stop)
                            .and_then(|_| store.download_model(model, &sources, &mut report, &stop))
                            .map(|_| None)
                    };
                    let _ = sender.send(result);
                    ctx.request_repaint();
                });
                self.local_models.message = None;
                self.local_models.task = Some(Task {
                    model,
                    starting,
                    progress,
                    cancel,
                    receiver,
                });
            }
        }
    }
}

/// The panel, in the Assistant settings for a local server.
pub(super) fn local_models_ui(ui: &mut egui::Ui, local: &mut LocalModels) -> Option<LocalAction> {
    let mut action = None;
    let store = Store::default_store();
    let running = local.running();
    ui.strong("Models on this computer");
    ui.weak(
        "Download a suggested model, then Use it: the app starts llama.cpp's server with \
         it, which holds it in memory until you stop it or close the app.",
    );
    let Some(store) = store else {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "There is no folder for the app's data.",
        );
        return None;
    };
    let task_model = local.task.as_ref().map(|task| task.model.id);
    for model in &MODELS {
        let state = store.state(model);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(250.0, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(250.0);
                    ui.label(model.name).on_hover_text(format!(
                        "{} ({})",
                        model.repository,
                        model.quantisations.join(" or ")
                    ));
                    ui.add(
                        egui::Label::new(egui::RichText::new(model.about).weak().small()).wrap(),
                    );
                },
            );
            ui.allocate_ui_with_layout(
                egui::vec2(170.0, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(170.0);
                    ui.label(match (&state, running == Some(model)) {
                        (_, true) => "Running".to_owned(),
                        (ModelState::Ready(_, size), false) => {
                            format!("Downloaded, {}", gigabytes(*size))
                        }
                        (ModelState::Partial(size), false) => {
                            format!("{} of about {:.0} GB", gigabytes(*size), model.size_gb)
                        }
                        (ModelState::Missing, false) => {
                            format!("About {:.0} GB", model.size_gb.max(1.0))
                        }
                    });
                    if let (Some(task), true) = (&local.task, task_model == Some(model.id)) {
                        if let Some(progress) = task.progress.lock().unwrap().clone() {
                            match progress.total {
                                Some(total) if total > 0 => {
                                    ui.add(
                                        egui::ProgressBar::new(progress.done as f32 / total as f32)
                                            .desired_width(160.0)
                                            .text(gigabytes(progress.done)),
                                    )
                                    .on_hover_text(&progress.stage);
                                }
                                _ => {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spinner();
                                        ui.weak(&progress.stage);
                                    });
                                }
                            }
                        }
                    }
                },
            );
            let busy = local.task.is_some();
            if task_model == Some(model.id) {
                if ui.button("Cancel").clicked() {
                    action = Some(LocalAction::Cancel);
                }
                return;
            }
            if running == Some(model) {
                if ui.button("Stop").clicked() {
                    action = Some(LocalAction::Stop);
                }
                return;
            }
            let (label, chosen) = match state {
                ModelState::Ready(..) => ("Use", LocalAction::Use(model)),
                ModelState::Partial(_) => ("Resume", LocalAction::Download(model)),
                ModelState::Missing => ("Download", LocalAction::Download(model)),
            };
            if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                action = Some(chosen);
            }
            if !matches!(state, ModelState::Missing) {
                if local.confirm_delete == Some(model.id) {
                    if ui
                        .button(egui::RichText::new("Delete it").color(ui.visuals().error_fg_color))
                        .clicked()
                    {
                        action = Some(LocalAction::Delete(model));
                    }
                } else if ui
                    .add_enabled(!busy, egui::Button::new("Delete…"))
                    .clicked()
                {
                    local.confirm_delete = Some(model.id);
                }
            }
        });
        ui.add_space(4.0);
    }
    ui.weak(match store.runtime() {
        Some((_, release)) => format!(
            "llama.cpp's server {release}, and the models, are kept in {}.",
            store.folder.display()
        ),
        None => format!(
            "llama.cpp's server is downloaded with the first model. Both are kept in {}.",
            store.folder.display()
        ),
    });
    if let Some((message, error)) = &local.message {
        if *error {
            ui.colored_label(ui.visuals().error_fg_color, message);
        } else {
            ui.label(message);
        }
    }
    action
}
