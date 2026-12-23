//! Style presets: a plot's or figure's look saved under a name, to give
//! other plots and figures the same look. They are kept with the app, in
//! `style-presets.json` beside its settings, so every dataset can use them.
use super::app_settings::AppSettings;
use crate::{
    plot_style::PlotStyle,
    plot_view::{PlotCanvas, PlotVisual, StylePreset},
};
use anyhow::{Context, Result};
use eframe::egui;
use std::{collections::BTreeMap, path::PathBuf};

/// The saved presets, by name.
#[derive(Default)]
pub(super) struct StylePresets {
    presets: BTreeMap<String, StylePreset>,
    /// Where they are kept; none in tests, which keep them in memory.
    path: Option<PathBuf>,
}

impl StylePresets {
    /// The presets file beside the app's settings file.
    fn file() -> Option<PathBuf> {
        Some(AppSettings::path()?.with_file_name("style-presets.json"))
    }

    /// The saved presets; none if the file is missing or cannot be read.
    pub fn load() -> Self {
        let path = Self::file();
        let presets = path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self { presets, path }
    }

    fn save(&self) -> Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .with_context(|| format!("Could not create {}", folder.display()))?;
        }
        std::fs::write(path, serde_json::to_string_pretty(&self.presets)?)
            .with_context(|| format!("Could not save style presets to {}", path.display()))
    }

    pub fn get(&self, name: &str) -> Option<&StylePreset> {
        self.presets.get(name)
    }

    /// Keep `preset` as `name`, replacing one of that name, and save.
    pub fn insert(&mut self, name: &str, preset: StylePreset) -> Result<()> {
        self.presets.insert(name.to_owned(), preset);
        self.save()
    }

    /// Forget the preset `name`, and save.
    pub fn remove(&mut self, name: &str) -> Result<()> {
        self.presets.remove(name);
        self.save()
    }
}

/// What the presets controls of one sidebar hold between frames.
pub(super) struct PresetForm {
    selected: Option<String>,
    /// The name to save the shown look as.
    name: String,
    /// Applying sets the canvas size and DPI too.
    size: bool,
}

impl Default for PresetForm {
    fn default() -> Self {
        Self {
            selected: None,
            name: String::new(),
            size: true,
        }
    }
}

/// What the presets controls asked for.
pub(super) enum PresetOutcome {
    /// Apply this look; with the size and DPI when set.
    Apply(Box<StylePreset>, bool),
    /// Tell the user, as a status or an error.
    Status(String),
    Error(anyhow::Error),
}

impl super::Desktop {
    /// Report what saving or deleting a preset did.
    pub(super) fn preset_message(&mut self, outcome: PresetOutcome) {
        match outcome {
            PresetOutcome::Status(message) => {
                self.status = message;
                self.error = false;
            }
            PresetOutcome::Error(error) => self.show_error(error),
            PresetOutcome::Apply(..) => {}
        }
    }
}

/// The shown plot's or figure's look, to save as a preset.
pub(super) struct Look<'a> {
    pub style: &'a PlotStyle,
    pub visual: &'a PlotVisual,
    pub canvas: &'a PlotCanvas,
}

/// Choose a preset and apply it, or save the shown look as one. `what` names
/// what the look is applied to: "plot" or "figure".
pub(super) fn preset_controls(
    ui: &mut egui::Ui,
    form: &mut PresetForm,
    presets: &mut StylePresets,
    look: Look<'_>,
    what: &str,
    idle: bool,
) -> Option<PresetOutcome> {
    let mut outcome = None;
    if form
        .selected
        .as_ref()
        .is_some_and(|name| presets.get(name).is_none())
    {
        form.selected = None;
    }
    egui::CollapsingHeader::new("Style presets")
        .id_salt(("style_presets", what))
        .show(ui, |ui| {
            if presets.presets.is_empty() {
                ui.weak(format!(
                    "None yet. Save this {what}'s look below to give other plots and figures \
                     the same look."
                ));
            } else {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt(("style_preset", what))
                        .selected_text(form.selected.as_deref().unwrap_or("Choose a preset"))
                        .show_ui(ui, |ui| {
                            for name in presets.presets.keys() {
                                if ui
                                    .selectable_label(form.selected.as_ref() == Some(name), name)
                                    .clicked()
                                {
                                    form.selected = Some(name.clone());
                                    form.name.clone_from(name);
                                }
                            }
                        });
                    let chosen = form.selected.as_deref().and_then(|name| presets.get(name));
                    if ui
                        .add_enabled(idle && chosen.is_some(), egui::Button::new("Apply"))
                        .on_hover_text(format!("Give this {what} the preset's look, as one step"))
                        .clicked()
                    {
                        if let Some(preset) = chosen {
                            outcome =
                                Some(PresetOutcome::Apply(Box::new(preset.clone()), form.size));
                        }
                    }
                });
                ui.checkbox(&mut form.size, "Canvas size and DPI too");
            }
            ui.separator();
            ui.label(format!("Save this {what}'s look as"));
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut form.name)
                        .hint_text("Journal, 300 DPI")
                        .desired_width(150.0),
                );
                let name = form.name.trim();
                let exists = presets.get(name).is_some();
                if ui
                    .add_enabled(
                        !name.is_empty(),
                        egui::Button::new(if exists { "Replace" } else { "Save" }),
                    )
                    .clicked()
                {
                    let name = name.to_owned();
                    let preset = StylePreset::new(look.style, look.visual, look.canvas);
                    outcome = Some(match presets.insert(&name, preset) {
                        Ok(()) => {
                            form.selected = Some(name.clone());
                            PresetOutcome::Status(format!("Saved the style preset “{name}”."))
                        }
                        Err(error) => PresetOutcome::Error(error),
                    });
                }
            });
            if let Some(name) = form.selected.clone() {
                if ui
                    .button(format!("Delete “{name}”"))
                    .on_hover_text("Forget this preset; plots it was applied to keep their look")
                    .clicked()
                {
                    outcome = Some(match presets.remove(&name) {
                        Ok(()) => {
                            form.selected = None;
                            PresetOutcome::Status(format!("Deleted the style preset “{name}”."))
                        }
                        Err(error) => PresetOutcome::Error(error),
                    });
                }
            }
            ui.weak(
                "A preset keeps the fonts, text sizes, colours, lines, gridlines, number and \
                 date formats, canvas size and DPI. A plot keeps its own titles, tick label \
                 wording and each series' own settings. Presets are kept with the app, for \
                 every dataset.",
            );
        });
    outcome
}

