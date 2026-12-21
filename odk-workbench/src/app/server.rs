//! The **Server** tab: sign in to ODK Central with a web user's email and
//! password, then see its projects and their forms, and open a form with
//! its submissions. Everything here reads; nothing changes the server.
//!
//! The password goes to the server once and is then forgotten; the session's
//! token stays in memory. The server's address and the email are remembered
//! between runs, in the app's settings folder.
use super::OpenExport;
use anyhow::Result;
use eframe::egui;
use odk_workbench::{
    central::{Download, ExportQuery, FormSummary, Project, Server, Session, SessionEnded, User},
    dataset::Source,
};
use sensor_workbench::desktop::Workbench;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf, sync::mpsc, time::Duration};

pub struct ServerTab {
    address: String,
    email: String,
    password: String,
    signed_in: Option<SignedIn>,
    /// What runs in the background, one thing at a time.
    job: Option<Job>,
    message: Option<(String, bool)>,
}

struct SignedIn {
    session: Session,
    user: User,
    projects: Vec<Project>,
    project: Option<u64>,
    /// Each project's forms, once listed.
    forms: BTreeMap<u64, Vec<FormSummary>>,
}

struct Job {
    /// What it does, as "Signing in…".
    what: String,
    done: mpsc::Receiver<Result<Done>>,
}

enum Done {
    SignedIn {
        session: Session,
        user: User,
        projects: Vec<Project>,
        forms: Option<(u64, Vec<FormSummary>)>,
    },
    Projects {
        projects: Vec<Project>,
        forms: Option<(u64, Vec<FormSummary>)>,
    },
    Forms(u64, Vec<FormSummary>),
    Downloaded(Box<Download>, String, Source),
    SignedOut,
}

/// What is remembered between runs: never the password or the token.
#[derive(Default, Deserialize, Serialize)]
struct Remembered {
    #[serde(default)]
    address: String,
    #[serde(default)]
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
        Self {
            address: remembered.address,
            email: remembered.email,
            password: String::new(),
            signed_in: None,
            job: None,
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
    /// The session signed in to the server at `url`, if any.
    pub fn session_for(&self, url: &str) -> Option<Session> {
        let signed_in = self.signed_in.as_ref()?;
        (signed_in.session.server().url() == url).then(|| signed_in.session.clone())
    }

    /// Ask to sign in to the server at `url`, for a refresh.
    pub fn ask_to_sign_in(&mut self, url: &str) {
        let host = url.split_once("://").map_or(url, |(_, host)| host);
        if self.signed_in.is_some() {
            self.message = Some((
                format!(
                    "The open dataset comes from {host}: sign out, then sign in there to \
                     refresh it."
                ),
                true,
            ));
        } else {
            self.address = url.to_owned();
            self.message = Some((
                format!("Sign in to {host} to refresh the open dataset."),
                false,
            ));
        }
    }

    fn run(&mut self, what: &str, work: impl FnOnce() -> Result<Done> + Send + 'static) {
        let (send, done) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = send.send(work());
        });
        self.message = None;
        self.job = Some(Job {
            what: what.to_owned(),
            done,
        });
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
                Some(project) => Some((project, session.forms(project)?)),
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
                Some(project) => Some((project, session.forms(project)?)),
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
            Ok(Done::Forms(project, session.forms(project)?))
        });
    }

    fn download(&mut self, form: &FormSummary) {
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
        self.run(&what, move || {
            let download = session.download(project, &id, &ExportQuery::default())?;
            Ok(Done::Downloaded(Box::new(download), from, source))
        });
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

    fn remember(&self) {
        let Some(path) = remembered_path() else {
            return;
        };
        let remembered = Remembered {
            address: self.address.clone(),
            email: self.email.trim().to_owned(),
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
            Ok(Done::Forms(project, forms)) => {
                if let Some(signed_in) = &mut self.signed_in {
                    signed_in.forms.insert(project, forms);
                }
            }
            Ok(Done::Downloaded(download, from, source)) => {
                let Download { form, export } = *download;
                return Some(OpenExport::downloaded(form, export, from, source));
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

    fn status(&self, ui: &mut egui::Ui) {
        if let Some(job) = &self.job {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(&job.what);
            });
        }
        if let Some((message, error)) = &self.message {
            if *error {
                ui.colored_label(ui.visuals().error_fg_color, message);
            } else {
                ui.label(message);
            }
        }
    }

    fn sign_in_view(&mut self, ui: &mut egui::Ui) {
        ui.label("Sign in to ODK Central with your web account, to see its projects and open their forms.");
        ui.weak(
            "Your password goes to the server only, and isn't saved. The session lasts until \
             you sign out or close the app. The server's address and your email are remembered.",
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
                    ui.add_sized(
                        [360.0, 20.0],
                        egui::TextEdit::singleline(&mut self.address)
                            .hint_text("https://central.example.org")
                            .background_color(field),
                    );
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
        let busy = self.job.is_some();
        let Some(signed_in) = &self.signed_in else {
            return;
        };
        let mut refresh = false;
        let mut sign_out = false;
        let mut pick = None;
        let mut open = None;
        ui.horizontal(|ui| {
            ui.label(format!(
                "Signed in to {} as {}.",
                signed_in.session.server().host(),
                signed_in.user.display_name
            ));
            ui.add_enabled_ui(!busy, |ui| {
                refresh = ui
                    .button("Refresh")
                    .on_hover_text("List the projects and forms again")
                    .clicked();
                sign_out = ui
                    .button("Sign out")
                    .on_hover_text("End the session on the server")
                    .clicked();
            });
        });
        self.status(ui);
        ui.separator();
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
                let Some(forms) = signed_in.forms.get(&project) else {
                    return;
                };
                if forms.is_empty() {
                    ui.weak("This project has no published forms.");
                    return;
                }
                egui::ScrollArea::both()
                    .id_salt("odk_forms")
                    .show(ui, |ui| {
                        egui::Grid::new("odk_forms_grid")
                            .num_columns(6)
                            .striped(true)
                            .spacing([16.0, 6.0])
                            .show(ui, |ui| {
                                for heading in ["Form", "ID", "Submissions", "Latest", "State", ""]
                                {
                                    ui.weak(heading);
                                }
                                ui.end_row();
                                for form in forms {
                                    ui.label(form.title());
                                    ui.monospace(&form.xml_form_id);
                                    ui.label(
                                        form.submissions.map_or("–".into(), |n| n.to_string()),
                                    );
                                    ui.label(
                                        form.last_submission.as_deref().map_or("–".into(), when),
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
        }
    }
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
