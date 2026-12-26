//! The datasets open in the window: the one shown, `Desktop::open`, and the
//! others, put aside as they were left. A row above the view tabs lists them
//! once there are several, to switch between and close.
//!
//! Work in progress finishes in the dataset shown, so another can be shown
//! only while none runs.
use super::*;

/// What a click in the row of datasets asked for.
enum RowAction {
    Show(usize),
    Close(usize),
}

impl DatasetState {
    /// Whether it has changes a save would keep: it was never opened or
    /// saved, or differs from that.
    pub(super) fn has_unsaved_changes(&self) -> bool {
        let (Some(doc), Some(revision)) = (&self.document, &self.revision) else {
            return false;
        };
        match (&self.saved_form, project::saved_form(doc, revision)) {
            (Some(saved), Ok(current)) => *saved != current,
            _ => true,
        }
    }

    /// The dataset file it was opened from or last saved to.
    pub(super) fn file(&self) -> Option<PathBuf> {
        self.saved_form.as_ref()?;
        let path = Path::new(self.project_path.trim());
        path.canonicalize().ok().filter(|path| path.is_file())
    }

    /// Whether it is the dataset of the file `path`, as saved, or as read
    /// from it.
    fn is_of(&self, path: &Path) -> bool {
        self.document.is_some()
            && (self.file().as_deref() == Some(path)
                || project::dataset_file(&self.revision_cache).as_deref() == Some(path))
    }

    /// What it is called: its file's name, or what a new one was made from.
    pub(super) fn title(&self) -> String {
        if self.saved_form.is_none() && !self.made_from.is_empty() {
            return format!("{} (not saved)", self.made_from);
        }
        if self.saved_form.is_none() {
            return "New dataset".into();
        }
        Path::new(self.project_path.trim())
            .file_stem()
            .map_or_else(|| "Dataset".into(), |name| name.to_string_lossy().into())
    }
}

impl Desktop {
    pub(super) fn dataset_count(&self) -> usize {
        self.others.len() + 1
    }

    /// The datasets open, in the row's order; the one shown is at `place`.
    pub(super) fn datasets(&self) -> impl Iterator<Item = &DatasetState> {
        let (before, after) = self.others.split_at(self.place);
        before
            .iter()
            .chain(std::iter::once(&self.open))
            .chain(after)
    }

    pub(super) fn dataset_of(&self, path: &Path) -> Option<usize> {
        let path = path.canonicalize().ok()?;
        // The one shown first, if a copy was opened too.
        if self.open.is_of(&path) {
            return Some(self.place);
        }
        self.datasets().position(|dataset| dataset.is_of(&path))
    }

    /// Whether another dataset can be shown now. Preparing a table does not
    /// prevent it: that starts again when the dataset is back.
    pub(super) fn can_switch(&self) -> bool {
        self.job.is_none() || self.preparing_table
    }

    /// Show dataset `to` of the row, putting this one aside.
    pub(super) fn show_dataset(&mut self, to: usize) {
        if to == self.place || to >= self.dataset_count() || !self.can_switch() {
            return;
        }
        self.put_aside();
        let shown = std::mem::take(&mut self.open);
        self.others.insert(self.place, shown);
        self.open = self.others.remove(to);
        self.place = to;
        self.returned();
    }

    /// Make room to open a dataset beside those open: put the one shown
    /// aside, if there is one.
    pub(super) fn add_dataset(&mut self) {
        if self.open.document.is_none() {
            return;
        }
        self.put_aside();
        let shown = std::mem::take(&mut self.open);
        self.others.insert(self.place, shown);
        self.place = self.others.len();
    }

    /// Release what the dataset shown has on screen, before another is. Its
    /// table and plot are kept with those of other views, so they show at
    /// once when it is back.
    fn put_aside(&mut self) {
        self.hide_table_display();
        self.keep_table_in_background();
        self.keep_plot_in_background();
        self.forget_shown();
    }

