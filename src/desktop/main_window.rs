//! The app's window, drawn each frame: the menu bar, the status bar and
//! activity panel, the sidebars, the central view, and the window-wide
//! dialogs. `update` puts them together.
use super::*;

/// The workbench's own ways to make a dataset.
const NEW_DATASETS: [(DatasetDialog, &str); 2] = [
    (
        DatasetDialog::Scan,
        "From a folder of sensor logfiles: CSV, Excel, or SUMs export zips.",
    ),
    (
        DatasetDialog::Import,
        "From one CSV or Excel file of any kind.",
    ),
];

impl Desktop {
    /// Every way to make a dataset: the workbench's, then the app's.
    fn new_datasets(&self) -> Vec<extension::NewDataset> {
        NEW_DATASETS
            .iter()
            .map(|(dialog, about)| extension::NewDataset {
                title: dialog.label(),
                about,
            })
            .chain(self.extension.iter().flat_map(|app| app.new_datasets()))
            .collect()
    }

    /// Start making a dataset in way `index` of [`Self::new_datasets`].
    fn new_dataset(&mut self, ctx: &egui::Context, index: usize) {
        match NEW_DATASETS.get(index) {
            Some((dialog, _)) => self.dataset_dialog = Some(*dialog),
            None => self.with_extension(ctx, |extension, workbench| {
                extension.new_dataset(index - NEW_DATASETS.len(), workbench)
            }),
        }
    }

    /// What to start with, when no dataset is open: each way to make one,
    /// or open one.
    fn welcome(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.add_space(18.0);
        let mut chosen = None;
        let width = ui.available_width().min(620.0);
        let button = |ui: &mut egui::Ui, title: &str, about: &str| {
            let mut clicked = false;
            ui.allocate_ui_with_layout(
                egui::vec2(width, 30.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(width);
                    clicked = ui
                        .add_sized([190.0, 28.0], egui::Button::new(title))
                        .clicked();
                    ui.add(egui::Label::new(egui::RichText::new(about).weak()).wrap());
                },
            );
            clicked
        };
        ui.strong("New dataset");
        for (index, way) in self.new_datasets().into_iter().enumerate() {
            if button(ui, way.title, way.about) {
                chosen = Some(index);
            }
        }
        ui.add_space(12.0);
        ui.strong("Or open one");
        if button(
            ui,
            "Open dataset",
            "A dataset saved before, as a .swb file.",
        ) {
            self.dataset_dialog = Some(DatasetDialog::OpenDataset);
        }
        if button(
            ui,
            "Open project…",
            "Datasets kept and opened together, from a project's folder.",
        ) {
            self.show_project_dialog(false);
        }
        if button(
            ui,
            "Open demo dataset",
            "A small built-in dataset of sensor readings, to look around with.",
        ) {
            self.open_demo(ctx, None);
        }
        if let Some(index) = chosen {
            self.new_dataset(ctx, index);
        }
    }

