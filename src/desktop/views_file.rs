//! Dataset → Export views… and Import views…: several table views as one
//! JSON file.
use super::*;
use crate::view_bundle::{self, View, Views};

/// What Dataset → Export views… / Import views… asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ViewsRequest {
    Export,
    Import,
}

/// A table view offered for export.
pub(super) struct ExportChoice {
    name: String,
    /// The open view, or None for a saved one that is not open.
    open: Option<u64>,
    ticked: bool,
}

/// One line of the import report: what became of a view.
pub(super) struct ImportedView {
    summary: String,
    complete: bool,
}

impl ImportedView {
    pub(super) fn new(summary: String, complete: bool) -> Self {
        Self { summary, complete }
    }

    pub(super) fn is_complete(&self) -> bool {
        self.complete
    }
}

impl Desktop {
    pub(super) fn run_views_request(&mut self, request: ViewsRequest, parent: &eframe::Frame) {
        match request {
            ViewsRequest::Export => self.views_export = Some(self.export_choices()),
            ViewsRequest::Import => {
                let Some(path) = choose_path(
                    parent,
                    &self.views_path,
                    "Import views",
                    PathDialog::Open(&["json"]),
                ) else {
                    return;
                };
                self.views_path = path.to_string_lossy().into_owned();
                if let Err(error) = self.import_views(&path) {
                    self.show_error(error);
                }
            }
        }
    }

    /// The dataset's table views: open ones, then saved ones not open under
    /// the same name.
    pub(super) fn export_choices(&self) -> Vec<ExportChoice> {
        let Some(doc) = &self.open.document else {
            return Vec::new();
        };
        let mut choices: Vec<ExportChoice> = doc
            .views()
            .into_iter()
            .filter(|(id, _, pane)| *pane == ViewPane::Table && doc.table_history(*id).is_some())
            .map(|(id, name, _)| ExportChoice {
                name,
                open: Some(id),
                ticked: true,
            })
            .collect();
        let saved: Vec<String> = doc
            .saved_table_names()
            .filter(|name| !choices.iter().any(|choice| choice.name == *name))
            .map(str::to_owned)
            .collect();
        choices.extend(saved.into_iter().map(|name| ExportChoice {
            name,
            open: None,
            ticked: true,
        }));
        choices
    }

    /// Write the ticked views, with their applied steps, to `path`.
    pub(super) fn export_views(&mut self, path: &Path, choices: &[ExportChoice]) -> Result<()> {
        let doc = self
            .open
            .document
            .as_ref()
            .context("Open a dataset first")?;
        let views = Views::new(
            choices
                .iter()
                .filter(|choice| choice.ticked)
                .filter_map(|choice| {
                    let history = match choice.open {
                        Some(id) => doc.table_history(id),
                        None => doc.saved_table(&choice.name),
                    }?;
                    Some(View::from_history(&choice.name, history))
                })
                .collect::<Vec<_>>(),
        );
        anyhow::ensure!(!views.views.is_empty(), "Tick at least one view to export");
        std::fs::write(path, views.to_json()?)
            .with_context(|| format!("Could not write {}", path.display()))?;
        self.error = false;
        self.status = format!(
            "Exported {} view{} to {}.",
            views.views.len(),
            if views.views.len() == 1 { "" } else { "s" },
            path.display()
        );
        Ok(())
    }

