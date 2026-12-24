//! The **Server** tab: sign in to ODK Central with a web user's email and
//! password, then see its projects, their forms and entity lists, and open a
//! form with its submissions, or a list with its entities. Everything here reads. **Allow
//! changes** lets the open dataset's tables change the server, through
//! windows that show each change first.
//!
//! The password goes to the server once and is then forgotten; the session's
//! token stays in memory. The servers' addresses and emails signed in with
//! are remembered between runs, in the app's settings folder. An encrypted
//! form's passphrases go with its download and are then forgotten.
use super::{
    passphrase::{Answer, PassphrasePrompt},
    OpenExport,
};
use anyhow::Result;
use eframe::egui;
use sensor_workbench::{desktop::Workbench, ingest::ScanCancellation};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{mpsc, Arc},
    time::Duration,
};
use swbench::{
    central::{
        Download, EncryptionKey, EntityListSummary, ExportQuery, FormSummary, Project, Server,
        Session, SessionEnded, Unavailable, User,
    },
    dataset::Source,
    entities::EntityList,
};

/// How many servers are remembered.
const REMEMBERED: usize = 8;

pub struct ServerTab {
    /// Whether the tab shows: once a server is used, now or before.
    used: bool,
    address: String,
    email: String,
    password: String,
    /// Servers signed in to before, the latest first.
    recent: Vec<RecentServer>,
    signed_in: Option<SignedIn>,
    /// What runs in the background, one thing at a time.
    job: Option<Job>,
    /// An encrypted form waiting for its passphrases.
    asking: Option<(FormSummary, PassphrasePrompt)>,
    message: Option<(String, bool)>,
}

struct SignedIn {
    session: Session,
    /// Whether the server's submissions and entities may be changed: asked
    /// for at each sign-in, never remembered.
    changes: bool,
    user: User,
    projects: Vec<Project>,
    project: Option<u64>,
    /// Each project's forms and entity lists, once listed.
    forms: BTreeMap<u64, Listed>,
}

/// What a project has to open.
struct Listed {
    forms: Vec<FormSummary>,
    /// None where the server has no entities, or the account can't see them.
    lists: Option<Vec<EntityListSummary>>,
}

fn list(session: &Session, project: u64) -> Result<Listed> {
    Ok(Listed {
        forms: session.forms(project)?,
        lists: match session.entity_lists(project) {
            Ok(lists) => Some(lists),
            Err(error) if error.is::<Unavailable>() => None,
            Err(error) => return Err(error),
        },
    })
}

struct Job {
    /// What it does, as "Signing in…".
    what: String,
    done: mpsc::Receiver<Result<Done>>,
    /// Set for a job that can be stopped, such as a download.
    cancellation: Option<Arc<ScanCancellation>>,
}

enum Done {
    SignedIn {
        session: Session,
        user: User,
        projects: Vec<Project>,
        forms: Option<(u64, Listed)>,
    },
    Projects {
        projects: Vec<Project>,
        forms: Option<(u64, Listed)>,
    },
    Forms(u64, Listed),
    Keys(FormSummary, Vec<EncryptionKey>),
    Downloaded(Box<Download>, String, Source),
    List(EntityList, String, Source),
    SignedOut,
}