    /// The menu bar: Dataset, Tools, Settings and Help, and the Activity
    /// toggle. Menus are disabled while a dialog is open.
    pub(super) fn menu_bar(&mut self, ctx: &egui::Context, modal_open: bool) {
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    self.project_menu(ui, ctx);
                    ui.menu_button("Dataset", |ui| {
                        ui.add_enabled_ui(self.job.is_none(), |ui| {
                            ui.menu_button("New dataset", |ui| {
                                for (index, way) in self.new_datasets().into_iter().enumerate() {
                                    let adds = if index < NEW_DATASETS.len() {
                                        " Can also add to the open dataset."
                                    } else {
                                        ""
                                    };
                                    let about = format!("{}{adds}", way.about);
                                    if ui.button(way.title).on_hover_text(about).clicked() {
                                        self.new_dataset(ctx, index);
                                        ui.close_menu();
                                    }
                                }
                            });
                        });
                        for dialog in [
                            DatasetDialog::OpenDataset,
                            DatasetDialog::SaveDataset,
                            DatasetDialog::Merge,
                            DatasetDialog::Open,
                            DatasetDialog::Save,
                        ] {
                            let enabled = self.job.is_none()
                                && match dialog {
                                    DatasetDialog::Save => {
                                        self.open.document.is_some()
                                            && self.open.project_workspace.is_none()
                                    }
                                    DatasetDialog::SaveDataset => self.open.document.is_some(),
                                    _ => true,
                                };
                            let shortcut = match dialog {
                                DatasetDialog::OpenDataset => Some(&shortcuts::OPEN_DATASET),
                                DatasetDialog::SaveDataset => Some(&shortcuts::SAVE_DATASET),
                                _ => None,
                            };
                            let button = egui::Button::new(dialog.label()).shortcut_text(
                                shortcut.map_or_else(String::new, |shortcut| {
                                    ctx.format_shortcut(shortcut)
                                }),
                            );
                            if ui.add_enabled(enabled, button).clicked() {
                                self.dataset_dialog = Some(dialog);
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        let metadata_enabled = self.job.is_none()
                            && self.open.document.is_some()
                            && self.open.revision.is_some();
                        for (label, request) in [
                            ("Export metadata columns…", MetadataRequest::Export),
                            ("Import metadata columns…", MetadataRequest::Import),
                            ("Evaluate columns", MetadataRequest::Evaluate),
                        ] {
                            if ui
                                .add_enabled(metadata_enabled, egui::Button::new(label))
                                .clicked()
                            {
                                self.metadata_request = Some(request);
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        for (label, request, hover) in [
                            (
                                "Export views…",
                                views_file::ViewsRequest::Export,
                                "Write table views, with their steps, to a JSON file",
                            ),
                            (
                                "Import views…",
                                views_file::ViewsRequest::Import,
                                "Open the views of a JSON views file as new views",
                            ),
                        ] {
                            if ui
                                .add_enabled(metadata_enabled, egui::Button::new(label))
                                .on_hover_text(hover)
                                .clicked()
                            {
                                self.views_request = Some(request);
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                self.job.is_none() && self.open.revision.is_some(),
                                egui::Button::new("Close dataset"),
                            )
                            .clicked()
                        {
                            self.unless_unsaved(ctx, Unsaved::Close);
                            ui.close_menu();
                        }
                    });
                    ui.add_enabled_ui(self.job.is_none(), |ui| {
                        ui.menu_button("Tools", |ui| {
                            if ui.button("Dataset tools…").clicked() {
                                self.show_dataset_tools = true;
                                ui.close_menu();
                            }
                            if ui
                                .add_enabled(
                                    self.open.document.is_some(),
                                    egui::Button::new("Analysis assistant…"),
                                )
                                .on_hover_text(
                                    "Ask which views would answer a question about the \
                                     whole dataset",
                                )
                                .clicked()
                            {
                                self.open.analysis.open = true;
                                ui.close_menu();
                            }
                            if ui
                                .add_enabled(
                                    self.open.tab == Tab::Table,
                                    egui::Button::new("Export table…"),
                                )
                                .clicked()
                            {
                                self.show_table_export = true;
                                ui.close_menu();
                            }
                        });
                    });
                    ui.menu_button("Settings", |ui| {
                        if ui
                            .checkbox(&mut self.localize_source_time, "Localize time")
                            .on_hover_text("Show source start and end in each source’s time zone.")
                            .changed()
                        {
                            ui.close_menu();
                        }
                        ui.menu_button("Theme", |ui| {
                            for (theme, label) in
                                [(egui::Theme::Dark, "Dark"), (egui::Theme::Light, "Light")]
                            {
                                if ui.selectable_label(ctx.theme() == theme, label).clicked() {
                                    ctx.set_theme(theme);
                                    ctx.set_style(workbench_style(theme == egui::Theme::Dark));
                                    ui.close_menu();
                                }
                            }
                        });
                        if ui.button("Background memory…").clicked() {
                            self.show_memory_settings = true;
                            ui.close_menu();
                        }
                        if ui.button("Assistant…").clicked() {
                            self.show_assistant_settings = true;
                            ui.close_menu();
                        }
                        ui.menu_button("UI size", |ui| {
                            for percent in [90, 100, 110, 120, 130, 140, 150] {
                                let size = percent as f32 / 100.0;
                                if ui
                                    .selectable_label(
                                        ctx.zoom_factor() == size,
                                        format!("{percent}%"),
                                    )
                                    .clicked()
                                {
                                    ctx.set_zoom_factor(size);
                                    ui.close_menu();
                                }
                            }
                        });
                    });
                    // The app's own menus, before Help.
                    self.with_extension(ctx, |extension, workbench| extension.menus(ui, workbench));
                    ui.menu_button("Help", |ui| {
                        if ui.button("Help…").clicked() {
                            self.open_help();
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(self.job.is_none(), egui::Button::new("Open demo dataset"))
                            .on_hover_text(
                                "A small built-in dataset, with saved views the help pages use.",
                            )
                            .clicked()
                        {
                            self.open_demo(ctx, None);
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button(format!("About {}", crate::app().name)).clicked() {
                            self.show_about = true;
                            ui.close_menu();
                        }
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled_ui(!modal_open, |ui| {
                        ui.toggle_value(&mut self.show_activity, "Activity");
                    });
                });
            });
        });
    }

    /// The status line along the bottom, with a spinner and Cancel while
    /// an operation runs.
    pub(super) fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("bottom_sidebar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.job.is_some() {
                    ui.spinner();
                }
                if let Some(token) = &self.query_job {
                    let label = if token.requested() {
                        "Cancelling…"
                    } else {
                        "Cancel operation"
                    };
                    if ui
                        .add_enabled(!token.requested(), egui::Button::new(label))
                        .clicked()
                    {
                        token.cancel();
                    }
                }
                let color = if self.error {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().weak_text_color()
                };
                ui.add(egui::Label::new(egui::RichText::new(&self.status).color(color)).truncate())
                    .on_hover_text(&self.status);
            });
        });
    }

    /// The Activity panel: the scan's progress and the log of operations.
    pub(super) fn activity_panel(&mut self, ctx: &egui::Context) {
        if self.show_activity || self.scan_progress.is_some() {
            egui::TopBottomPanel::bottom("activity_panel")
                .resizable(true)
                .default_height(175.0)
                .height_range(100.0..=300.0)
                .show(ctx, |ui| {
                    rail_heading(ui, "Activity");
                    egui::ScrollArea::vertical()
                        .id_salt("job_activity")
                        .show(ui, |ui| {
                            self.scan_activity(ui);
                            if self.operation_log.is_empty() && self.scan_log.is_none() {
                                ui.weak("No activity yet.");
                            }
                            for line in self.operation_log.iter().rev() {
                                ui.label(line);
                            }
                        });
                });
        }
    }

    /// The left sidebar (the view's toolbar and its table or figure
    /// settings) and the right one (plot or figure settings).
    pub(super) fn sidebars(&mut self, ctx: &egui::Context, modal_open: bool, display: ViewDisplay) {
        let layout = self.app_settings.sidebars;
        let left = show_sidebar(
            ctx,
            true,
            layout.left_open,
            f32::from(layout.left_width),
            modal_open,
            |ui, open| {
                if !open {
                    // Collapsed: a button for each section, to open it.
                    return match self.open.tab {
                        Tab::Table => self.table_rail(ui),
                        Tab::Combined => self.figure_rail(ui, false),
                        _ => false,
                    };
                }
                ui.add_enabled_ui(!modal_open, |ui| self.view_toolbar(ui));
                if self.open.tab == Tab::Sources {
                    ui.add_enabled_ui(!modal_open, |ui| self.sources_sidebar(ui));
                } else if self.open.tab == Tab::Table {
                    ui.add_enabled_ui(
                        !modal_open && (self.job.is_none() || self.loading_table_categories),
                        |ui| self.table_sidebar(ui),
                    );
                } else if self.open.tab == Tab::Combined {
                    ui.add_enabled_ui(!modal_open, |ui| self.figure_sidebar(ui, false));
                } else if self.open.tab == Tab::Coverage {
                    ui.add_enabled_ui(!modal_open, |ui| self.coverage_sidebar(ui));
                } else if let Tab::Extension(index) = self.open.tab {
                    ui.add_enabled_ui(!modal_open, |ui| {
                        self.with_extension(ctx, |extension, workbench| {
                            extension.sidebar(index, ui, workbench)
                        })
                    });
                }
                false
            },
        );
        // Only a view's plot settings and a figure's look go there: other
        // tabs leave the room to their contents.
        let has_right = match self.open.tab {
            Tab::Table => matches!(display, ViewDisplay::Plot | ViewDisplay::Table),
            Tab::Combined => true,
            _ => false,
        };
        let right = has_right.then(|| {
            show_sidebar(
                ctx,
                false,
                layout.right_open,
                f32::from(layout.right_width),
                modal_open,
                |ui, open| {
                    let figure = self.open.tab == Tab::Combined;
                    if !open {
                        return if figure {
                            self.figure_rail(ui, true)
                        } else {
                            self.plot_rail(ui)
                        };
                    }
                    // Plot settings beside the table too, to set up a plot
                    // before showing it.
                    if figure {
                        ui.add_enabled_ui(!modal_open, |ui| self.figure_sidebar(ui, true));
                    } else {
                        ui.add_enabled_ui(!modal_open, |ui| self.plot_sidebar(ui));
                    }
                    false
                },
            )
        });
        self.keep_sidebar_layout(&left, right.as_ref());
    }

    /// Collapse or expand the left sidebar, or the right one, as its arrow
    /// does: Ctrl+B and Ctrl+Shift+B. The settings keep it.
    pub(super) fn toggle_sidebar(&mut self, left: bool) {
        let sidebars = &mut self.app_settings.sidebars;
        if left {
            sidebars.left_open = !sidebars.left_open;
        } else {
            sidebars.right_open = !sidebars.right_open;
        }
        if let Err(error) = self.app_settings.save() {
            self.show_error(error);
        }
    }

    /// Keep the sidebars' widths and open state, for the next start: saved at
    /// once when one opens or closes, and on quitting after a resize.
    fn keep_sidebar_layout(&mut self, left: &SidebarFrame, right: Option<&SidebarFrame>) {
        let sidebars = &mut self.app_settings.sidebars;
        let before = *sidebars;
        let width =
            |frame: &SidebarFrame| frame.width.round().clamp(0.0, f32::from(u16::MAX)) as u16;
        if sidebars.left_open && !left.toggled {
            sidebars.left_width = width(left);
        }
        sidebars.left_open ^= left.toggled;
        if let Some(right) = right {
            if sidebars.right_open && !right.toggled {
                sidebars.right_width = width(right);
            }
            sidebars.right_open ^= right.toggled;
        }
        if *sidebars == before {
            return;
        }
        let toggled = left.toggled || right.is_some_and(|right| right.toggled);
        if toggled {
            if let Err(error) = self.app_settings.save() {
                self.show_error(error);
            }
            self.sidebars_changed = false;
        } else {
            self.sidebars_changed = true;
        }
    }

    /// The central view: the selected tab's table, plot, figure, sources,
    /// report or help, under its title, or a welcome when nothing is open.
    pub(super) fn central_view(
        &mut self,
        ctx: &egui::Context,
        modal_open: bool,
        display: ViewDisplay,
    ) {
        self.shown_table = None;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .fill(ctx.style().visuals.extreme_bg_color)
                    .inner_margin(CENTRAL_MARGIN),
            )
            .show(ctx, |ui| {
                // A tab of the app's whose index is gone closes.
                let extension_tabs = self.extension_tabs();
                if let Tab::Extension(index) = self.open.tab {
                    if index >= extension_tabs.len() {
                        self.open.tab = Tab::Empty;
                    }
                }
                ui.add_enabled_ui(
                    (self.job.is_none()
                        || matches!(self.open.tab, Tab::Table | Tab::Help | Tab::Extension(_)))
                        && !modal_open
                        && self.dataset_dialog.is_none()
                        && !self.show_about,
                    |ui| {
                        if self.open.tab == Tab::Empty
                            || (self.open.document.is_none()
                                && !matches!(
                                    self.open.tab,
                                    Tab::Sources | Tab::ScanReport | Tab::Help | Tab::Extension(_)
                                ))
                        {
                            let top = (ui.available_height() * 0.25).min(120.0);
                            ui.add_space(top);
                            ui.vertical_centered(|ui| {
                                ui.heading(crate::app().name);
                                ui.weak(if self.open.document.is_some() {
                                    "Use the New icon in the left sidebar to open a view."
                                } else {
                                    self.words.welcome
                                });
                                if self.open.document.is_none() && self.open.tab == Tab::Empty {
                                    self.welcome(ui, ctx);
                                }
                            });
                            return;
                        }
                        if self.open.tab == Tab::Table && display == ViewDisplay::Nothing {
                            return;
                        }
                        let title = match self.open.tab {
                            Tab::Sources => "Sources",
                            Tab::ScanReport => "Scan report",
                            Tab::Help => "Help",
                            Tab::Info => "Dataset info",
                            Tab::Extension(index) => extension_tabs[index].as_str(),
                            _ => self.open.view_name.as_str(),
                        }
                        .to_owned();
                        if !title.is_empty() {
                            ui.heading(title);
                            ui.separator();
                        }
                        if self.open.tab == Tab::Table {
                            self.view_changes(ui);
                        }
                        if matches!(self.open.tab, Tab::Table | Tab::Combined) {
                            self.shared_filters_note(ui);
                        }
                        if self.open.tab == Tab::Table {
                            self.view_info(ui);
                        }
                        match self.open.tab {
                            Tab::Empty => {}
                            Tab::Table => match display {
                                ViewDisplay::Nothing => {}
                                ViewDisplay::Table => self.table(ui, ctx),
                                ViewDisplay::Plot => self.show_plot(ui),
                            },
                            Tab::Figure => {
                                ui.weak("Figure tools are unavailable in this build.");
                            }
                            Tab::Combined => self.show_combined(ui),
                            Tab::Coverage => self.show_coverage(ui),
                            Tab::Sources => self.sources(ui),
                            Tab::ScanReport => self.report(ui),
                            Tab::Help => self.help_tab(ui, ctx),
                            Tab::Info => self.info_tab(ui),
                            Tab::Extension(index) => self
                                .with_extension(ctx, |extension, workbench| {
                                    extension.tab(index, ui, workbench)
                                }),
                        }
                    },
                );
            });
    }

    /// The Dataset tools and Export table dialogs, and a table export asked
    /// for from the left sidebar.
    pub(super) fn tool_dialogs(&mut self, ctx: &egui::Context, parent: &eframe::Frame) {
        if self.show_dataset_tools {
            let modal = egui::Modal::new(egui::Id::new("dataset_tools")).show(ctx, |ui| {
                ui.heading("Dataset tools");
                egui::ScrollArea::vertical()
                    .max_height(ctx.screen_rect().height() - 120.0)
                    .show(ui, |ui| {
                        ui.add_enabled_ui(self.job.is_none(), |ui| {
                            self.project_tools(ui, ctx, parent)
                        });
                    });
                ui.button("Close").clicked()
            });
            self.show_dataset_tools = !(modal.inner || modal.should_close());
        }
        if std::mem::take(&mut self.export_table_requested) && self.job.is_none() {
            self.export_table_with_dialog(ctx, parent);
        }
        if self.show_table_export {
            let modal = egui::Modal::new(egui::Id::new("table_export")).show(ctx, |ui| {
                ui.heading("Export table");
                ui.add_enabled_ui(self.job.is_none(), |ui| self.table_export(ui, ctx, parent));
                ui.button("Close").clicked()
            });
            self.show_table_export = !(modal.inner || modal.should_close() || self.job.is_some());
        }
    }

    /// About the app: its name and tagline.
    pub(super) fn about_dialog(&mut self, ctx: &egui::Context) {
        if self.show_about {
            let modal = egui::Modal::new(egui::Id::new("about")).show(ctx, |ui| {
                ui.heading(crate::app().name);
                ui.label(self.words.tagline);
                ui.button("Close").clicked()
            });
            if modal.inner || modal.should_close() {
                self.show_about = false;
            }
        }
    }
}

