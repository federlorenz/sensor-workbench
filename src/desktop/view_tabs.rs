//! The row of view tabs above the central view, and what their menus and
//! clicks do: select, rename, duplicate, save and close.
use super::*;

impl Desktop {
    pub(super) fn view_tabs(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        let mut tab_action = None;
        ui.horizontal(|ui| {
            // The app's own tabs come first and stay while it lists them.
            for (index, title) in self.extension_tabs().into_iter().enumerate() {
                ui.selectable_value(&mut self.open.tab, Tab::Extension(index), title);
            }
            if self.open.sources_open {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.open.tab, Tab::Sources, "Sources");
                    if ui
                        .small_button("×")
                        .on_hover_text("Close Sources")
                        .clicked()
                    {
                        self.open.sources_open = false;
                        if self.open.tab == Tab::Sources {
                            if self.open.document.is_some() {
                                changed = true;
                            } else {
                                self.open.tab = Tab::ScanReport;
                            }
                        }
                    }
                });
            }
            if self.open.info_open {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.open.tab, Tab::Info, "Info");
                    if ui.small_button("×").on_hover_text("Close Info").clicked() {
                        changed |= self.close_info();
                    }
                });
            }
            if self.help_open {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.open.tab, Tab::Help, "Help");
                    if ui.small_button("×").on_hover_text("Close Help").clicked() {
                        changed |= self.close_help();
                    }
                });
            }

            egui::ScrollArea::horizontal()
                .id_salt("view_tabs")
                .auto_shrink([false, true])
                .max_width((ui.available_width() - 260.0).max(80.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let views = self.visible_views();
                        if let Some(doc) = &mut self.open.document {
                            let mut close_error = None;
                            for (id, name, pane) in views {
                                ui.push_id(id, |ui| {
                                    ui.horizontal(|ui| {
                                        let selected = matches!(
                                            self.open.tab,
                                            Tab::Table
                                                | Tab::Figure
                                                | Tab::Coverage
                                                | Tab::Combined
                                        ) && doc.active_view() == id;
                                        // A tab being renamed is a text field:
                                        // Enter or clicking away keeps the name,
                                        // Escape keeps the old one.
                                        if let Some((_, text, focus)) = self
                                            .open
                                            .renaming
                                            .as_mut()
                                            .filter(|(renaming, _, _)| *renaming == id)
                                        {
                                            let response = ui.add(
                                                egui::TextEdit::singleline(text)
                                                    .desired_width(160.0),
                                            );
                                            if std::mem::take(focus) {
                                                response.request_focus();
                                            }
                                            if ui
                                                .input(|input| input.key_pressed(egui::Key::Escape))
                                            {
                                                tab_action = Some(TabAction::CancelRename);
                                            } else if response.lost_focus() {
                                                tab_action =
                                                    Some(TabAction::Rename(id, text.clone()));
                                            }
                                            return;
                                        }
                                        let tab = ui.selectable_label(selected, &name);
                                        let tab = if id == 0 {
                                            tab
                                        } else {
                                            tab.on_hover_text(
                                                "Double-click to rename; right-click to \
                                                 duplicate or save",
                                            )
                                        };
                                        if tab.double_clicked() && id != 0 {
                                            tab_action =
                                                Some(TabAction::StartRename(id, name.clone()));
                                        } else if tab.clicked() {
                                            doc.select_view(id);
                                            changed = true;
                                        }
                                        tab.context_menu(|ui| {
                                            if ui.button("Duplicate tab").clicked() {
                                                tab_action = Some(TabAction::Duplicate(id));
                                                ui.close_menu();
                                            }
                                            if ui
                                                .button("Save tab")
                                                .on_hover_text(format!(
                                                    "Save this view in the dataset as “{name}”"
                                                ))
                                                .clicked()
                                            {
                                                tab_action = Some(TabAction::Save(id));
                                                ui.close_menu();
                                            }
                                            if pane == ViewPane::Table
                                                && id != 0
                                                && ui
                                                    .button("Combine with…")
                                                    .on_hover_text(
                                                        "Combine this view's plot with others \
                                                         into one figure",
                                                    )
                                                    .clicked()
                                            {
                                                tab_action = Some(TabAction::Combine(id));
                                                ui.close_menu();
                                            }
                                        });
                                        if ui
                                            .small_button("×")
                                            .on_hover_text(format!("Close {name}"))
                                            .clicked()
                                        {
                                            let active = selected;
                                            match doc.close_view(id) {
                                                Ok(()) => {
                                                    self.open.view_displays.remove(&id);
                                                    self.open.figures.remove_view(id);
                                                    self.open.plot_controls.remove(&id);
                                                    self.open.plot_display.remove_view(id);
                                                    self.background.forget_view((self.open.id, id));
                                                    changed |= active;
                                                }
                                                Err(error) => close_error = Some(error),
                                            }
                                        }
                                    });
                                });
                            }
                            if let Some(error) = close_error {
                                self.show_error(error);
                            }
                        }
                    });
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.open.revision.is_some() || self.open.repaired_revision.is_some() {
                    let issues = self
                        .open
                        .repaired_revision
                        .as_ref()
                        .or(self.open.latest_scan.as_ref())
                        .map(|(_, revision)| revision)
                        .or(self.open.revision.as_ref())
                        .map_or(0, |revision| revision.issues.len());
                    let label = if issues == 0 {
                        "Scan report".into()
                    } else {
                        format!("Needs attention ({issues})")
                    };
                    if ui
                        .selectable_label(self.open.tab == Tab::ScanReport, label)
                        .clicked()
                    {
                        self.open.tab = Tab::ScanReport;
                    }
                }
            });
        });
        if let Some(action) = tab_action {
            changed |= self.apply_tab_action(action);
        }
        if changed {
            self.activate_view();
        }
    }

    /// Rename, duplicate or save a view tab; returns whether another view
    /// was selected.
    pub(super) fn apply_tab_action(&mut self, action: TabAction) -> bool {
        let Some(doc) = self.open.document.as_mut() else {
            return false;
        };
        let name_of = |doc: &crate::model::Document, id: u64| {
            doc.views()
                .into_iter()
                .find(|(view, _, _)| *view == id)
                .map(|(_, name, _)| name)
                .unwrap_or_default()
        };
        let result = match action {
            TabAction::StartRename(id, name) => {
                self.open.renaming = Some((id, name, true));
                return false;
            }
            TabAction::CancelRename => {
                self.open.renaming = None;
                return false;
            }
            TabAction::Rename(id, name) => {
                self.open.renaming = None;
                doc.rename_view(id, &name).map(|()| {
                    let name = name_of(doc, id);
                    if doc.active_view() == id {
                        self.open.view_name.clone_from(&name);
                    }
                    (format!("Renamed the view “{name}”."), false)
                })
            }
            TabAction::Duplicate(id) => {
                let original = name_of(doc, id);
                doc.duplicate_view(id).map(|copy| {
                    if let Some(display) = self.open.view_displays.get(&id).copied() {
                        self.open.view_displays.insert(copy, display);
                    }
                    let name = name_of(doc, copy);
                    (format!("Opened a copy of “{original}” as “{name}”."), true)
                })
            }
            TabAction::Combine(id) => {
                self.open_combine_dialog(Some(id));
                return false;
            }
            TabAction::Save(id) => {
                let name = name_of(doc, id);
                let exists = doc.saved_view_names().any(|saved| saved == name);
                doc.save_view(id, &name, exists).map(|()| {
                    let saved = if exists {
                        format!("Replaced the saved view “{name}” in this dataset.")
                    } else {
                        format!("Saved the view “{name}” in this dataset.")
                    };
                    (saved, false)
                })
            }
        };
        match result {
            Ok((status, selected)) => {
                self.status = status;
                self.error = false;
                selected
            }
            Err(error) => {
                self.show_error(error);
                false
            }
        }
    }
}