/// What is remembered between runs: never a password, passphrase or token.
#[derive(Default, Deserialize, Serialize)]
struct Remembered {
    #[serde(default)]
    servers: Vec<RecentServer>,
    /// The one server remembered before there were several.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    address: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    email: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
struct RecentServer {
    address: String,
    email: String,
}

fn remembered_path() -> Option<PathBuf> {
    // The app's own folder: the tab is made before the app is named.
    Some(super::IDENTITY.config_folder()?.join("server.json"))
}

impl Default for ServerTab {
    fn default() -> Self {
        let remembered: Remembered = remembered_path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut recent = remembered.servers;
        if recent.is_empty() && !remembered.address.is_empty() {
            recent.push(RecentServer {
                address: remembered.address,
                email: remembered.email,
            });
        }
        let last = recent.first().cloned().unwrap_or_default();
        Self {
            used: !recent.is_empty(),
            address: last.address,
            email: last.email,
            password: String::new(),
            recent,
            signed_in: None,
            job: None,
            asking: None,
            message: None,
        }
    }
}

/// The project whose forms show first: the only one, else the first not
/// archived.
fn first_project(projects: &[Project]) -> Option<u64> {
    projects
        .iter()
        .find(|project| project.archived != Some(true))
        .or(projects.first())
        .map(|project| project.id)
}

/// An ISO 8601 time as `2026-03-09 14:02 UTC`.
fn when(time: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(time)
        .map(|time| {
            time.with_timezone(&chrono::Utc)
                .format("%Y-%m-%d %H:%M UTC")
                .to_string()
        })
        .unwrap_or_else(|_| time.to_owned())
}

impl ServerTab {
    /// Whether a server is or was used, so the tab is worth showing.
    pub fn is_used(&self) -> bool {
        self.used
    }

    /// Show the tab from now on.
    pub fn use_it(&mut self) {
        self.used = true;
    }

    /// The session signed in to the server at `url`, if any.
    pub fn session_for(&self, url: &str) -> Option<Session> {
        let signed_in = self.signed_in.as_ref()?;
        (signed_in.session.server().url() == url).then(|| signed_in.session.clone())
    }

    /// The session on the server at `url`, if changes to it are allowed.
    pub fn session_to_change(&self, url: &str) -> Option<Session> {
        self.session_for(url).filter(|_| {
            self.signed_in
                .as_ref()
                .is_some_and(|signed_in| signed_in.changes)
        })
    }

    /// Ask to sign in to the server at `url`, to do `what` with the open
    /// dataset, as "refresh the open dataset".
    pub fn ask_to_sign_in(&mut self, url: &str, what: &str) {
        self.used = true;
        let host = url.split_once("://").map_or(url, |(_, host)| host);
        if self.signed_in.is_some() {
            self.message = Some((
                format!(
                    "The open dataset comes from {host}: sign out, then sign in there to \
                     {what}."
                ),
                true,
            ));
        } else {
            self.address = url.to_owned();
            self.message = Some((format!("Sign in to {host} to {what}."), false));
        }
    }

    fn run(&mut self, what: &str, work: impl FnOnce() -> Result<Done> + Send + 'static) {
        self.run_stoppable(what, None, work);
    }

