//! The open project: its menu, its screen, and opening and closing its
//! datasets with it. The screen is the first tab of the row of datasets, and
//! takes the place of the shown dataset's views while it is chosen.
use super::*;
use crate::projects::{self, Project, ProjectStep};

/// The field a name is typed in, which takes the cursor when it opens.
const RENAME_FIELD: &str = "project_rename";

/// The project part of the window.
#[derive(Default)]
pub(super) struct ProjectState {
    pub(super) project: Option<Project>,
    /// Whether its screen shows, rather than the dataset's views.
    pub(super) shown: bool,
    pub(super) dialog: Option<ProjectDialog>,
    /// What to open once the project open now is closed.
    next: Option<Next>,
    /// A name being typed: the project's, or a dataset's.
    renaming: Option<(Named, String)>,
    pub(super) links: project_links::ProjectLinks,
    /// The filters shared between its linked datasets.
    pub(super) shared: shared_filters::SharedFilters,
    /// The columns taken from other datasets in the inputs of its views.
    pub(super) columns: linked_columns::ColumnsFrom,
    pub(super) views_prompt: Option<project_views::ViewsPrompt>,
    /// The view to open once its dataset is.
    pub(super) opening_view: Option<String>,
    pub(super) versions: crate::project_versions::Versions,
    /// What changed in the datasets of each view, by its name, and when
    /// that was last looked at.
    pub(super) changes: BTreeMap<String, Vec<String>>,
    pub(super) looked: Option<std::time::Instant>,
    /// Whether the last step from the links was made, which closes the form.
    link_saved: bool,
    /// What was collected, to say once the copies are open in place of the
    /// originals.
    collected: Option<String>,
}

/// What a name typed on the project's screen is of.
#[derive(Clone, PartialEq)]
enum Named {
    Project,
    Dataset(String),
    View(String),
}

pub(super) struct ProjectDialog {
    new: bool,
    folder: String,
    /// Whether a new project starts with the datasets open.
    add_open: bool,
}

#[derive(Clone)]
enum Next {
    Open(PathBuf),
    Create { folder: PathBuf, add_open: bool },
}

/// What was clicked in the project's screen.
enum Act {
    Step(ProjectStep),
    LinkStep(ProjectStep),
    Map(project_map::MapAct),
    Collect,
    Undo,
    Redo,
    Show(PathBuf),
    Add(PathBuf),
    AddFile,
    Locate(String),
    Rename(Named, String),
    RenameView(String, String),
    View(project_views::ViewAct),
    StopRenaming,
}

impl Desktop {
    /// What the row calls a dataset: its name in the project, if it is in
    /// it.
    pub(super) fn dataset_title(&self, dataset: &DatasetState) -> String {
        self.projects
            .project
            .as_ref()
            .and_then(|project| Some(project.dataset_of(&dataset.file()?)?.name.clone()))
            .unwrap_or_else(|| dataset.title())
    }

    /// Whether the project's screen is what the window shows.
    pub(super) fn project_shown(&self) -> bool {
        self.projects.shown && self.projects.project.is_some()
    }

