//! A project's views: tables and plots that start from one of its datasets,
//! link others in, and are kept in the project rather than in a dataset.
//!
//! One opens as a tab of the dataset it starts from, noted in
//! `DatasetState::project_views`, and is worked on as any other view. Its
//! steps go to the project when saved. Ordinary tabs close without a word,
//! as they do not claim to be kept; these ask if they have changes.
use super::*;
use crate::{
    project_versions::UsedDataset,
    projects::{Project, ProjectStep, ProjectView},
    table_view::{TableHistory, TableLayout},
    view_bundle::unique_name,
};
use anyhow::{bail, ensure};

/// An open tab of a project's view: its dataset and view ids, and its name
/// in the project.
#[derive(Clone)]
pub(super) struct OpenView {
    dataset: u64,
    view: u64,
    pub(super) name: String,
}

/// “Save changes?” about project's views, and what waits for the answer.
pub(super) struct ViewsPrompt {
    views: Vec<OpenView>,
    then: Then,
}

#[derive(Clone, Copy)]
enum Then {
    CloseTab(u64),
    Go(Unsaved),
}

/// What was clicked in the views section of the project's screen.
pub(super) enum ViewAct {
    New(String),
    Open(String),
    Save(String),
    Check(String),
}

/// How a view of the project stands, for its screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ViewState {
    Closed,
    Open,
    Changed,
}

impl Desktop {
    /// The project's name for a dataset, if it is one of its own.
    pub(super) fn project_name_of(&self, dataset: &DatasetState) -> Option<String> {
        let project = self.projects.project.as_ref()?;
        Some(project.dataset_of(&dataset.file()?)?.name.clone())
    }

    fn open_project_views(&self) -> impl Iterator<Item = (&DatasetState, OpenView)> {
        self.datasets().flat_map(|dataset| {
            dataset.project_views.iter().map(move |(&view, name)| {
                let open = OpenView {
                    dataset: dataset.id,
                    view,
                    name: name.clone(),
                };
                (dataset, open)
            })
        })
    }

    /// The view of the project that an open tab now makes.
    fn view_now(&self, dataset: &DatasetState, view: u64) -> Result<ProjectView> {
        let project = self.projects.project.as_ref();
        let project = project.context("No project is open")?;
        let document = dataset.document.as_ref().context("No dataset is open")?;
        let name = self
            .project_name_of(dataset)
            .context("Add the dataset to the project first")?;
        let history = document
            .table_history(view)
            .context("Only a table view can be kept in the project")?;
        project.view_of(&name, &document.workspace, history)
    }

    /// The project's views with changes it does not have, among those open
    /// in the datasets `of` picks.
    pub(super) fn changed_views(&self, of: impl Fn(&DatasetState) -> bool) -> Vec<OpenView> {
        let Some(project) = &self.projects.project else {
            return Vec::new();
        };
        self.open_project_views()
            .filter(|(dataset, _)| of(dataset))
            .filter(|(dataset, open)| {
                // One whose steps cannot be read has something to lose too.
                let now = self.view_now(dataset, open.view).ok();
                let kept = project.view(&open.name);
                !now.zip(kept)
                    .is_some_and(|(now, kept)| now.same_steps(kept))
            })
            .map(|(_, open)| open)
            .collect()
    }

    pub(super) fn view_states(&self) -> BTreeMap<String, ViewState> {
        let changed = self.changed_views(|_| true);
        self.open_project_views()
            .map(|(_, open)| {
                let state = if changed.iter().any(|view| view.name == open.name) {
                    ViewState::Changed
                } else {
                    ViewState::Open
                };
                (open.name, state)
            })
            .collect()
    }

    /// Ask what to do with changes to the project's `views` before `then`.
    /// Returns whether there is anything to ask.
    fn ask_about_views(&mut self, views: Vec<OpenView>, then: Then) -> bool {
        if views.is_empty() {
            return false;
        }
        self.projects.views_prompt = Some(ViewsPrompt { views, then });
        true
    }

    /// Ask about changed views before `action`, which closes the dataset
    /// shown, the project or the app.
    pub(super) fn ask_about_views_before(&mut self, action: Unsaved) -> bool {
        let shown = self.open.id;
        let changed = match action {
            Unsaved::Close | Unsaved::Reload => self.changed_views(|dataset| dataset.id == shown),
            Unsaved::Project | Unsaved::Quit => self.changed_views(|_| true),
        };
        self.ask_about_views(changed, Then::Go(action))
    }