    /// Run `work` in the background; with a cancellation, it can be stopped.
    fn run_stoppable(
        &mut self,
        what: &str,
        cancellation: Option<Arc<ScanCancellation>>,
        work: impl FnOnce() -> Result<Done> + Send + 'static,
    ) {
        let (send, done) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(work());
        });
        self.message = None;
        self.job = Some(Job {
            what: what.to_owned(),
            done,
            cancellation,
        });
    }

    /// Stop the running job. A request already waiting for the server
    /// ends when it answers; nothing it brings is used.
    fn stop(&mut self) {
        if let Some(job) = self.job.take() {
            if let Some(cancellation) = &job.cancellation {
                cancellation.cancel();
            }
            self.message = Some(("Stopped.".into(), false));
        }
    }

    fn sign_in(&mut self) {
        let server = match Server::parse(&self.address) {
            Ok(server) => server,
            Err(error) => {
                self.message = Some((format!("{error:#}"), true));
                return;
            }
        };
        self.address = server.url().to_owned();
        let email = self.email.trim().to_owned();
        // The password leaves the tab now, and is forgotten once sent.
        let password = std::mem::take(&mut self.password);
        self.run("Signing in…", move || {
            let session = server.sign_in(&email, &password)?;
            drop(password);
            let user = session.user()?;
            let projects = session.projects()?;
            let forms = match first_project(&projects) {
                Some(project) => Some((project, list(&session, project)?)),
                None => None,
            };
            Ok(Done::SignedIn {
                session,
                user,
                projects,
                forms,
            })
        });
    }

    fn refresh(&mut self) {
        let Some(signed_in) = &self.signed_in else {
            return;
        };
        let session = signed_in.session.clone();
        let project = signed_in.project;
        self.run("Refreshing…", move || {
            let projects = session.projects()?;
            let project = project
                .filter(|project| projects.iter().any(|listed| listed.id == *project))
                .or_else(|| first_project(&projects));
            let forms = match project {
                Some(project) => Some((project, list(&session, project)?)),
                None => None,
            };
            Ok(Done::Projects { projects, forms })
        });
    }

    fn list_forms(&mut self, project: u64) {
        let Some(signed_in) = &mut self.signed_in else {
            return;
        };
        signed_in.project = Some(project);
        if signed_in.forms.contains_key(&project) {
            return;
        }
        let session = signed_in.session.clone();
        self.run("Listing forms…", move || {
            Ok(Done::Forms(project, list(&session, project)?))
        });
    }

    /// Download `form`, once its passphrases are known if it is encrypted.
    fn download(&mut self, form: &FormSummary) {
        let Some(signed_in) = &self.signed_in else {
            return;
        };
        let session = signed_in.session.clone();
        let form = form.clone();
        self.run(&format!("Opening {}…", form.title()), move || {
            let keys = session.encryption_keys(form.project_id, &form.xml_form_id)?;
            Ok(Done::Keys(form, keys))
        });
    }

    fn start_download(&mut self, form: &FormSummary, passphrases: BTreeMap<u64, String>) {
        let Some(signed_in) = &self.signed_in else {
            return;
        };
        let session = signed_in.session.clone();
        let (project, id) = (form.project_id, form.xml_form_id.clone());
        let from = session.server().host().to_owned();
        let source = Source::Server {
            url: session.server().url().to_owned(),
            project,
            form: id.clone(),
        };
        let what = match form.submissions {
            Some(count) => format!("Downloading {} and its {count} submissions…", form.title()),
            None => format!("Downloading {} and its submissions…", form.title()),
        };
        let cancellation = Arc::new(ScanCancellation::default());
        let stop = Arc::clone(&cancellation);
        self.run_stoppable(&what, Some(cancellation), move || {
            let query = ExportQuery {
                passphrases,
                ..ExportQuery::default()
            };
            let (download, _) = super::media_store()
                .downloads()
                .download(&session, project, &id, &query, &stop)?;
            // The passphrases are forgotten with the query.
            drop(query);
            Ok(Done::Downloaded(Box::new(download), from, source))
        });
    }

    fn download_list(&mut self, list: &EntityListSummary) {
        let Some(signed_in) = &self.signed_in else {
            return;
        };
        let session = signed_in.session.clone();
        let (project, name) = (list.project_id, list.name.clone());
        let from = session.server().host().to_owned();
        let source = Source::Entities {
            url: session.server().url().to_owned(),
            project,
            list: name.clone(),
        };
        let cancellation = Arc::new(ScanCancellation::default());
        let stop = Arc::clone(&cancellation);
        self.run_stoppable(
            &format!("Downloading the list {name}…"),
            Some(cancellation),
            move || {
                let list = session.entity_list(project, &name, &stop)?;
                Ok(Done::List(list, from, source))
            },
        );
    }

    fn sign_out(&mut self) {
        let Some(signed_in) = self.signed_in.take() else {
            return;
        };
        self.run("Signing out…", move || {
            signed_in.session.sign_out()?;
            Ok(Done::SignedOut)
        });
    }

    fn remember(&mut self) {
        let server = RecentServer {
            address: self.address.clone(),
            email: self.email.trim().to_owned(),
        };
        self.recent
            .retain(|recent| recent.address != server.address);
        self.recent.insert(0, server);
        self.recent.truncate(REMEMBERED);
        self.save_recent();
    }

    fn save_recent(&self) {
        let Some(path) = remembered_path() else {
            return;
        };
        let remembered = Remembered {
            servers: self.recent.clone(),
            ..Remembered::default()
        };
        if let Some(folder) = path.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        if let Ok(json) = serde_json::to_vec_pretty(&remembered) {
            let _ = std::fs::write(path, json);
        }
    }

    /// Take a finished job's outcome; returns the window for a download.
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<OpenExport> {
        if let Some((form, prompt)) = &mut self.asking {
            let mut answer = None;
            egui::Window::new("Encrypted form")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| answer = prompt.show(ui));
            match answer {
                Some(Answer::Download(passphrases)) => {
                    let form = form.clone();
                    self.asking = None;
                    self.start_download(&form, passphrases);
                }
                Some(Answer::Cancel) => self.asking = None,
                None => {}
            }
        }
        let job = self.job.as_ref()?;
        let done = match job.done.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("The request stopped unexpectedly"))
            }
        };
        self.job = None;
        ctx.request_repaint();
        match done {
            Ok(Done::SignedIn {
                session,
                user,
                projects,
                forms,
            }) => {
                let mut signed_in = SignedIn {
                    changes: false,
                    session,
                    user,
                    project: forms.as_ref().map(|(project, _)| *project),
                    projects,
                    forms: BTreeMap::new(),
                };
                signed_in.forms.extend(forms);
                self.signed_in = Some(signed_in);
                self.remember();
            }
            Ok(Done::Projects { projects, forms }) => {
                if let Some(signed_in) = &mut self.signed_in {
                    signed_in.projects = projects;
                    signed_in.forms.clear();
                    signed_in.project = forms.as_ref().map(|(project, _)| *project);
                    signed_in.forms.extend(forms);
                }
            }
            Ok(Done::Keys(form, keys)) => match PassphrasePrompt::new(form.title(), keys) {
                Some(prompt) => self.asking = Some((form, prompt)),
                None => self.start_download(&form, BTreeMap::new()),
            },
            Ok(Done::Forms(project, forms)) => {
                if let Some(signed_in) = &mut self.signed_in {
                    signed_in.forms.insert(project, forms);
                }
            }
            Ok(Done::Downloaded(download, from, source)) => {
                let Download { form, export } = *download;
                return Some(OpenExport::downloaded(form, export, from, source));
            }
            Ok(Done::List(list, from, source)) => {
                return Some(OpenExport::entities(list, from, source));
            }
            Ok(Done::SignedOut) => {
                self.message = Some(("Signed out.".into(), false));
            }
            Err(error) if error.is::<SessionEnded>() => {
                self.signed_in = None;
                self.message = Some((error.to_string(), true));
            }
            Err(error) => self.message = Some((format!("{error:#}"), true)),
        }
        None
    }

    /// Draw the tab.
    pub fn show(&mut self, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
        if self.signed_in.is_some() {
            self.signed_in_view(ui, workbench);
        } else {
            self.sign_in_view(ui);
        }
    }

    fn status(&mut self, ui: &mut egui::Ui) {
        let mut stop = false;
        if let Some(job) = &self.job {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(&job.what);
                if job.cancellation.is_some() {
                    stop = ui
                        .button("Stop")
                        .on_hover_text("Stop the download; nothing it brought is kept")
                        .clicked();
                }
            });
        }
        if stop {
            self.stop();
        }
        if let Some((message, error)) = &self.message {
            if *error {
                ui.colored_label(ui.visuals().error_fg_color, message);
            } else {
                ui.label(message);
            }
        }
    }

    /// The servers signed in to before, to choose one.
    fn recent_menu(&mut self, ui: &mut egui::Ui) {
        if self.recent.is_empty() {
            return;
        }
        let mut chosen = None;
        let mut forget = false;
        ui.menu_button("Recent", |ui| {
            for recent in &self.recent {
                let host = recent
                    .address
                    .split_once("://")
                    .map_or(recent.address.as_str(), |(_, host)| host);
                let label = if recent.email.is_empty() {
                    host.to_owned()
                } else {
                    format!("{host}  ·  {}", recent.email)
                };
                if ui.button(label).clicked() {
                    chosen = Some(recent.clone());
                    ui.close_menu();
                }
            }
            ui.separator();
            if ui
                .button("Forget these")
                .on_hover_text("Clear the list of servers and emails")
                .clicked()
            {
                forget = true;
                ui.close_menu();
            }
        })
        .response
        .on_hover_text("Servers you signed in to before");
        if let Some(recent) = chosen {
            self.address = recent.address;
            self.email = recent.email;
        }
        if forget {
            self.recent.clear();
            self.save_recent();
        }
    }

    fn sign_in_view(&mut self, ui: &mut egui::Ui) {
        ui.label("Sign in to ODK Central with your web account, to see its projects and open their forms.");
        ui.weak(
            "Your password goes to the server only, and isn't saved. The session lasts until \
             you sign out or close the app. Servers and emails you sign in with are remembered, \
             under Recent.",
        );
        ui.add_space(8.0);
        let busy = self.job.is_some();
        let mut submit = false;
        // The central view's color is a text field's, so fields take a
        // button's to show.
        let field = ui.visuals().widgets.inactive.bg_fill;
        ui.add_enabled_ui(!busy, |ui| {
            egui::Grid::new("odk_sign_in")
                .num_columns(2)
                .spacing([8.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Server");
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [360.0, 20.0],
                            egui::TextEdit::singleline(&mut self.address)
                                .hint_text("https://central.example.org")
                                .background_color(field),
                        );
                        self.recent_menu(ui);
                    });
                    ui.end_row();
                    ui.label("Email");
                    ui.add_sized(
                        [360.0, 20.0],
                        egui::TextEdit::singleline(&mut self.email).background_color(field),
                    );
                    ui.end_row();
                    ui.label("Password");
                    let password = ui.add_sized(
                        [360.0, 20.0],
                        egui::TextEdit::singleline(&mut self.password)
                            .password(true)
                            .background_color(field),
                    );
                    submit |= password.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    ui.end_row();
                });
            ui.add_space(6.0);
            let ready = !self.address.trim().is_empty()
                && !self.email.trim().is_empty()
                && !self.password.is_empty();
            submit |= ui
                .add_enabled(ready, egui::Button::new("Sign in"))
                .clicked();
            submit &= ready;
        });
        if submit {
            self.sign_in();
        }
        ui.add_space(6.0);
        self.status(ui);
    }

    fn signed_in_view(&mut self, ui: &mut egui::Ui, workbench: &mut Workbench<'_>) {
        let busy = self.job.is_some() || self.asking.is_some();
        let Some(signed_in) = &mut self.signed_in else {
            return;
        };
        let mut refresh = false;
        let mut sign_out = false;
        let mut pick = None;
        let mut open = None;
        let mut open_list = None;
        let who = format!(
            "Signed in to {} as {}.",
            signed_in.session.server().host(),
            signed_in.user.display_name
        );
        ui.horizontal(|ui| {
            ui.label(who);
            ui.add_enabled_ui(!busy, |ui| {
                refresh = ui
                    .button("Refresh")
                    .on_hover_text("List the projects, forms and entity lists again")
                    .clicked();
                sign_out = ui
                    .button("Sign out")
                    .on_hover_text("End the session on the server")
                    .clicked();
            });
            ui.checkbox(&mut signed_in.changes, "Allow changes")
                .on_hover_text(
                    "Let this session change submissions and entities on the server, from an \
                     open dataset's tables. Every change is shown before it is sent.",
                );
        });
        self.status(ui);
        ui.separator();
        let Some(signed_in) = &self.signed_in else {
            return;
        };
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(240.0);
                ui.strong("Projects");
                egui::ScrollArea::vertical()
                    .id_salt("odk_projects")
                    .show(ui, |ui| {
                        if signed_in.projects.is_empty() {
                            ui.weak("Your account can see no projects.");
                        }
                        let mut projects: Vec<&Project> = signed_in.projects.iter().collect();
                        projects.sort_by_key(|project| project.archived == Some(true));
                        for project in projects {
                            let mut text = egui::RichText::new(&project.name);
                            if project.archived == Some(true) {
                                text = text.weak();
                            }
                            let response = ui
                                .add_enabled(
                                    !busy,
                                    egui::SelectableLabel::new(
                                        signed_in.project == Some(project.id),
                                        text,
                                    ),
                                )
                                .on_hover_text(project_details(project));
                            if response.clicked() {
                                pick = Some(project.id);
                            }
                        }
                    });
            });
            ui.separator();
            ui.vertical(|ui| {
                let Some(project) = signed_in.project else {
                    ui.weak("Choose a project.");
                    return;
                };
                let name = signed_in
                    .projects
                    .iter()
                    .find(|listed| listed.id == project)
                    .map_or("", |listed| listed.name.as_str());
                ui.strong(format!("Forms in {name}"));
                let Some(Listed { forms, lists }) = signed_in.forms.get(&project) else {
                    return;
                };
                egui::ScrollArea::both()
                    .id_salt("odk_forms")
                    .show(ui, |ui| {
                        if forms.is_empty() {
                            ui.weak("This project has no published forms.");
                        } else {
                            egui::Grid::new("odk_forms_grid")
                                .num_columns(6)
                                .striped(true)
                                .spacing([16.0, 6.0])
                                .show(ui, |ui| {
                                    for heading in
                                        ["Form", "ID", "Submissions", "Latest", "State", ""]
                                    {
                                        ui.weak(heading);
                                    }
                                    ui.end_row();
                                    for form in forms {
                                        ui.label(form.title());
                                        ui.monospace(&form.xml_form_id);
                                        ui.label(
                                            form.submissions
                                                .map_or("–".into(), |n| n.to_string()),
                                        );
                                        ui.label(
                                            form.last_submission
                                                .as_deref()
                                                .map_or("–".into(), when),
                                        );
                                        ui.label(match form.state.as_str() {
                                            "open" => "Open",
                                            "closing" => "Closing",
                                            "closed" => "Closed",
                                            other => other,
                                        });
                                        if ui
                                    .add_enabled(
                                        !busy && !workbench.busy(),
                                        egui::Button::new("Open…"),
                                    )
                                    .on_hover_text(
                                        "Download the form and its submissions, and choose how \
                                         to save them as a dataset",
                                    )
                                    .clicked()
                                {
                                    open = Some(form.clone());
                                }
                                        ui.end_row();
                                    }
                                });
                        }
                        if let Some(list) =
                            entity_lists(ui, lists.as_deref(), !busy && !workbench.busy())
                        {
                            open_list = Some(list);
                        }
                    });
            });
        });
        if refresh {
            self.refresh();
        } else if sign_out {
            self.sign_out();
        } else if let Some(project) = pick {
            self.list_forms(project);
        } else if let Some(form) = open {
            self.download(&form);
        } else if let Some(list) = open_list {
            self.download_list(&list);
        }
    }
}