    pub(super) fn project_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.menu_button("Project", |ui| {
            let idle = self.job.is_none();
            for (new, label) in [(true, "New project…"), (false, "Open project…")] {
                if ui.add_enabled(idle, egui::Button::new(label)).clicked() {
                    self.show_project_dialog(new);
                    ui.close_menu();
                }
            }
            let open = self.projects.project.is_some();
            if ui
                .add_enabled(open, egui::Button::new("Show project"))
                .clicked()
            {
                self.projects.shown = true;
                ui.close_menu();
            }
            if ui
                .add_enabled(idle && open, egui::Button::new("Close project"))
                .on_hover_text("Close it and its datasets")
                .clicked()
            {
                self.projects.next = None;
                self.close_project(ctx);
                ui.close_menu();
            }
        });
    }

    pub(super) fn show_project_dialog(&mut self, new: bool) {
        self.projects.dialog = Some(ProjectDialog {
            new,
            folder: String::new(),
            add_open: true,
        });
    }

    /// The question for a project's folder.
    pub(super) fn project_popup(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        let Some(mut dialog) = self.projects.dialog.take() else {
            return;
        };
        let project_open = self.projects.project.is_some();
        let saved_open = self.datasets().any(|dataset| dataset.file().is_some());
        let response = egui::Modal::new(egui::Id::new("project_dialog")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(if dialog.new {
                "New project"
            } else {
                "Open project"
            });
            ui.label("Project folder");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut dialog.folder).desired_width(460.0));
                if ui.button("Browse…").clicked() {
                    browse_path(
                        parent,
                        &mut dialog.folder,
                        "Project folder",
                        PathDialog::Folder,
                    );
                }
            });
            if dialog.new {
                ui.weak(format!(
                    "A folder for the project; a new one is made if it does not exist. SWBench \
                     keeps a {} file in it.",
                    projects::FILE
                ));
                if saved_open && !project_open {
                    ui.checkbox(&mut dialog.add_open, "Add the saved datasets open now");
                }
            } else {
                ui.weak(format!(
                    "The folder with the project's {} file.",
                    projects::FILE
                ));
            }
            if project_open {
                ui.label("The project open now, and its datasets, close first.");
            }
            ui.separator();
            ui.horizontal(|ui| {
                let label = if dialog.new {
                    "Create project"
                } else {
                    "Open project"
                };
                if ui
                    .add_enabled(!dialog.folder.trim().is_empty(), egui::Button::new(label))
                    .clicked()
                {
                    Some(true)
                } else {
                    ui.button("Cancel").clicked().then_some(false)
                }
            })
            .inner
        });
        match response.inner {
            Some(true) => {
                let folder = PathBuf::from(dialog.folder.trim());
                let next = if dialog.new {
                    Next::Create {
                        folder,
                        add_open: dialog.add_open,
                    }
                } else {
                    Next::Open(folder)
                };
                self.go_to_project(ctx, next);
            }
            Some(false) => {}
            None if response.should_close() => {}
            None => self.projects.dialog = Some(dialog),
        }
    }

    /// Open or create a project, closing the one open first.
    fn go_to_project(&mut self, ctx: &egui::Context, next: Next) {
        // One that cannot open leaves the project open now as it is.
        if let Next::Open(path) = &next {
            if let Err(error) = Project::open(path) {
                self.show_error(error);
                return;
            }
        }
        self.projects.next = Some(next);
        self.close_project(ctx);
    }

    #[cfg(test)]
    pub(super) fn open_project(&mut self, ctx: &egui::Context, folder: &Path) {
        self.go_to_project(ctx, Next::Open(folder.to_owned()));
    }

    /// Close the project and its datasets, asking about each with unsaved
    /// changes in turn, then open what was to follow.
    pub(super) fn close_project(&mut self, ctx: &egui::Context) {
        if self.ask_about_views_before(Unsaved::Project) {
            return;
        }
        if let Some(project) = &self.projects.project {
            let members: Vec<u64> = self
                .datasets()
                .filter(|dataset| {
                    dataset
                        .file()
                        .is_some_and(|file| project.dataset_of(&file).is_some())
                })
                .map(|dataset| dataset.id)
                .collect();
            if !self.can_switch() {
                self.show_error(anyhow::anyhow!(
                    "Wait for the work in progress to finish, or cancel it"
                ));
                return;
            }
            let asks = self.datasets().position(|dataset| {
                members.contains(&dataset.id)
                    && !dataset.left_unsaved
                    && dataset.has_unsaved_changes()
            });
            if let Some(at) = asks {
                self.show_dataset(at);
                self.projects.shown = false;
                self.unsaved_prompt = Some(Unsaved::Project);
                return;
            }
            for id in members {
                let at = self.datasets().position(|dataset| dataset.id == id);
                if let Some(at) = at {
                    self.drop_dataset(at);
                }
            }
            self.status = format!("Closed the project {}.", project_name(&self.projects));
            self.error = false;
            self.projects.project = None;
            self.projects.shown = false;
            self.projects.renaming = None;
            self.projects.links = Default::default();
        }
        self.stay_open();
        let result = match self.projects.next.take() {
            None => return,
            Some(Next::Open(path)) => Project::open(&path),
            Some(Next::Create { folder, add_open }) => {
                Project::create(&folder).and_then(|mut project| {
                    let files: Vec<_> = self.datasets().filter_map(DatasetState::file).collect();
                    for file in files.iter().filter(|_| add_open) {
                        let step = project.adding(file)?;
                        project.push(step)?;
                    }
                    Ok(project)
                })
            }
        };
        match result {
            Ok(project) => {
                self.status = format!("Opened the project {}.", project.name());
                self.error = false;
                self.projects.project = Some(project);
                self.projects.shown = true;
                self.open_project_datasets(ctx);
            }
            Err(error) => self.show_error(error),
        }
    }

    /// Forget which datasets were to be left unsaved, once all are closed or
    /// the closing was cancelled.
    fn stay_open(&mut self) {
        let next = self.projects.next.take();
        self.stay();
        self.projects.next = next;
    }

    /// Closing was cancelled: nothing follows it.
    pub(super) fn cancel_project_change(&mut self) {
        self.projects.next = None;
    }

    /// Open the project's datasets that are not open, in one go. Those that
    /// can't be are named in the status bar, and the rest open.
    fn open_project_datasets(&mut self, ctx: &egui::Context) {
        let Some(project) = &self.projects.project else {
            return;
        };
        let files: Vec<_> = project
            .datasets()
            .iter()
            .map(|dataset| (dataset.name.clone(), project.path(dataset)))
            .filter(|(_, path)| self.dataset_of(path).is_none())
            .collect();
        if files.is_empty() {
            return;
        }
        self.run(ctx, "Opening the project’s datasets…", move || {
            Ok(Finished::ProjectOpened(
                files
                    .into_iter()
                    .map(|(name, path)| {
                        let opened = if path.is_file() {
                            project::open(&path)
                        } else {
                            Err(anyhow::anyhow!("its file is missing"))
                        };
                        (name, path, opened)
                    })
                    .collect(),
            ))
        });
    }

    pub(super) fn finish_opening_project(&mut self, datasets: Vec<OpenedDataset>) {
        let mut opened = 0;
        let mut failed = Vec::new();
        for (name, path, dataset) in datasets {
            match dataset {
                Ok((document, revision, workspace)) => {
                    self.add_dataset();
                    let path = path.canonicalize().unwrap_or(path);
                    self.open_from_file(document, revision, workspace, &path);
                    opened += 1;
                }
                Err(error) => failed.push(format!("{name}: {error:#}")),
            }
        }
        self.projects.shown = true;
        let name = project_name(&self.projects);
        let datasets = if opened == 1 { "dataset" } else { "datasets" };
        self.status = self
            .projects
            .collected
            .take()
            .unwrap_or_else(|| format!("Opened the project {name}, with {opened} {datasets}."));
        self.error = !failed.is_empty();
        if self.error {
            self.status += &format!(" Could not open {}", failed.join("; "));
        }
    }

    /// Copy the project's datasets into its folder, if none has unsaved
    /// changes, which a copy would lack.
    pub(super) fn collect_project(&mut self, ctx: &egui::Context) {
        let Some(project) = &self.projects.project else {
            return;
        };
        let unsaved: Vec<_> = self
            .datasets()
            .filter(|dataset| {
                dataset
                    .file()
                    .is_some_and(|file| project.dataset_of(&file).is_some())
                    && dataset.has_unsaved_changes()
            })
            .map(|dataset| self.dataset_title(dataset))
            .collect();
        if !unsaved.is_empty() {
            let error = format!("Save the changes to {} first", unsaved.join(", "));
            self.show_error(anyhow::anyhow!(error));
            return;
        }
        let changed = self.changed_views(|_| true);
        if !changed.is_empty() {
            let names: Vec<_> = changed.into_iter().map(|view| view.name).collect();
            let error = format!("Save the project's views {} first", names.join(", "));
            self.show_error(anyhow::anyhow!(error));
            return;
        }
        let folder = project.folder().to_owned();
        let datasets: Vec<_> = project
            .datasets()
            .iter()
            .map(|dataset| (dataset.name.clone(), project.path(dataset)))
            .collect();
        self.run(ctx, "Collecting the datasets…", move || {
            projects::collect(&folder, &datasets).map(Finished::ProjectCollected)
        });
    }

    pub(super) fn finish_collecting(&mut self, collected: projects::Collected) {
        let Some(project) = &mut self.projects.project else {
            return;
        };
        // The project's own views may link to files it does not have too.
        let mut lacking = collected.lacking;
        for (_, view) in project.views() {
            let own = |name: &str| project.datasets().iter().any(|own| own.name == name);
            let linked = view.linked().into_iter();
            lacking.extend(linked.filter(|name| !own(name)).map(str::to_owned));
        }
        let lacking: Vec<_> = lacking.into_iter().collect();
        let lacking = if lacking.is_empty() {
            String::new()
        } else {
            format!(
                " Views also link to files the folder lacks: {}.",
                lacking.join(", ")
            )
        };
        if collected.files.is_empty() {
            self.status = format!("The project's datasets are all in its folder.{lacking}");
            return;
        }
        // The files open now that the copies replace, or that were saved
        // again.
        let replaced: Vec<PathBuf> = project
            .datasets()
            .iter()
            .filter(|dataset| collected.files.contains_key(&dataset.name))
            .filter_map(|dataset| project.path(dataset).canonicalize().ok())
            .chain(collected.relinked)
            .collect();
        let count = collected.files.len();
        let copied = if count == 1 { "dataset" } else { "datasets" };
        let files = collected.files;
        if let Err(error) = project.push(ProjectStep::Collect { files }) {
            self.show_error(error.context("The datasets were copied, but not into the project"));
            return;
        }
        for path in replaced {
            if let Some(at) = self.dataset_of(&path) {
                self.drop_dataset(at);
            }
        }
        let said = format!("Copied {count} {copied} into the project's folder.{lacking}");
        self.status.clone_from(&said);
        self.error = false;
        self.projects.collected = Some(said);
    }

    /// Open the copies that were collected.
    pub(super) fn reopen_project_datasets(&mut self, ctx: &egui::Context) {
        if self.projects.collected.is_some() && self.job.is_none() {
            self.open_project_datasets(ctx);
            // None were to open.
            if self.job.is_none() {
                self.projects.collected = None;
            }
        }
    }

    /// Undo or redo a step of the project.
    pub(super) fn step_project(&mut self, redo: bool) {
        let Some(project) = &mut self.projects.project else {
            return;
        };
        let result = match redo {
            false if project.can_undo() => project.undo(),
            true if project.can_redo() => project.redo(),
            _ => return,
        };
        self.said(result);
    }

    /// Say how a change to the project went.
    fn said(&mut self, result: Result<()>) {
        self.projects.looked = None;
        self.forget_removed_views();
        match result {
            Ok(()) => {
                self.status = "Project saved.".into();
                self.error = false;
            }
            Err(error) => self.show_error(error),
        }
    }

    /// The project's screen.
    pub(super) fn project_screen(
        &mut self,
        ctx: &egui::Context,
        parent: &eframe::Frame,
        modal_open: bool,
    ) {
        let mut renaming = self.projects.renaming.take();
        let mut links = std::mem::take(&mut self.projects.links);
        let link_saved = std::mem::take(&mut self.projects.link_saved);
        let mut act = None;
        let Some(project) = &self.projects.project else {
            return;
        };
        let open: Vec<_> = self
            .datasets()
            .filter_map(|dataset| Some((dataset.title(), dataset.file()?)))
            .collect();
        let views = self.view_states();
        let nodes = self.map_nodes(project);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .fill(ctx.style().visuals.extreme_bg_color)
                    .inner_margin(CENTRAL_MARGIN),
            )
            .show(ctx, |ui| {
                ui.add_enabled_ui(self.job.is_none() && !modal_open, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("project")
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            ui.set_max_width(ui.available_width().min(900.0));
                            act = show_project(
                                ui,
                                project,
                                &open,
                                &ViewsNow {
                                    states: &views,
                                    changes: &self.projects.changes,
                                    shared: &self.projects.shared,
                                },
                                &mut renaming,
                                (&mut links, &nodes, link_saved),
                            );
                        });
                });
            });
        self.projects.renaming = renaming;
        self.projects.links = links;
        if let Some(act) = act {
            self.act_on_project(ctx, parent, act);
        }
    }

    /// The project's datasets, for its map.
    fn map_nodes(&self, project: &Project) -> Vec<project_map::Node> {
        let datasets = project.datasets().iter();
        datasets
            .map(|dataset| {
                let path = project.path(dataset).canonicalize().ok();
                let file = path.filter(|path| path.is_file());
                let open = self
                    .datasets()
                    .find(|open| file.is_some() && open.file() == file);
                let sources = open
                    .and_then(|open| open.revision.as_ref())
                    .map(|revision| revision.sources.iter().flat_map(|source| &source.shards));
                project_map::Node {
                    name: dataset.name.clone(),
                    file,
                    rows: sources.map(|shards| shards.map(|shard| shard.rows).sum()),
                    shown: self.projects.shared.shown(&dataset.name),
                }
            })
            .collect()
    }

    fn act_on_project(&mut self, ctx: &egui::Context, parent: &eframe::Frame, act: Act) {
        let mut file = String::new();
        if matches!(act, Act::AddFile | Act::Locate(_)) {
            // The picker opens in the project's folder.
            if let Some(project) = &self.projects.project {
                file = project.folder().display().to_string();
            }
            let title = "Dataset file";
            let picked = choose_path(
                parent,
                &file,
                title,
                PathDialog::Open(&[project::EXTENSION]),
            );
            match picked {
                Some(path) => file = path.display().to_string(),
                None => return,
            }
        }
        let Some(project) = &mut self.projects.project else {
            return;
        };
        let result = match act {
            Act::Step(step) => {
                let result = project.push(step);
                if result.is_ok() {
                    self.projects.renaming = None;
                }
                result
            }
            Act::LinkStep(step) => {
                let result = project.push(step);
                self.projects.link_saved = result.is_ok();
                result
            }
            Act::Map(project_map::MapAct::Places(places)) => project.place_on_map(places),
            Act::Map(project_map::MapAct::Told(told)) => {
                // Nobody asked for it, so a project that can't be written,
                // such as a shared one, is no error.
                if project.told_main(told.clone()).is_err() {
                    self.projects.links.map.remember(told);
                }
                return;
            }
            // The links' form opens for it.
            Act::Map(project_map::MapAct::Link(_)) => return,
            Act::Collect => {
                self.collect_project(ctx);
                return;
            }
            Act::Undo => project.undo(),
            Act::Redo => project.redo(),
            Act::Add(path) => project.adding(&path).and_then(|step| project.push(step)),
            Act::AddFile => {
                let path = PathBuf::from(file);
                let result = project.adding(&path).and_then(|step| project.push(step));
                if result.is_ok() {
                    self.open_project_datasets(ctx);
                    return;
                }
                result
            }
            Act::Locate(name) => project
                .place(Path::new(&file))
                .and_then(|file| project.push(ProjectStep::MoveDataset { name, file })),
            Act::Show(path) | Act::Map(project_map::MapAct::Open(path)) => {
                let was_open = self.dataset_of(&path).is_some();
                self.open_dataset_file(ctx, &path, false);
                if was_open {
                    self.projects.shown = false;
                }
                return;
            }
            Act::RenameView(name, to) => {
                let result = self.rename_project_view(&name, &to);
                if result.is_ok() {
                    self.projects.renaming = None;
                }
                result
            }
            Act::View(act) => {
                let saving = matches!(
                    act,
                    project_views::ViewAct::Save(_) | project_views::ViewAct::Check(_)
                );
                let result = self.act_on_view(ctx, act);
                if result.is_ok() && !saving {
                    return;
                }
                result
            }
            Act::Rename(which, name) => {
                self.projects.renaming = Some((which, name));
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(RENAME_FIELD)));
                return;
            }
            Act::StopRenaming => {
                self.projects.renaming = None;
                return;
            }
        };
        self.said(result);
    }
}