    /// Open each view of the views file at `path` as a new view, with the
    /// steps that apply to this dataset, and report on each.
    pub(super) fn import_views(&mut self, path: &Path) -> Result<()> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("Could not read {}", path.display()))?;
        let views = Views::from_json(&text)?;
        let file = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        self.open_views(&views, &file)?;
        Ok(())
    }

    /// Open each of `views` as a new view, with the steps that apply to this
    /// dataset, show the first, and report on each; `from` says where they
    /// came from. Returns each view's new ID, if it could be made.
    pub(super) fn open_views(&mut self, views: &Views, from: &str) -> Result<Vec<Option<u64>>> {
        let revision = self.open.revision.clone().context("Open a dataset first")?;
        let doc = self
            .open
            .document
            .as_mut()
            .context("Open a dataset first")?;
        let applied = view_bundle::apply(views, &revision, |name| doc.table_view_named(name));
        let mut ids = Vec::new();
        let mut report = Vec::new();
        for view in &applied {
            let mut summary = view.summary();
            let mut id = None;
            if let Some(history) = view.history() {
                let new = doc.add_named_table(&view.name, history.clone())?;
                id = Some(new);
                let name = doc
                    .views()
                    .into_iter()
                    .find(|(view, _, _)| *view == new)
                    .map(|(_, name, _)| name)
                    .unwrap_or_default();
                if name != view.name {
                    summary.push_str(&format!(" Opened as “{name}”."));
                }
            }
            ids.push(id);
            report.push(ImportedView {
                summary,
                complete: view.is_complete(),
            });
        }
        let made = ids.iter().flatten().count();
        if let Some(first) = ids.iter().flatten().next() {
            doc.select_view(*first);
            self.activate_view();
            self.table_session = self.table_session.wrapping_add(1);
        }
        let complete = applied.iter().all(|view| view.is_complete());
        self.error = !complete;
        self.status = format!(
            "Opened {made} of {} view{} from {from}.",
            applied.len(),
            if applied.len() == 1 { "" } else { "s" },
        );
        if !complete {
            self.status
                .push_str(" Some views could not be made in full.");
        }
        self.views_report = Some(report);
        Ok(ids)
    }

    /// The Export views and Opened views dialogs, while open.
    pub(super) fn views_dialogs(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        if let Some(mut choices) = self.views_export.take() {
            let mut export = false;
            let modal = egui::Modal::new(egui::Id::new("views_export")).show(ctx, |ui| {
                ui.heading("Export views");
                ui.label("Table views to write to a views file, each with its applied steps:");
                ui.horizontal(|ui| {
                    for (label, ticked) in [("All", true), ("None", false)] {
                        if ui.small_button(label).clicked() {
                            for choice in &mut choices {
                                choice.ticked = ticked;
                            }
                        }
                    }
                });
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for choice in &mut choices {
                            let label = if choice.open.is_some() {
                                choice.name.clone()
                            } else {
                                format!("{} (saved)", choice.name)
                            };
                            ui.checkbox(&mut choice.ticked, label);
                        }
                        if choices.is_empty() {
                            ui.weak("This dataset has no table views.");
                        }
                    });
                ui.separator();
                ui.horizontal(|ui| {
                    export = ui
                        .add_enabled(
                            choices.iter().any(|choice| choice.ticked),
                            egui::Button::new("Export…"),
                        )
                        .clicked();
                    ui.button("Cancel").clicked()
                })
                .inner
            });
            if export {
                if let Some(mut path) = choose_path(
                    parent,
                    &self.views_path,
                    "Export views",
                    PathDialog::Save("json"),
                ) {
                    if path.extension().is_none() {
                        path.set_extension("json");
                    }
                    self.views_path = path.to_string_lossy().into_owned();
                    match self.export_views(&path, &choices) {
                        Ok(()) => return,
                        Err(error) => self.show_error(error),
                    }
                }
            }
            if !(modal.inner || modal.should_close()) {
                self.views_export = Some(choices);
            }
        }
        if let Some(report) = &self.views_report {
            let modal = egui::Modal::new(egui::Id::new("views_report")).show(ctx, |ui| {
                ui.heading("Opened views");
                egui::ScrollArea::vertical()
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for view in report {
                            let text = egui::RichText::new(&view.summary);
                            ui.add(
                                egui::Label::new(if view.complete {
                                    text
                                } else {
                                    text.color(ui.visuals().warn_fg_color)
                                })
                                .wrap(),
                            );
                        }
                    });
                ui.button("Close").clicked()
            });
            if modal.inner || modal.should_close() {
                self.views_report = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo, table_view::TableEdit};

    fn demo_app() -> Desktop {
        let ctx = egui::Context::default();
        let mut app = Desktop::default();
        app.open_demo(&ctx, Some(demo::HOURLY_VIEW.into()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.job.is_some() && std::time::Instant::now() < deadline {
            app.poll();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.demo_is_open(), "{}", app.status);
        app
    }

    #[test]
    fn views_are_exported_and_imported_as_new_views_with_a_report() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let mut app = demo_app();
        let open = app.open.document.as_ref().unwrap().active_view();
        let mut choices = app.export_choices();
        // The open view comes first, and its saved copy is not offered again.
        assert_eq!(choices[0].name, demo::HOURLY_VIEW);
        assert_eq!(choices[0].open, Some(open));
        assert_eq!(
            choices
                .iter()
                .filter(|choice| choice.name == demo::HOURLY_VIEW)
                .count(),
            1
        );
        assert!(choices.iter().any(|choice| choice.name == demo::BAR_VIEW));
        for choice in &mut choices {
            choice.ticked = choice.name == demo::HOURLY_VIEW || choice.name == demo::BAR_VIEW;
        }
        let path = temp.path().join("views.json");
        app.export_views(&path, &choices)?;
        assert!(
            app.status.starts_with("Exported 2 views to"),
            "{}",
            app.status
        );
        let views = Views::from_json(&std::fs::read_to_string(&path)?)?;
        let names: Vec<_> = views.views.iter().map(|view| view.name.as_str()).collect();
        assert_eq!(names, [demo::HOURLY_VIEW, demo::BAR_VIEW]);
        for choice in &mut choices {
            choice.ticked = false;
        }
        let error = app.export_views(&path, &choices).unwrap_err();
        assert_eq!(error.to_string(), "Tick at least one view to export");

        // A file that also adds a view starting from a saved one, and one
        // starting from a view the dataset lacks.
        let mut views = views;
        views.views.push(View {
            name: "Bars with a note".into(),
            layout: None,
            start_from: Some(demo::BAR_VIEW.into()),
            steps: vec![TableEdit::Info {
                text: "Mean PM2.5 by site.".into(),
            }],
            contexts: Vec::new(),
        });
        views.views.push(View {
            name: "Lost".into(),
            layout: None,
            start_from: Some("No such view".into()),
            steps: Vec::new(),
            contexts: Vec::new(),
        });
        std::fs::write(&path, views.to_json()?)?;
        let before = app.open.document.as_ref().unwrap().views().len();
        // History → Import steps… takes a views file too.
        app.import_steps(&path)?;
        let doc = app.open.document.as_ref().unwrap();
        let opened: Vec<_> = doc.views()[before..]
            .iter()
            .map(|(_, name, _)| name.clone())
            .collect();
        assert_eq!(
            opened,
            [
                format!("{} (2)", demo::HOURLY_VIEW),
                demo::BAR_VIEW.to_owned(),
                "Bars with a note".to_owned()
            ]
        );
        // The first new view is shown.
        assert_eq!(app.open.view_name, format!("{} (2)", demo::HOURLY_VIEW));
        let noted = doc.views()[before + 2].0;
        let history = doc.table_history(noted).unwrap();
        assert_eq!(history.info(), "Mean PM2.5 by site.");
        assert_eq!(
            history.edits()[..history.cursor() - 1],
            doc.saved_table(demo::BAR_VIEW).unwrap().edits()[..]
        );
        assert!(app.error);
        assert!(
            app.status
                .starts_with("Opened 3 of 4 views from views.json."),
            "{}",
            app.status
        );
        let report = app.views_report.as_ref().unwrap();
        assert_eq!(report.len(), 4);
        assert!(report[0]
            .summary
            .ends_with(&format!("Opened as “{} (2)”.", demo::HOURLY_VIEW)));
        assert!(report[0].complete && report[2].complete && !report[3].complete);
        assert_eq!(report[2].summary, "Bars with a note: Applied the step.");
        assert!(report[3].summary.starts_with("Lost: not made."));
        Ok(())
    }
}