/// A project's entity lists, if it has any; returns the one to open.
fn entity_lists(
    ui: &mut egui::Ui,
    lists: Option<&[EntityListSummary]>,
    ready: bool,
) -> Option<EntityListSummary> {
    let lists = lists.filter(|lists| !lists.is_empty())?;
    let mut open = None;
    ui.add_space(12.0);
    ui.strong("Entity lists");
    egui::Grid::new("odk_lists_grid")
        .num_columns(5)
        .striped(true)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for heading in ["List", "Entities", "Latest", "Conflicts", ""] {
                ui.weak(heading);
            }
            ui.end_row();
            for list in lists {
                let count = |count: Option<u64>| count.map_or("–".into(), |n| n.to_string());
                ui.monospace(&list.name);
                ui.label(count(list.entities));
                ui.label(list.last_entity.as_deref().map_or("–".into(), when));
                ui.label(count(list.conflicts)).on_hover_text(
                    "Entities updated from two places at once, to settle on the server",
                );
                let button = ui
                    .add_enabled(ready, egui::Button::new("Open…"))
                    .on_hover_text("Download the list's entities, to save as a dataset");
                if button.clicked() {
                    open = Some(list.clone());
                }
                ui.end_row();
            }
        });
    open
}

fn project_details(project: &Project) -> String {
    let mut details = Vec::new();
    if let Some(forms) = project.forms {
        details.push(format!("{forms} forms"));
    }
    if let Some(last) = &project.last_submission {
        details.push(format!("latest submission {}", when(last)));
    }
    if project.archived == Some(true) {
        details.push("archived".into());
    }
    if details.is_empty() {
        project.name.clone()
    } else {
        details.join(", ")
    }
}