#[cfg(test)]
mod sidebar_tests {
    use super::*;

    /// The central area's width after one frame of the sidebars on a
    /// 1,200 point wide window.
    fn central_width(app: &mut Desktop, display: ViewDisplay) -> f32 {
        let ctx = egui::Context::default();
        let mut width = 0.0;
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    app.sidebars(ctx, false, display);
                    width = ctx.available_rect().width();
                },
            );
        }
        width
    }

    #[test]
    fn the_right_sidebar_shows_only_where_it_has_settings() {
        let mut app = Desktop::default();
        let left = f32::from(app.app_settings.sidebars.left_width);
        let right = f32::from(app.app_settings.sidebars.right_width);
        for tab in [
            Tab::Sources,
            Tab::ScanReport,
            Tab::Coverage,
            Tab::Help,
            Tab::Empty,
        ] {
            app.open.tab = tab;
            let width = central_width(&mut app, ViewDisplay::Nothing);
            assert!((width - (1200.0 - left)).abs() < 2.0, "{width}");
        }
        app.open.tab = Tab::Table;
        for display in [ViewDisplay::Table, ViewDisplay::Plot] {
            let width = central_width(&mut app, display);
            assert!((width - (1200.0 - left - right)).abs() < 2.0, "{width}");
        }
        assert!((central_width(&mut app, ViewDisplay::Nothing) - (1200.0 - left)).abs() < 2.0);
        app.open.tab = Tab::Combined;
        let width = central_width(&mut app, ViewDisplay::Nothing);
        assert!((width - (1200.0 - left - right)).abs() < 2.0, "{width}");
    }

    /// Tests share the process's environment, so those that say where the
    /// settings are take turns.
    fn settings_turn() -> std::sync::MutexGuard<'static, ()> {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        TURN.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn sidebar_widths_and_open_state_are_kept_for_next_time() -> anyhow::Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("settings.toml");
        let _turn = settings_turn();
        std::env::set_var("SENSOR_WORKBENCH_SETTINGS", &path);
        let mut app = Desktop::default();
        assert_eq!(app.app_settings.sidebars.left_width, 260);
        let frame = |toggled, width| SidebarFrame { toggled, width };

        // A resize is kept in memory, and saved on quitting.
        app.keep_sidebar_layout(&frame(false, 301.4), Some(&frame(false, 340.0)));
        assert_eq!(app.app_settings.sidebars.left_width, 301);
        assert_eq!(app.app_settings.sidebars.right_width, 340);
        assert!(app.sidebars_changed && !path.exists());

        // Collapsing saves at once, keeping the width it had open.
        app.keep_sidebar_layout(&frame(true, 23.0), None);
        let saved = app_settings::AppSettings::load();
        std::env::remove_var("SENSOR_WORKBENCH_SETTINGS");
        assert!(!saved.sidebars.left_open && saved.sidebars.right_open);
        assert_eq!(saved.sidebars.left_width, 301);
        assert_eq!(saved.sidebars.right_width, 340);
        assert!(!app.sidebars_changed);
        // Unchanged settings write no sidebars table.
        assert!(!toml::to_string(&app_settings::AppSettings::default())?.contains("sidebars"));
        Ok(())
    }

    #[test]
    fn columns_move_by_dragging_and_match_searches() {
        use super::super::table_controls::move_item;
        let mut order = vec!["a", "b", "c", "d"];
        move_item(&mut order, 0, 2);
        assert_eq!(order, ["b", "c", "a", "d"]);
        move_item(&mut order, 3, 0);
        assert_eq!(order, ["d", "b", "c", "a"]);
        move_item(&mut order, 1, 9);
        assert_eq!(order, ["d", "b", "c", "a"]);

        assert!(column_matches("", "anything", "Anything"));
        assert!(column_matches(
            "pm2",
            "particle-monitor_PM2.5",
            "particle-monitor_PM2.5"
        ));
        // The name shown counts too, as Datetime for the timestamp.
        assert!(column_matches("date", "timestamp", "Datetime"));
        assert!(!column_matches(
            "co2",
            "particle-monitor_PM2.5",
            "particle-monitor_PM2.5"
        ));
    }

    #[test]
    fn a_click_opens_one_section_and_ctrl_click_several() {
        let (mut expanded, mut kept) = (None, Vec::new());
        let mut click = |section, several| {
            toggle_section(&mut expanded, &mut kept, section, several);
            let mut open: Vec<_> = expanded.into_iter().chain(kept.iter().copied()).collect();
            open.sort();
            open
        };
        assert_eq!(click('a', false), ['a']);
        assert_eq!(click('b', false), ['b']);
        assert_eq!(click('c', true), ['b', 'c']);
        assert_eq!(click('a', true), ['a', 'b', 'c']);
        // Closing one leaves the others.
        assert_eq!(click('a', false), ['b', 'c']);
        assert_eq!(click('b', true), ['c']);
        // A plain click on a closed one closes the rest.
        assert_eq!(click('d', true), ['c', 'd']);
        assert_eq!(click('e', false), ['e']);
        assert_eq!(click('e', false), Vec::<char>::new());
    }

    #[test]
    fn collapsed_sidebars_name_each_section_with_its_own_letters() {
        use super::super::combined_view::FigureSection;
        let labels = |tabs: &[&'static str]| {
            let short: std::collections::BTreeSet<_> =
                tabs.iter().map(|label| rail_label(label)).collect();
            assert_eq!(short.len(), tabs.len(), "{tabs:?} → {short:?}");
            assert!(short.iter().all(|label| label.chars().count() == 2));
        };
        labels(&super::super::table_controls::section_labels());
        labels(&super::super::plot_controls::Section::TABS.map(|tab| tab.1));
        labels(&FigureSection::LAYOUT_TABS.map(|tab| tab.1));
        labels(&FigureSection::LOOK_TABS.map(|tab| tab.1));
    }

    #[test]
    fn shortcuts_collapse_and_expand_the_sidebars() -> anyhow::Result<()> {
        let folder = tempfile::tempdir()?;
        let _turn = settings_turn();
        std::env::set_var(
            "SENSOR_WORKBENCH_SETTINGS",
            folder.path().join("settings.toml"),
        );
        let mut app = Desktop::default();
        app.toggle_sidebar(true);
        app.toggle_sidebar(false);
        app.toggle_sidebar(false);
        let saved = app_settings::AppSettings::load();
        std::env::remove_var("SENSOR_WORKBENCH_SETTINGS");
        assert!(!saved.sidebars.left_open && saved.sidebars.right_open);
        // A collapsed sidebar's section button opens it at that section.
        let ctx = egui::Context::default();
        let mut opened = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| opened = app.table_rail(ui));
        });
        assert!(!opened, "nothing clicked");
        Ok(())
    }

    #[test]
    fn figure_sections_open_in_the_sidebar_that_has_them() {
        use super::super::combined_view::{FigureSection, Figures};
        let mut figures = Figures::default();
        figures.open_section(FigureSection::Parts);
        figures.open_section(FigureSection::Legend);
        assert!(figures.layout_section == Some(FigureSection::Parts));
        assert!(figures.section == Some(FigureSection::Legend));
        figures.open_section(FigureSection::History);
        assert!(figures.layout_section == Some(FigureSection::History));
        assert!(figures.section == Some(FigureSection::Legend));
    }
}
