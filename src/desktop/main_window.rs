//! The app's window, drawn each frame: the menu bar, the status bar and
//! activity panel, the sidebars, the central view, and the window-wide
//! dialogs. `update` puts them together.
use super::*;

impl Desktop {
    /// The menu bar: Dataset, Tools, Settings and Help, and the Activity
    /// toggle. Menus are disabled while a dialog is open.
    pub(super) fn menu_bar(&mut self, ctx: &egui::Context, modal_open: bool) {
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.add_enabled_ui(!modal_open, |ui| {
                    ui.menu_button("Dataset", |ui| {
                        for dialog in [
                            DatasetDialog::Scan,
                            DatasetDialog::Import,
                            DatasetDialog::OpenDataset,
                            DatasetDialog::SaveDataset,
                            DatasetDialog::Merge,
                            DatasetDialog::Open,
                            DatasetDialog::Save,
                        ] {
                            let enabled = self.job.is_none()
                                && match dialog {
                                    DatasetDialog::Save => {
                                        self.document.is_some() && self.project_workspace.is_none()
                                    }
                                    DatasetDialog::SaveDataset => self.document.is_some(),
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
                            && self.document.is_some()
                            && self.revision.is_some();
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
                                self.job.is_none() && self.revision.is_some(),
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
                                    self.document.is_some(),
                                    egui::Button::new("Analysis assistant…"),
                                )
                                .on_hover_text(
                                    "Ask which views would answer a question about the \
                                     whole dataset",
                                )
                                .clicked()
                            {
                                self.analysis.open = true;
                                ui.close_menu();
                            }
                            if ui
                                .add_enabled(
                                    self.tab == Tab::Table,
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
        if show_sidebar(ctx, true, self.left_sidebar_open, modal_open, |ui| {
            ui.add_enabled_ui(!modal_open, |ui| self.view_toolbar(ui));
            if self.tab == Tab::Sources {
                ui.add_enabled_ui(!modal_open, |ui| self.sources_sidebar(ui));
            } else if self.tab == Tab::Table {
                ui.add_enabled_ui(
                    !modal_open && (self.job.is_none() || self.loading_table_categories),
                    |ui| self.table_sidebar(ui),
                );
            } else if self.tab == Tab::Combined {
                ui.add_enabled_ui(!modal_open, |ui| self.figure_sidebar(ui, false));
            } else if self.tab == Tab::Coverage {
                ui.add_enabled_ui(!modal_open, |ui| self.coverage_sidebar(ui));
            }
        }) {
            self.left_sidebar_open = !self.left_sidebar_open;
        }
        // Help, Info and the app's tabs have nothing to set up there, so
        // their contents take the room.
        if !matches!(self.tab, Tab::Help | Tab::Info | Tab::Extension(_))
            && show_sidebar(ctx, false, self.right_sidebar_open, modal_open, |ui| {
                // Plot settings beside the table too, to set up a plot
                // before showing it.
                if matches!(display, ViewDisplay::Plot | ViewDisplay::Table) {
                    ui.add_enabled_ui(!modal_open, |ui| self.plot_sidebar(ui));
                } else if self.tab == Tab::Combined {
                    ui.add_enabled_ui(!modal_open, |ui| self.figure_sidebar(ui, true));
                }
            })
        {
            self.right_sidebar_open = !self.right_sidebar_open;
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
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .fill(ctx.style().visuals.extreme_bg_color)
                    .inner_margin(CENTRAL_MARGIN),
            )
            .show(ctx, |ui| {
                // A tab of the app's whose index is gone closes.
                let extension_tabs = self.extension_tabs();
                if let Tab::Extension(index) = self.tab {
                    if index >= extension_tabs.len() {
                        self.tab = Tab::Empty;
                    }
                }
                ui.add_enabled_ui(
                    (self.job.is_none()
                        || matches!(self.tab, Tab::Table | Tab::Help | Tab::Extension(_)))
                        && !modal_open
                        && self.dataset_dialog.is_none()
                        && !self.show_about,
                    |ui| {
                        if self.tab == Tab::Empty
                            || (self.document.is_none()
                                && !matches!(
                                    self.tab,
                                    Tab::Sources | Tab::ScanReport | Tab::Help | Tab::Extension(_)
                                ))
                        {
                            let top = (ui.available_height() * 0.25).min(120.0);
                            ui.add_space(top);
                            ui.vertical_centered(|ui| {
                                ui.heading(crate::app().name);
                                ui.weak(if self.document.is_some() {
                                    "Use the New icon in the left sidebar to open a view."
                                } else {
                                    self.words.welcome
                                });
                            });
                            return;
                        }
                        if self.tab == Tab::Table && display == ViewDisplay::Nothing {
                            return;
                        }
                        let title = match self.tab {
                            Tab::Sources => "Sources",
                            Tab::ScanReport => "Scan report",
                            Tab::Help => "Help",
                            Tab::Info => "Dataset info",
                            Tab::Extension(index) => extension_tabs[index].as_str(),
                            _ => self.view_name.as_str(),
                        }
                        .to_owned();
                        if !title.is_empty() {
                            ui.heading(title);
                            ui.separator();
                        }
                        if self.tab == Tab::Table {
                            self.view_info(ui);
                        }
                        match self.tab {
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