    /// Forget what the window noted of the dataset shown.
    fn forget_shown(&mut self) {
        // Links are found from a dataset's folder, so the same steps can
        // read other data in another.
        self.shared_plots.lock().clear();
        self.shown_table = None;
        self.cell_links.clear();
        self.chosen_actions.clear();
        self.redo_check.take();
        self.placed = None;
        self.export_table_requested = false;
    }

    /// A dataset put aside is shown again.
    fn returned(&mut self) {
        if self.open.tab == Tab::Help && !self.help_open {
            self.activate_view();
        }
        self.status = self.open.revision.as_ref().map_or_else(String::new, |of| {
            format!(
                "{} · {} imported records",
                self.open.title(),
                imported_row_count(of)
            )
        });
        self.error = false;
    }

    pub(super) fn close_dataset(&mut self) {
        crate::query::forget_cached_aggregations();
        crate::linked::forget_cached();
        // What is kept or being prepared was made from the closed data.
        self.discard_table_display();
        self.forget_shown();
        self.open = DatasetState::default();
        if self.others.is_empty() {
            self.scan_log = None;
            self.operation_log.clear();
        } else {
            self.place = self.place.min(self.others.len() - 1);
            self.open = self.others.remove(self.place);
            self.returned();
        }
        self.status = "Dataset closed.".into();
        self.error = false;
    }

    /// Close dataset `at` of the row, asking first if it has unsaved
    /// changes.
    pub(super) fn close_dataset_at(&mut self, ctx: &egui::Context, at: usize) {
        if at == self.place {
            self.unless_unsaved(ctx, Unsaved::Close);
            return;
        }
        let index = if at < self.place { at } else { at - 1 };
        let Some(dataset) = self.others.get(index) else {
            return;
        };
        let id = dataset.id;
        if dataset.has_unsaved_changes()
            || !self.changed_views(|dataset| dataset.id == id).is_empty()
        {
            // Shown, to see what the question is about.
            self.show_dataset(at);
            if self.place == at {
                self.unless_unsaved(ctx, Unsaved::Close);
            }
            return;
        }
        self.drop_dataset(at);
        self.status = "Dataset closed.".into();
        self.error = false;
    }

    /// Close dataset `at` of the row, whatever its changes.
    pub(super) fn drop_dataset(&mut self, at: usize) {
        if at == self.place {
            self.close_dataset();
            return;
        }
        let dataset = self
            .others
            .remove(if at < self.place { at } else { at - 1 });
        self.background.forget_dataset(dataset.id);
        if at < self.place {
            self.place -= 1;
        }
    }