    pub(super) fn views_popup(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.projects.views_prompt.take() else {
            return;
        };
        let response = egui::Modal::new(egui::Id::new("changed_views")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("Save changes?");
            let names = prompt.views.iter().map(|view| format!("“{}”", view.name));
            let names: Vec<_> = names.collect();
            let (views, have) = if names.len() == 1 {
                ("view", "has")
            } else {
                ("views", "have")
            };
            ui.label(format!(
                "The {views} {} {have} steps not saved in the project.",
                names.join(", ")
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Save in project").clicked() {
                    Some(Some(true))
                } else if ui.button("Don’t save").clicked() {
                    Some(Some(false))
                } else {
                    ui.button("Cancel").clicked().then_some(None)
                }
            })
            .inner
        });
        let choice = if response.should_close() {
            Some(None)
        } else {
            response.inner
        };
        match choice {
            None => self.projects.views_prompt = Some(prompt),
            Some(None) => self.stay(),
            Some(Some(save)) => self.answer_about_views(ctx, prompt, save),
        }
    }

    fn answer_about_views(&mut self, ctx: &egui::Context, prompt: ViewsPrompt, save: bool) {
        for open in &prompt.views {
            if save {
                if let Err(error) = self.save_open_view(open) {
                    self.stay();
                    self.show_error(error);
                    return;
                }
            } else if let Some(dataset) = self.dataset_mut(open.dataset) {
                // No longer the project's, so nothing asks about it again.
                dataset.project_views.remove(&open.view);
            }
        }
        match prompt.then {
            Then::CloseTab(id) => {
                if self.apply_tab_action(TabAction::Close(id)) {
                    self.activate_view();
                }
            }
            Then::Go(Unsaved::Quit) => self.quit(ctx),
            Then::Go(Unsaved::Project) => self.close_project(ctx),
            Then::Go(action) => self.unless_unsaved(ctx, action),
        }
    }

    fn dataset_mut(&mut self, id: u64) -> Option<&mut DatasetState> {
        if self.open.id == id {
            return Some(&mut self.open);
        }
        self.others.iter_mut().find(|dataset| dataset.id == id)
    }

    fn save_open_view(&mut self, open: &OpenView) -> Result<()> {
        let dataset = self.datasets().find(|dataset| dataset.id == open.dataset);
        let mut view = self.view_now(dataset.context("Its dataset is closed")?, open.view)?;
        let project = self.projects.project.as_ref();
        let kept = project.and_then(|project| project.view(&open.name));
        if kept.is_some_and(|kept| kept.same_steps(&view)) {
            return Ok(());
        }
        let kept = kept.map(|kept| kept.used.clone()).unwrap_or_default();
        view.used = self.used_by(&view, &kept);
        self.push_view_step(ProjectStep::SetView {
            name: open.name.clone(),
            view,
        })
    }

    fn push_view_step(&mut self, step: ProjectStep) -> Result<()> {
        let project = self.projects.project.as_mut();
        project.context("No project is open")?.push(step)?;
        self.projects.looked = None;
        Ok(())
    }

    /// The datasets `view` uses, those in `kept` as they were.
    fn used_by(&mut self, view: &ProjectView, kept: &[UsedDataset]) -> Vec<UsedDataset> {
        let Some(project) = &self.projects.project else {
            return Vec::new();
        };
        let open = revision_of(project, &self.open, &self.others, &view.dataset);
        let versions = &mut self.projects.versions;
        versions.used(project, view, open, kept)
    }

    /// Look now and then whether the datasets of the project's views have
    /// changed since each view was last checked.
    pub(super) fn follow_view_datasets(&mut self, ctx: &egui::Context) {
        const EVERY: std::time::Duration = std::time::Duration::from_secs(2);
        let state = &mut self.projects;
        let views = state.project.as_ref().map_or(0, |p| p.views().len());
        if views == 0 {
            state.changes.clear();
            return;
        }
        ctx.request_repaint_after(EVERY);
        // Work in progress may be saving one of them.
        if self.job.is_some() || state.looked.is_some_and(|looked| looked.elapsed() < EVERY) {
            return;
        }
        self.look_for_changes();
    }

    fn look_for_changes(&mut self) {
        let state = &mut self.projects;
        state.looked = Some(std::time::Instant::now());
        let Some(project) = &state.project else {
            return;
        };
        let mut changes = BTreeMap::new();
        for (name, view) in project.views() {
            let open = revision_of(project, &self.open, &self.others, &view.dataset);
            let changed = state.versions.changes(project, view, open);
            if !changed.is_empty() {
                changes.insert(name.clone(), changed);
            }
        }
        state.changes = changes;
    }

    /// Above a tab of the project's: what changed in its datasets.
    pub(super) fn view_changes(&mut self, ui: &mut egui::Ui) {
        let Some(document) = &self.open.document else {
            return;
        };
        let Some(name) = self.open.project_views.get(&document.active_view()) else {
            return;
        };
        let Some(changes) = self.projects.changes.get(name) else {
            return;
        };
        let name = name.clone();
        let checked = ui
            .horizontal_wrapped(|ui| {
                changes_label(ui, changes);
                check_button(ui)
            })
            .inner;
        ui.separator();
        if checked {
            if let Err(error) = self.check_view(&name) {
                self.show_error(error);
            }
        }
    }

    /// Take the datasets of a view as they are now for checked.
    fn check_view(&mut self, name: &str) -> Result<()> {
        let project = self.projects.project.as_ref();
        let project = project.context("No project is open")?;
        let view = project.view(name).context("The project has no such view")?;
        let open = revision_of(project, &self.open, &self.others, &view.dataset);
        let used = self.projects.versions.checked(project, view, open);
        self.push_view_step(ProjectStep::CheckView {
            name: name.to_owned(),
            used,
        })?;
        self.look_for_changes();
        Ok(())
    }

    /// Keep view `id` of the dataset shown in the project, under its name
    /// there, or its tab's if it is new to it. Returns the name.
    pub(super) fn save_in_project(&mut self, id: u64) -> Result<String> {
        let name = match self.open.project_views.get(&id) {
            Some(name) => name.clone(),
            None => {
                let document = self.open.document.as_ref();
                let views = document.map(Document::views).unwrap_or_default();
                let tab = views.into_iter().find(|(view, _, _)| *view == id);
                let (_, tab, _) = tab.context("Unknown view")?;
                let project = self.projects.project.as_ref();
                let project = project.context("No project is open")?;
                unique_name(&tab, |name| project.view(name).is_some())
            }
        };
        self.save_open_view(&OpenView {
            dataset: self.open.id,
            view: id,
            name: name.clone(),
        })?;
        self.open.project_views.insert(id, name.clone());
        Ok(name)
    }

    /// Whether closing tab `id` waits for an answer about its changes.
    pub(super) fn closing_tab_asks(&mut self, id: u64) -> bool {
        let shown = self.open.id;
        let mut changed = self.changed_views(|dataset| dataset.id == shown);
        changed.retain(|open| open.view == id);
        self.ask_about_views(changed, Then::CloseTab(id))
    }

    /// Tabs of views that the project no longer has, as after an undo, are
    /// ordinary tabs from then on.
    pub(super) fn forget_removed_views(&mut self) {
        let project = &self.projects.project;
        let kept = |name: &String| {
            project
                .as_ref()
                .is_some_and(|project| project.view(name).is_some())
        };
        for dataset in std::iter::once(&mut self.open).chain(&mut self.others) {
            dataset.project_views.retain(|_, name| kept(name));
        }
    }

    /// Rename a view of the project, and its tab if it is open.
    pub(super) fn rename_project_view(&mut self, name: &str, to: &str) -> Result<()> {
        let project = self.projects.project.as_mut();
        project
            .context("No project is open")?
            .push(ProjectStep::RenameView {
                name: name.to_owned(),
                to: to.to_owned(),
            })?;
        for dataset in std::iter::once(&mut self.open).chain(&mut self.others) {
            for (&view, open) in &mut dataset.project_views {
                if open == name {
                    to.clone_into(open);
                    if let Some(document) = &mut dataset.document {
                        // Another tab may have the name; this one keeps its.
                        let _ = document.rename_view(view, to);
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn act_on_view(&mut self, ctx: &egui::Context, act: ViewAct) -> Result<()> {
        match act {
            ViewAct::Check(name) => self.check_view(&name),
            ViewAct::New(dataset) => {
                let project = self.projects.project.as_ref();
                let project = project.context("No project is open")?;
                let name = unique_name(&format!("View of {dataset}"), |name| {
                    project.view(name).is_some()
                });
                let mut view = ProjectView {
                    dataset,
                    layout: TableLayout::Full,
                    steps: Vec::new(),
                    contexts: Vec::new(),
                    used: Vec::new(),
                };
                view.used = self.used_by(&view, &[]);
                self.push_view_step(ProjectStep::SetView {
                    name: name.clone(),
                    view,
                })?;
                self.open_project_view(ctx, &name)
            }
            ViewAct::Open(name) => self.open_project_view(ctx, &name),
            ViewAct::Save(name) => {
                let open = self
                    .open_project_views()
                    .map(|(_, open)| open)
                    .find(|open| open.name == name);
                self.save_open_view(&open.context("The view is not open")?)
            }
        }
    }

    /// Show a view of the project: its tab if it is open, else a new one in
    /// the dataset it starts from, which is opened first if need be.
    fn open_project_view(&mut self, ctx: &egui::Context, name: &str) -> Result<()> {
        let project = self.projects.project.as_ref();
        let project = project.context("No project is open")?;
        let view = project
            .view(name)
            .with_context(|| format!("The project has no view {name:?}"))?;
        let path = project
            .path_of(&view.dataset)
            .context("Its dataset is not in the project")?;
        let Some(at) = self.dataset_of(&path) else {
            ensure!(
                path.is_file(),
                "The file of {} is missing: {}",
                view.dataset,
                path.display()
            );
            self.open_dataset_file(ctx, &path, false);
            self.projects.opening_view = Some(name.to_owned());
            return Ok(());
        };
        self.show_dataset(at);
        ensure!(self.place == at, "Wait for the work in progress to finish");
        let open = self.open.project_views.iter().find(|(_, of)| *of == name);
        let id = match open.map(|(&id, _)| id) {
            Some(id) => id,
            None => self.load_project_view(name)?,
        };
        if let Some(document) = &mut self.open.document {
            document.select_view(id);
        }
        self.open.hidden_views.remove(&id);
        self.projects.shown = false;
        self.activate_view();
        Ok(())
    }

    /// Open a view of the project as a new tab of the dataset shown.
    fn load_project_view(&mut self, name: &str) -> Result<u64> {
        let (Some(project), Some(document), Some(revision)) = (
            &self.projects.project,
            &mut self.open.document,
            &self.open.revision,
        ) else {
            bail!("The view's dataset is not open");
        };
        let view = project.view(name).context("The project has no such view")?;
        let applied = project.open_view(view, &document.workspace, revision);
        let starts = view.steps.is_empty();
        self.status = format!("Project view {name}.");
        self.error = !applied.is_complete();
        if self.error {
            // Its remaining steps are still in the project until it is saved.
            self.status += &format!(" {}", applied.summary());
        }
        let plotted = plots(&applied.history);
        let id = document.add_named_table(name, applied.history)?;
        self.open.project_views.insert(id, name.to_owned());
        if plotted {
            self.open.view_displays.insert(id, ViewDisplay::Plot);
        }
        if starts {
            self.open.table_controls.show_link_section();
        }
        Ok(id)
    }

    /// Open the view that waited for its dataset.
    pub(super) fn open_waiting_view(&mut self, ctx: &egui::Context) {
        if self.job.is_some() {
            return;
        }
        let Some(name) = self.projects.opening_view.take() else {
            return;
        };
        // Not if the dataset could not be opened, which was said.
        let project = self.projects.project.as_ref();
        let path = project.and_then(|project| project.path_of(&project.view(&name)?.dataset));
        if path.is_some_and(|path| self.dataset_of(&path).is_some()) {
            if let Err(error) = self.open_project_view(ctx, &name) {
                self.show_error(error);
            }
        }
    }
}

/// The open data of the project's dataset called `name`, if it is open.
fn revision_of<'a>(
    project: &Project,
    shown: &'a DatasetState,
    others: &'a [DatasetState],
    name: &str,
) -> Option<&'a Revision> {
    let path = project.path_of(name)?.canonicalize().ok()?;
    std::iter::once(shown)
        .chain(others)
        .find(|dataset| dataset.file().as_ref() == Some(&path))?
        .revision
        .as_deref()
}

pub(super) fn changes_label(ui: &mut egui::Ui, changes: &[String]) {
    ui.colored_label(ui.visuals().warn_fg_color, changes.join(" "));
}

pub(super) fn check_button(ui: &mut egui::Ui) -> bool {
    ui.button("Mark as checked")
        .on_hover_text("The view is right with the datasets as they are now")
        .clicked()
}

fn plots(history: &TableHistory) -> bool {
    !history.plot_settings().general.y.is_empty()
}

/// `visits, with households linked in`.
pub(super) fn described(view: &ProjectView) -> String {
    let linked: Vec<_> = view.linked().into_iter().collect();
    if linked.is_empty() {
        format!("Rows of {}", view.dataset)
    } else {
        format!(
            "Rows of {}, with {} linked in",
            view.dataset,
            linked.join(", ")
        )
    }
}

/// The choice of the dataset a new view starts from.
pub(super) fn new_view(ui: &mut egui::Ui, project: &Project) -> Option<ViewAct> {
    let mut chosen = None;
    ui.add_enabled_ui(!project.datasets().is_empty(), |ui| {
        egui::ComboBox::from_id_salt("new_project_view")
            .selected_text("New view of…")
            .show_ui(ui, |ui| {
                for dataset in project.datasets() {
                    if ui.selectable_label(false, &dataset.name).clicked() {
                        chosen = Some(ViewAct::New(dataset.name.clone()));
                    }
                }
            })
            .response
            .on_hover_text("The dataset whose rows the view starts from; link others in there");
    });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table_view::{Sort, TableEdit};

    fn wait(app: &mut Desktop) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.job.is_some() && std::time::Instant::now() < deadline {
            app.poll();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.job.is_none(), "{}", app.status);
    }

    /// A project of one dataset, `readings`, open in a window.
    fn project(temp: &Path) -> Desktop {
        let logs = temp.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(
            logs.join("p.csv"),
            "timestamp,pm25\n2026-01-05T07:00:00Z,1\n2026-01-05T08:00:00Z,2\n",
        )
        .unwrap();
        let cache = temp.join("cache");
        let config = Config::load(Path::new("demo/schemas.toml")).unwrap();
        let revision = ingest::scan(&logs, &cache, &config).unwrap();
        let document = Document::new(cache.canonicalize().unwrap(), revision.id.clone());
        let file = temp.join("readings.swb");
        project::save(&file, &document, &revision).unwrap();
        let mut project = Project::create(&temp.join("trial")).unwrap();
        let step = project.adding(&file).unwrap();
        project.push(step).unwrap();
        let mut app = Desktop::default();
        app.open_project(&egui::Context::default(), &temp.join("trial"));
        wait(&mut app);
        app
    }

    fn sort(app: &mut Desktop, id: u64, descending: bool) {
        let document = app.open.document.as_mut().unwrap();
        let history = document.table_history_mut(id).unwrap();
        history
            .push(TableEdit::Sort {
                by: Some(Sort {
                    field: "timestamp".into(),
                    descending,
                }),
            })
            .unwrap();
    }

    fn state(app: &Desktop, name: &str) -> Option<ViewState> {
        app.view_states().get(name).copied()
    }

    #[test]
    fn a_projects_view_opens_in_its_dataset_and_is_saved_in_the_project() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = project(temp.path());
        app.act_on_view(&ctx, ViewAct::New("readings".into()))?;
        let name = "View of readings";
        assert!(!app.project_shown() && app.open.tab == Tab::Table);
        assert_eq!(state(&app, name), Some(ViewState::Open));
        let id = app.open.document.as_ref().unwrap().active_view();
        sort(&mut app, id, true);
        assert_eq!(state(&app, name), Some(ViewState::Changed));
        // It is no change to the dataset.
        assert!(!app.has_unsaved_changes());
        app.act_on_view(&ctx, ViewAct::Save(name.into()))?;
        assert_eq!(state(&app, name), Some(ViewState::Open));

        // Renaming its tab renames it in the project.
        app.apply_tab_action(TabAction::Rename(id, "Latest first".into()));
        assert!(!app.error, "{}", app.status);
        assert_eq!(state(&app, "Latest first"), Some(ViewState::Open));

        // Its dataset opens for it, and it shows its steps.
        app.close_dataset();
        assert!(app.view_states().is_empty());
        app.act_on_view(&ctx, ViewAct::Open("Latest first".into()))?;
        wait(&mut app);
        app.open_waiting_view(&ctx);
        assert_eq!(state(&app, "Latest first"), Some(ViewState::Open));
        let document = app.open.document.as_ref().unwrap();
        let id = document.active_view();
        assert_eq!(document.table_history(id).unwrap().cursor(), 1);
        // Showing it again opens no second tab.
        let tabs = app.visible_views().len();
        app.act_on_view(&ctx, ViewAct::Open("Latest first".into()))?;
        assert_eq!(app.visible_views().len(), tabs);

        // Any other table view can be kept in the project too.
        let document = app.open.document.as_mut().unwrap();
        let other = document.add_table(TableLayout::Full)?;
        document.rename_view(other, "Latest first (2)")?;
        assert_eq!(app.save_in_project(other)?, "Latest first (2)");
        // Undone, its tab is an ordinary one.
        app.step_project(false);
        assert!(!app.open.project_views.contains_key(&other));
        Ok(())
    }

    /// Editing the dataset is a change to look at in the project's view,
    /// not an unsaved step of it.
    #[test]
    fn a_changed_dataset_is_told_of_until_checked() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = project(temp.path());
        app.act_on_view(&ctx, ViewAct::New("readings".into()))?;
        let name = "View of readings";
        app.look_for_changes();
        assert!(app.projects.changes.is_empty());

        let kept = app.open.revision.clone().unwrap();
        let mut edited = (*kept).clone();
        edited.id = "0".repeat(64);
        for source in &mut edited.sources {
            source.tags.insert("room".into(), "kitchen".into());
        }
        app.open.revision = Some(Arc::new(edited));
        app.look_for_changes();
        assert_eq!(
            app.projects.changes[name],
            ["readings has changed, with 2 rows as before."]
        );
        assert_eq!(state(&app, name), Some(ViewState::Open));
        // Steps saved since leave it to be looked at.
        let id = app.open.document.as_ref().unwrap().active_view();
        sort(&mut app, id, true);
        app.act_on_view(&ctx, ViewAct::Save(name.into()))?;
        app.look_for_changes();
        assert!(app.projects.changes.contains_key(name));

        app.act_on_view(&ctx, ViewAct::Check(name.into()))?;
        assert!(app.projects.changes.is_empty());
        app.open.revision = Some(kept);
        app.look_for_changes();
        assert!(app.projects.changes.contains_key(name));
        Ok(())
    }

    #[test]
    fn closing_asks_about_unsaved_steps() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = project(temp.path());
        app.act_on_view(&ctx, ViewAct::New("readings".into()))?;
        let id = app.open.document.as_ref().unwrap().active_view();
        sort(&mut app, id, true);

        app.apply_tab_action(TabAction::Close(id));
        assert!(app.open.project_views.contains_key(&id));
        app.projects.views_prompt = None;
        app.quit(&ctx);
        assert!(app.projects.views_prompt.take().is_some() && !app.quit_confirmed);
        app.close_dataset_at(&ctx, 0);
        assert!(app.projects.views_prompt.take().is_some());
        app.collect_project(&ctx);
        assert!(app.error && app.job.is_none());

        // Saved, the project closes.
        app.close_project(&ctx);
        let prompt = app.projects.views_prompt.take().unwrap();
        app.answer_about_views(&ctx, prompt, true);
        assert!(app.projects.project.is_none() && app.open.document.is_none());
        let kept = Project::open(&temp.path().join("trial"))?;
        assert_eq!(kept.views()[0].1.steps.len(), 1);

        // Not saved, the tab closes and the project keeps what it had.
        app.open_project(&ctx, &temp.path().join("trial"));
        wait(&mut app);
        app.act_on_view(&ctx, ViewAct::Open("View of readings".into()))?;
        let id = app.open.document.as_ref().unwrap().active_view();
        sort(&mut app, id, false);
        app.apply_tab_action(TabAction::Close(id));
        let prompt = app.projects.views_prompt.take().unwrap();
        app.answer_about_views(&ctx, prompt, false);
        let tabs = app.visible_views();
        assert!(tabs.iter().all(|(view, _, _)| *view != id));
        let kept = Project::open(&temp.path().join("trial"))?;
        assert_eq!(kept.views()[0].1.steps.len(), 1);
        Ok(())
    }
}