/// One of a project's datasets, with its name and path.
pub(super) type OpenedDataset = (
    String,
    PathBuf,
    Result<(Document, Revision, project::ProjectWorkspace)>,
);

fn project_name(projects: &ProjectState) -> String {
    projects
        .project
        .as_ref()
        .map(Project::name)
        .unwrap_or_default()
}

/// A name with a button to change it, or its field while it is changed.
fn name_field(
    ui: &mut egui::Ui,
    name: &str,
    of: Named,
    heading: bool,
    renaming: &mut Option<(Named, String)>,
) -> Option<Act> {
    let mut act = None;
    match renaming {
        Some((which, typed)) if *which == of => {
            let field = ui.add(
                egui::TextEdit::singleline(typed)
                    .id(egui::Id::new(RENAME_FIELD))
                    .desired_width(180.0),
            );
            let entered =
                field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if ui.button("Rename").clicked() || entered {
                let to = typed.trim().to_owned();
                act = Some(match of.clone() {
                    _ if to == name => Act::StopRenaming,
                    Named::Project => Act::Step(ProjectStep::Name { name: to }),
                    Named::Dataset(name) => Act::Step(ProjectStep::RenameDataset { name, to }),
                    Named::View(name) => Act::RenameView(name, to),
                });
            }
            if ui.button("Cancel").clicked()
                || ui.input(|input| input.key_pressed(egui::Key::Escape))
            {
                act = Some(Act::StopRenaming);
            }
        }
        _ => {
            if heading {
                ui.heading(name);
            } else {
                ui.strong(name);
            }
            if ui.small_button("Rename…").clicked() {
                act = Some(Act::Rename(of, name.to_owned()));
            }
        }
    }
    act
}