#[cfg(test)]
impl StylePresets {
    /// Presets kept in `path`, for tests.
    pub fn at(path: PathBuf) -> Self {
        let mut presets = Self::load_from(&path);
        presets.path = Some(path);
        presets
    }

    fn load_from(path: &std::path::Path) -> Self {
        let presets = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            presets,
            path: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{combined_view::FigureAction, table_controls::Action, Desktop};
    use super::*;
    use crate::desktop::DatasetState;
    use crate::{combined::FigureEdit, plot_view::PlotEdit, table_view::TableEdit};

    /// Presets are kept in their file, and applying one is one step that
    /// undo takes back, for plots and figures.
    #[test]
    fn presets_are_kept_and_applied_as_one_step() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("style-presets.json");
        let (mut document, revision) = crate::demo::open(temp.path())?;
        let plot = document.load_view("Help: PM2.5 by site")?;
        let source = document.table_history(plot).unwrap().plot_settings();
        let mut look = source.style.clone();
        look.series.palette = crate::plot_style::Palette::Greyscale;
        let visual = PlotVisual {
            dpi: 300,
            width: 672,
            ..source.visual.clone()
        };
        let mut presets = StylePresets::at(file.clone());
        presets.insert("Journal", StylePreset::new(&look, &visual, &source.canvas))?;
        presets.insert("Old", StylePreset::new(&look, &visual, &source.canvas))?;
        presets.remove("Old")?;
        // Read back from the file, as when the app starts again.
        let reloaded = StylePresets::at(file);
        assert!(reloaded.get("Old").is_none());
        let preset = reloaded.get("Journal").unwrap().clone();
        assert_eq!(preset.visual.dpi, 300);

        let figure = document.load_view("Help: Figure grid")?;
        let mut app = Desktop {
            open: DatasetState {
                document: Some(document),
                revision: Some(std::sync::Arc::new(revision)),
                ..Default::default()
            },
            ..Desktop::default()
        };
        let steps = |app: &Desktop| {
            app.open
                .document
                .as_ref()
                .unwrap()
                .table_history(plot)
                .unwrap()
                .cursor()
        };
        let before = steps(&app);
        app.apply_table_action(
            plot,
            Action::Edit(TableEdit::Plot {
                edit: PlotEdit::Look {
                    preset: Box::new(preset.clone()),
                    size: true,
                },
            }),
        )?;
        let settings = |app: &Desktop| {
            app.open
                .document
                .as_ref()
                .unwrap()
                .table_history(plot)
                .unwrap()
                .plot_settings()
        };
        assert_eq!(steps(&app), before + 1);
        assert_eq!(settings(&app).visual.dpi, 300);
        assert_eq!(
            settings(&app).style.series.palette,
            crate::plot_style::Palette::Greyscale
        );
        app.apply_table_action(plot, Action::Undo)?;
        assert_eq!(settings(&app).visual.dpi, source.visual.dpi);

        // A figure takes the look too, keeping its size when asked to.
        let figure_settings = |app: &Desktop| {
            app.open
                .document
                .as_ref()
                .unwrap()
                .figure_history(figure)
                .unwrap()
                .settings()
        };
        let size = figure_settings(&app).visual;
        app.apply_figure_action(
            figure,
            FigureAction::Apply(FigureEdit::Look {
                preset: Box::new(preset),
                size: false,
            }),
        )?;
        let after = figure_settings(&app);
        assert_eq!(
            after.style.series.palette,
            crate::plot_style::Palette::Greyscale
        );
        assert_eq!(
            (after.visual.width, after.visual.dpi),
            (size.width, size.dpi)
        );
        Ok(())
    }
}