    /// Quit, asking about each dataset with unsaved changes in turn.
    pub(super) fn quit(&mut self, ctx: &egui::Context) {
        if self.ask_about_views_before(Unsaved::Quit) {
            return;
        }
        let asks = |dataset: &DatasetState| !dataset.left_unsaved && dataset.has_unsaved_changes();
        let at = if asks(&self.open) {
            Some(self.place)
        } else {
            self.datasets().position(asks)
        };
        let Some(at) = at else {
            self.quit_confirmed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        self.show_dataset(at);
        if self.place == at {
            self.unsaved_prompt = Some(Unsaved::Quit);
        } else {
            self.show_error(anyhow::anyhow!(
                "Another open dataset has unsaved changes. Quit once the work in progress has \
                 finished or is cancelled"
            ));
        }
    }

    /// Whether any open dataset has unsaved changes.
    pub(super) fn any_unsaved(&self) -> bool {
        self.datasets().any(DatasetState::has_unsaved_changes)
    }

    /// Forget which datasets quitting or closing was to leave unsaved.
    pub(super) fn stay(&mut self) {
        self.cancel_project_change();
        self.open.left_unsaved = false;
        for dataset in &mut self.others {
            dataset.left_unsaved = false;
        }
    }

    /// Open the dataset file at `path` beside those open. If it is open,
    /// show it; with `reload`, read it again in its place too, as when its
    /// file was rebuilt.
    pub(super) fn open_dataset_file(&mut self, ctx: &egui::Context, path: &Path, reload: bool) {
        self.open_path = path.display().to_string();
        let Some(at) = self.dataset_of(path) else {
            self.start_opening(ctx, false);
            return;
        };
        self.show_dataset(at);
        if reload && self.place == at {
            self.unless_unsaved(ctx, Unsaved::Reload);
        } else {
            self.status = format!("{} is open already.", self.open.title());
            self.error = false;
        }
    }

    /// Read the file at `open_path`, to open in place of the dataset shown
    /// if `replaces`.
    pub(super) fn start_opening(&mut self, ctx: &egui::Context, replaces: bool) {
        let path = PathBuf::from(self.open_path.trim());
        self.opening_replaces = replaces;
        self.run(ctx, "Opening dataset…", move || {
            let (doc, revision, workspace) = project::open(&path)?;
            Ok(Finished::Opened(doc, Box::new(revision), Some(workspace)))
        });
    }

    /// Another open dataset that is of the file `path`: saving over it would
    /// change the data under that one.
    pub(super) fn other_dataset_of(&self, path: &Path) -> Option<&DatasetState> {
        let path = path.canonicalize().ok()?;
        self.others.iter().find(|dataset| dataset.is_of(&path))
    }

    /// Whether a scan or import adds to the dataset shown, rather than
    /// making a new one.
    pub(super) fn adds_to_open(&self) -> bool {
        self.open.document.is_some() && self.add_to_open
    }

    /// The choice between the two, while a dataset is open.
    pub(super) fn choose_destination(&mut self, ui: &mut egui::Ui) {
        if self.open.document.is_none() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Sources go into");
            ui.radio_value(&mut self.add_to_open, false, "a new dataset");
            let open = format!("the open one, {}", self.open.title());
            ui.radio_value(&mut self.add_to_open, true, open);
        });
    }

    /// The row of open datasets, while there are several.
    pub(super) fn dataset_row(&mut self, ctx: &egui::Context, modal_open: bool) {
        if self.others.is_empty() && self.projects.project.is_none() {
            return;
        }
        let project_shown = self.project_shown();
        let mut show_project = false;
        let mut links = None;
        let mut action = None;
        egui::TopBottomPanel::top("dataset_row").show(ctx, |ui| {
            ui.add_enabled_ui(self.can_switch() && !modal_open, |ui| {
                egui::ScrollArea::horizontal()
                    .id_salt("dataset_row")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(project) = &self.projects.project {
                                show_project = ui
                                    .selectable_label(
                                        project_shown,
                                        format!("Project: {}", project.name()),
                                    )
                                    .on_hover_text(project.folder().display().to_string())
                                    .clicked();
                                links = self.links_switch(ui);
                                ui.separator();
                            } else {
                                ui.weak("Datasets");
                            }
                            for (index, dataset) in self.datasets().enumerate() {
                                // None is open.
                                if dataset.document.is_none() {
                                    continue;
                                }
                                ui.push_id(dataset.id, |ui| {
                                    let title = self.dataset_title(dataset);
                                    let tab = ui.selectable_label(
                                        index == self.place && !project_shown,
                                        title.as_str(),
                                    );
                                    let tab = match dataset.file() {
                                        _ if !tab.hovered() => tab,
                                        Some(path) => tab.on_hover_text(path.display().to_string()),
                                        None => tab.on_hover_text("Not saved to a file yet"),
                                    };
                                    if tab.clicked() {
                                        action = Some(RowAction::Show(index));
                                    }
                                    if ui
                                        .small_button("×")
                                        .on_hover_text(format!("Close {title}"))
                                        .clicked()
                                    {
                                        action = Some(RowAction::Close(index));
                                    }
                                });
                            }
                        });
                    });
            });
        });
        if show_project {
            self.projects.shown = true;
        }
        if let Some(step) = links {
            self.make_project_step(step);
        }
        match action {
            Some(RowAction::Show(at)) => {
                self.projects.shown = false;
                self.show_dataset(at);
            }
            // Closing asks for a save, so nothing else may run.
            Some(RowAction::Close(at)) => {
                if self.preparing_table {
                    self.hide_table_display();
                }
                self.close_dataset_at(ctx, at);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table_view::{TableEdit, TableLayout};

    fn wait(app: &mut Desktop) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.job.is_some() && std::time::Instant::now() < deadline {
            app.poll();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.job.is_none(), "{}", app.status);
        assert!(!app.error, "{}", app.status);
    }

    /// Scan a folder of one file with `rows` readings.
    fn scan(app: &mut Desktop, folder: &Path, rows: usize) {
        std::fs::create_dir_all(folder).unwrap();
        let mut body = String::from("timestamp,pm25\n");
        for minute in 0..rows {
            body += &format!("2026-01-05T07:{minute:02}:00Z,{minute}\n");
        }
        std::fs::write(folder.join("p.csv"), body).unwrap();
        app.root = folder.display().to_string();
        app.start_scan(&egui::Context::default());
        wait(app);
    }

    fn app(temp: &Path) -> Desktop {
        Desktop {
            cache: temp.join("cache").display().to_string(),
            schemas: "demo/schemas.toml".into(),
            ..Desktop::default()
        }
    }

    /// Save the dataset shown, as the Save dialog does once it has a path.
    fn save(app: &mut Desktop, path: &Path) {
        let doc = app.open.document.clone().unwrap();
        let revision = app.open.revision.clone().unwrap();
        project::save(path, &doc, &revision).unwrap();
        app.open.saved_form = project::saved_form(&doc, &revision).ok();
        app.open.project_path = path.display().to_string();
    }

    fn titles(app: &Desktop) -> Vec<String> {
        app.datasets().map(DatasetState::title).collect()
    }

    fn rows(app: &Desktop) -> usize {
        imported_row_count(app.open.revision.as_ref().unwrap())
    }

    #[test]
    fn datasets_open_beside_each_other_and_keep_their_own_state() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = app(temp.path());
        scan(&mut app, &temp.path().join("kitchen"), 3);
        assert_eq!(titles(&app), ["kitchen (not saved)"]);
        let view = app
            .open
            .document
            .as_mut()
            .unwrap()
            .add_table(TableLayout::Full)?;
        app.activate_view();
        app.start_table_edit(&ctx, "Sorting…", |_, _| {
            Ok(TableEdit::Sort {
                by: Some(crate::table_view::Sort {
                    field: "timestamp".into(),
                    descending: true,
                }),
            })
        });
        wait(&mut app);
        assert!(app.prepared_for_current_view().is_some());

        scan(&mut app, &temp.path().join("hall"), 5);
        assert_eq!(titles(&app), ["kitchen (not saved)", "hall (not saved)"]);
        assert_eq!((app.place, rows(&app)), (1, 5));
        assert!(app.open.tab == Tab::Sources);
        assert!(app.visible_views().iter().all(|(id, _, _)| *id != view));
        // The kitchen's table waits with other views' in the background.
        assert_eq!(app.background.len(), 1);

        app.show_dataset(0);
        assert_eq!((app.place, rows(&app)), (0, 3));
        assert!(app.open.tab == Tab::Table);
        let doc = app.open.document.as_ref().unwrap();
        assert_eq!(doc.active_view(), view);
        assert_eq!(doc.table_history(view).unwrap().cursor(), 1);
        assert!(app.restore_table_from_background());
        assert!(app.prepared_for_current_view().is_some());

        // Not while work runs, which finishes in the dataset shown.
        let (_send, job) = mpsc::channel();
        app.job = Some(job);
        app.show_dataset(1);
        assert_eq!(app.place, 0);
        app.job = None;

        // Adding to the one shown makes no other.
        app.add_to_open = true;
        scan(&mut app, &temp.path().join("landing"), 7);
        assert_eq!((app.dataset_count(), rows(&app)), (2, 10));

        app.close_dataset();
        assert_eq!(titles(&app), ["hall (not saved)"]);
        assert_eq!((app.place, rows(&app)), (0, 5));
        app.close_dataset();
        assert!(app.open.document.is_none() && app.dataset_count() == 1);
        Ok(())
    }

    #[test]
    fn a_file_opens_once_and_reloads_in_its_place() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = app(temp.path());
        let (kitchen, hall) = (temp.path().join("k.swb"), temp.path().join("h.swb"));
        scan(&mut app, &temp.path().join("kitchen"), 3);
        save(&mut app, &kitchen);
        scan(&mut app, &temp.path().join("hall"), 5);
        save(&mut app, &hall);
        assert_eq!(titles(&app), ["k", "h"]);

        // The dataset saved there is shown, rather than opened twice.
        app.open_dataset_file(&ctx, &kitchen, false);
        assert!(app.job.is_none() && app.place == 0);
        assert_eq!(app.status, "k is open already.");
        // Saving the hall over it would change its data.
        app.show_dataset(1);
        assert_eq!(app.other_dataset_of(&kitchen).unwrap().title(), "k");
        assert!(app.other_dataset_of(&hall).is_none());

        // A rebuilt file is read again, in its place.
        std::fs::copy(&hall, &kitchen)?;
        app.open_dataset_file(&ctx, &kitchen, true);
        wait(&mut app);
        assert_eq!((app.place, rows(&app)), (0, 5));
        assert_eq!(titles(&app), ["k", "h"]);

        // Closing one not shown leaves the one shown.
        let shown = app.open.id;
        app.close_dataset_at(&ctx, 1);
        assert_eq!((app.open.id, app.dataset_count()), (shown, 1));
        // One closed opens again, beside.
        app.open_dataset_file(&ctx, &hall, false);
        wait(&mut app);
        assert_eq!(titles(&app), ["k", "h"]);
        assert!(!app.any_unsaved());
        app.close_dataset_at(&ctx, 0);
        assert_eq!((titles(&app), app.place), (vec!["h".to_owned()], 0));
        Ok(())
    }

    #[test]
    fn quitting_asks_about_each_dataset_with_unsaved_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let ctx = egui::Context::default();
        let mut app = app(temp.path());
        for (name, rows) in [("one", 1), ("two", 2), ("three", 3)] {
            scan(&mut app, &temp.path().join(name), rows);
        }
        app.show_dataset(1);
        save(&mut app, &temp.path().join("two.swb"));
        // Closing one with changes shows it, and asks.
        app.close_dataset_at(&ctx, 2);
        assert!(matches!(app.unsaved_prompt.take(), Some(Unsaved::Close)));
        assert_eq!((app.place, app.dataset_count()), (2, 3));

        app.show_dataset(1);
        app.quit(&ctx);
        assert!(matches!(app.unsaved_prompt.take(), Some(Unsaved::Quit)));
        assert_eq!(app.place, 0);
        // Don't save: on to the next. Cancelling starts over next time.
        app.open.left_unsaved = true;
        app.quit(&ctx);
        assert_eq!(app.place, 2);
        app.stay();
        app.quit(&ctx);
        assert_eq!(app.place, 2);
        save(&mut app, &temp.path().join("three.swb"));
        app.quit(&ctx);
        assert_eq!(app.place, 0);
        assert!(!app.quit_confirmed);
        app.open.left_unsaved = true;
        app.unsaved_prompt = None;
        app.quit(&ctx);
        assert!(app.quit_confirmed && app.unsaved_prompt.is_none());
        Ok(())
    }
}