/// How the project's views stand, what changed in their datasets, by name,
/// and where shared filters reach.
struct ViewsNow<'a> {
    states: &'a BTreeMap<String, project_views::ViewState>,
    changes: &'a BTreeMap<String, Vec<String>>,
    shared: &'a shared_filters::SharedFilters,
}

fn show_project(
    ui: &mut egui::Ui,
    project: &Project,
    open: &[(String, PathBuf)],
    views: &ViewsNow<'_>,
    renaming: &mut Option<(Named, String)>,
    (links, nodes, link_saved): (&mut project_links::ProjectLinks, &[project_map::Node], bool),
) -> Option<Act> {
    let mut act = None;
    ui.horizontal(|ui| {
        act = name_field(ui, &project.name(), Named::Project, true, renaming);
    });
    ui.weak(project.folder().display().to_string());
    ui.separator();

    // The map comes first, once there is something to link.
    let map_first = nodes.len() > 1;
    let mut show_links =
        |ui: &mut egui::Ui| match links.show(ui, project, nodes, views.shared, link_saved) {
            None => None,
            Some(project_links::LinkAct::Step(step)) => Some(Act::LinkStep(step)),
            Some(project_links::LinkAct::Map(done)) => Some(Act::Map(done)),
        };
    let mut linked = None;
    if map_first {
        linked = show_links(ui);
        ui.add_space(12.0);
        ui.separator();
    }

    ui.strong("Datasets");
    if project.datasets().is_empty() {
        ui.weak("None yet. Add saved datasets, to open and use together.");
    }
    egui::Grid::new("project_datasets")
        .num_columns(4)
        .spacing([18.0, 8.0])
        .striped(true)
        .show(ui, |ui| {
            for dataset in project.datasets() {
                let path = project.path(dataset);
                let at = path.canonicalize().ok().filter(|path| path.is_file());
                let is_open = at
                    .as_ref()
                    .is_some_and(|at| open.iter().any(|(_, path)| path == at));
                ui.horizontal(|ui| {
                    act = act.take().or(name_field(
                        ui,
                        &dataset.name,
                        Named::Dataset(dataset.name.clone()),
                        false,
                        renaming,
                    ));
                });
                ui.label(&dataset.file)
                    .on_hover_text(path.display().to_string());
                match (&at, is_open) {
                    (None, _) => ui.colored_label(ui.visuals().error_fg_color, "Missing"),
                    (_, true) => ui.label("Open"),
                    (_, false) => ui.weak("Closed"),
                };
                ui.horizontal(|ui| {
                    match at {
                        Some(at) => {
                            let label = if is_open { "Show" } else { "Open" };
                            if ui.button(label).clicked() {
                                act = Some(Act::Show(at));
                            }
                        }
                        None => {
                            if ui
                                .button("Find…")
                                .on_hover_text("Choose where its file is now")
                                .clicked()
                            {
                                act = Some(Act::Locate(dataset.name.clone()));
                            }
                        }
                    }
                    if ui
                        .button("Remove")
                        .on_hover_text("Leave it out of the project. Its file stays.")
                        .clicked()
                    {
                        act = Some(Act::Step(ProjectStep::RemoveDataset {
                            name: dataset.name.clone(),
                        }));
                    }
                });
                ui.end_row();
            }
        });
    ui.add_space(6.0);
    let outside = project
        .datasets()
        .iter()
        .filter(|dataset| project.is_outside(dataset))
        .count();
    ui.horizontal(|ui| {
        if ui.button("Add dataset file…").clicked() {
            act = Some(Act::AddFile);
        }
        if ui
            .add_enabled(outside > 0, egui::Button::new("Collect into folder"))
            .on_hover_text(
                "Copy the datasets that are elsewhere into the project's folder, to send it \
                 whole. The project then uses the copies; the originals stay as they are.",
            )
            .on_disabled_hover_text("The project's datasets are all in its folder.")
            .clicked()
        {
            act = Some(Act::Collect);
        }
    });
    let others: Vec<_> = open
        .iter()
        .filter(|(_, path)| project.dataset_of(path).is_none())
        .collect();
    if !others.is_empty() {
        ui.add_space(6.0);
        ui.label("Open, but not in the project:");
        for (name, path) in others {
            ui.horizontal(|ui| {
                ui.label(name).on_hover_text(path.display().to_string());
                if ui.button("Add").clicked() {
                    act = Some(Act::Add(path.clone()));
                }
            });
        }
    }

    if !map_first {
        ui.add_space(12.0);
        ui.separator();
        linked = show_links(ui);
    }

    ui.add_space(12.0);
    ui.separator();
    ui.strong("Views");
    if project.views().is_empty() {
        ui.weak(
            "None yet. A view here belongs to the project: its table and plot start from one \
             dataset and can link others in.",
        );
    }
    for (name, view) in project.views() {
        use project_views::{ViewAct, ViewState};
        let state = views.states.get(name).copied();
        let state = state.unwrap_or(ViewState::Closed);
        let changed = views.changes.get(name);
        ui.horizontal(|ui| {
            let of = Named::View(name.clone());
            act = act.take().or(name_field(ui, name, of, false, renaming));
            let label = if state == ViewState::Closed {
                "Open"
            } else {
                "Show"
            };
            if ui.small_button(label).clicked() {
                act = Some(Act::View(ViewAct::Open(name.clone())));
            }
            if ui.small_button("Remove").clicked() {
                act = Some(Act::Step(ProjectStep::RemoveView { name: name.clone() }));
            }
            match state {
                ViewState::Closed => {
                    ui.weak("Closed");
                }
                ViewState::Open => {
                    ui.label("Open");
                }
                ViewState::Changed => {
                    ui.colored_label(ui.visuals().warn_fg_color, "Unsaved steps");
                    if ui.small_button("Save").clicked() {
                        act = Some(Act::View(ViewAct::Save(name.clone())));
                    }
                }
            }
        });
        ui.label(project_views::described(view));
        if let Some(changed) = changed {
            ui.horizontal_wrapped(|ui| {
                project_views::changes_label(ui, changed);
                if project_views::check_button(ui) {
                    act = Some(Act::View(ViewAct::Check(name.clone())));
                }
            });
        }
        ui.add_space(6.0);
    }
    ui.add_space(6.0);
    if let Some(new) = project_views::new_view(ui, project) {
        act = Some(Act::View(new));
    }

    ui.add_space(12.0);
    ui.separator();
    ui.horizontal(|ui| {
        ui.strong("History");
        if ui
            .add_enabled(project.can_undo(), egui::Button::new("Undo"))
            .clicked()
        {
            act = Some(Act::Undo);
        }
        if ui
            .add_enabled(project.can_redo(), egui::Button::new("Redo"))
            .clicked()
        {
            act = Some(Act::Redo);
        }
    });
    let (steps, applied) = project.steps();
    for (index, step) in steps.iter().enumerate() {
        let text = format!("{}. {}", index + 1, step.label());
        if index < applied {
            ui.label(text);
        } else {
            ui.weak(format!("{text} (undone)"));
        }
    }
    ui.weak(format!(
        "Each step is kept in the project's {} as you make it; the \
         datasets, and steps in an open view, are saved on their own.",
        projects::FILE
    ));
    act.or(linked)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(app: &mut Desktop) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.job.is_some() && std::time::Instant::now() < deadline {
            app.poll();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.job.is_none(), "{}", app.status);
    }

    /// A dataset file of one reading.
    fn dataset(temp: &Path, name: &str) -> PathBuf {
        let logs = temp.join("logs").join(name);
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(
            logs.join("p.csv"),
            format!("timestamp,pm25\n2026-01-05T07:00:00Z,{}\n", name.len()),
        )
        .unwrap();
        let cache = temp.join("cache").join(name);
        let config = Config::load(Path::new("demo/schemas.toml")).unwrap();
        let revision = ingest::scan(&logs, &cache, &config).unwrap();
        let document = Document::new(cache.canonicalize().unwrap(), revision.id.clone());
        let path = temp.join(format!("{name}.swb"));
        project::save(&path, &document, &revision).unwrap();
        path.canonicalize().unwrap()
    }

    fn titles(app: &Desktop) -> Vec<String> {
        app.datasets()
            .filter(|dataset| dataset.document.is_some())
            .map(|dataset| app.dataset_title(dataset))
            .collect()
    }

    #[test]
    fn a_project_opens_and_closes_with_its_datasets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let (sensors, survey, other) = (
            dataset(temp.path(), "sensors"),
            dataset(temp.path(), "survey"),
            dataset(temp.path(), "other"),
        );
        let mut app = Desktop::default();
        app.open_dataset_file(&ctx, &sensors, false);
        wait(&mut app);

        // A new project starts with the dataset open.
        let folder = temp.path().join("trial");
        app.go_to_project(
            &ctx,
            Next::Create {
                folder: folder.clone(),
                add_open: true,
            },
        );
        assert!(app.project_shown() && app.job.is_none(), "{}", app.status);
        let project = app.projects.project.as_mut().unwrap();
        let step = project.adding(&survey)?;
        project.push(step)?;
        project.push(ProjectStep::RenameDataset {
            name: "sensors".into(),
            to: "Kitchens".into(),
        })?;
        assert_eq!(titles(&app), ["Kitchens"]);
        app.open_project_datasets(&ctx);
        wait(&mut app);
        assert_eq!(titles(&app), ["Kitchens", "survey"]);
        assert!(app.project_shown());

        // Closing it leaves a dataset that is not its own.
        app.open_dataset_file(&ctx, &other, false);
        wait(&mut app);
        assert!(!app.project_shown());
        app.close_project(&ctx);
        assert_eq!(titles(&app), ["other"]);
        assert!(app.projects.project.is_none() && app.unsaved_prompt.is_none());

        // It opens with all its datasets; one missing is named.
        app.open_project(&ctx, &folder);
        wait(&mut app);
        assert_eq!(titles(&app), ["other", "Kitchens", "survey"]);
        app.close_project(&ctx);
        std::fs::rename(&survey, temp.path().join("away.swb"))?;
        app.open_project(&ctx, &folder);
        wait(&mut app);
        assert_eq!(titles(&app), ["other", "Kitchens"]);
        assert!(app.error && app.status.contains("survey"), "{}", app.status);

        // A folder that is no project leaves this one open.
        app.open_project(&ctx, temp.path());
        assert!(app.error && app.projects.project.is_some());
        app.step_project(false);
        assert_eq!(titles(&app), ["other", "sensors"]);
        Ok(())
    }

    #[test]
    fn closing_a_project_asks_about_each_changed_dataset() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let files = [
            dataset(temp.path(), "one"),
            dataset(temp.path(), "two"),
            dataset(temp.path(), "three"),
        ];
        let mut project = Project::create(&temp.path().join("trial"))?;
        for file in &files[..2] {
            let step = project.adding(file)?;
            project.push(step)?;
        }
        let mut app = Desktop::default();
        app.open_project(&ctx, &temp.path().join("trial"));
        wait(&mut app);
        app.open_dataset_file(&ctx, &files[2], false);
        wait(&mut app);
        // All three have changes.
        for at in 0..3 {
            app.show_dataset(at);
            app.open.saved_form = Some(serde_json::Value::Null);
        }
        app.close_project(&ctx);
        for name in ["one", "two"] {
            assert!(matches!(app.unsaved_prompt.take(), Some(Unsaved::Project)));
            assert_eq!(app.dataset_title(&app.open), name);
            app.open.left_unsaved = true;
            app.proceed(&ctx, Unsaved::Project);
        }
        assert!(app.unsaved_prompt.is_none() && app.projects.project.is_none());
        assert_eq!(titles(&app), ["three"]);
        assert!(app.has_unsaved_changes());

        // Cancelling forgets what was to follow.
        app.projects.next = Some(Next::Open(temp.path().join("trial")));
        app.stay();
        assert!(app.projects.next.is_none());
        Ok(())
    }

    #[test]
    fn collecting_opens_the_copies_in_place_of_the_originals() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let (one, two) = (dataset(temp.path(), "one"), dataset(temp.path(), "two"));
        let folder = temp.path().join("trial");
        let mut project = Project::create(&folder)?;
        for file in [&one, &two] {
            let step = project.adding(file)?;
            project.push(step)?;
        }
        let link = projects::ProjectLink {
            from: "one".into(),
            to: "two".into(),
            view: None,
            pairs: vec![crate::linked::LinkPair {
                column: "identifier".into(),
                other: "timestamp".into(),
                rule: Default::default(),
                within: None,
            }],
            condition: None,
            several: Default::default(),
            once: false,
        };
        project.push(ProjectStep::SetLink {
            name: "pair".into(),
            was: None,
            link,
        })?;
        let mut app = Desktop::default();
        app.open_project(&ctx, &folder);
        wait(&mut app);

        // Both datasets offer the link, each from its side.
        app.show_dataset(0);
        let offers = app.link_offers();
        assert_eq!(offers.open.len(), 1);
        assert_eq!(
            (offers.links[0].0.as_str(), &offers.links[0].1),
            ("pair, to two", &two)
        );
        app.show_dataset(1);
        let offers = app.link_offers();
        assert_eq!(offers.links[0].0, "pair, to one");
        assert_eq!(offers.links[0].2.pairs[0].column, "timestamp");

        // Not with unsaved changes, which the copies would lack.
        let saved = app.open.saved_form.replace(serde_json::Value::Null);
        app.collect_project(&ctx);
        assert!(app.error && app.job.is_none(), "{}", app.status);
        app.open.saved_form = saved;
        app.collect_project(&ctx);
        wait(&mut app);
        app.reopen_project_datasets(&ctx);
        wait(&mut app);
        assert_eq!(app.status, "Copied 2 datasets into the project's folder.");
        assert_eq!(titles(&app), ["one", "two"]);
        let inside = folder.canonicalize()?.join("datasets");
        assert!(app
            .datasets()
            .all(|dataset| dataset.file().unwrap().starts_with(&inside)));
        assert!(one.is_file() && two.is_file());
        assert!(app.projects.collected.is_none());
        Ok(())
    }
}
