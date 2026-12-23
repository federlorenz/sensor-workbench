//! Info text: the dataset's, in the Info tab, and each view's, shown above
//! its table and plot.
use super::*;

impl Desktop {
    /// New view → Info View: open the dataset's info text as a tab beside
    /// the views.
    pub(super) fn open_info(&mut self) {
        let Some(doc) = &self.open.document else {
            return;
        };
        if !self.open.info_open {
            doc.info().clone_into(&mut self.open.info_text);
        }
        self.open.info_open = true;
        self.open.tab = Tab::Info;
    }

    /// Close the Info tab. Returns whether a view should be shown in its
    /// place. Text typed and not saved is dropped.
    pub(super) fn close_info(&mut self) -> bool {
        self.open.info_open = false;
        self.open.info_text.clear();
        self.open.tab == Tab::Info
    }

    /// The Info tab: the dataset's info text, to read and change, and Save
    /// to keep the change in the dataset.
    pub(super) fn info_tab(&mut self, ui: &mut egui::Ui) {
        let Some(doc) = &mut self.open.document else {
            return;
        };
        let changed = self.open.info_text.trim() != doc.info();
        ui.weak(
            "Notes on the dataset: what it holds, where and how it was collected, and what to \
             watch for. Saved info is kept in the dataset file when the dataset is saved.",
        );
        ui.add_space(4.0);
        let mut save = false;
        ui.horizontal(|ui| {
            save = ui
                .add_enabled(changed, egui::Button::new("Save info"))
                .on_hover_text("Keep this text as the dataset’s info (Ctrl+Enter)")
                .clicked();
            if ui
                .add_enabled(changed, egui::Button::new("Revert"))
                .on_hover_text("Go back to the info text saved")
                .clicked()
            {
                doc.info().clone_into(&mut self.open.info_text);
            }
            if changed {
                ui.weak("Not saved");
            }
        });
        ui.add_space(4.0);
        let response = egui::ScrollArea::vertical()
            .id_salt("dataset_info_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_sized(
                    ui.available_size(),
                    egui::TextEdit::multiline(&mut self.open.info_text)
                        .id_salt("dataset_info_text")
                        .hint_text("No info yet. Type notes on the dataset here, then Save info."),
                )
            })
            .inner;
        save |= changed
            && response.has_focus()
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        if save {
            self.save_info();
        }
    }

    /// Keep the text typed in the Info tab as the dataset's info text.
    pub(super) fn save_info(&mut self) {
        let Some(doc) = &mut self.open.document else {
            return;
        };
        doc.set_info(&self.open.info_text);
        doc.info().clone_into(&mut self.open.info_text);
        self.status = if doc.info().is_empty() {
            "Dataset info cleared."
        } else {
            "Dataset info saved."
        }
        .into();
        self.error = false;
    }

    /// The selected view's info text above its table or plot, as a region
    /// that opens and closes; nothing when the view has none.
    pub(super) fn view_info(&self, ui: &mut egui::Ui) {
        let Some(doc) = &self.open.document else {
            return;
        };
        let view = doc.active_view();
        let Some(info) = doc
            .table_history(view)
            .map(|history| history.info())
            .filter(|info| !info.is_empty())
        else {
            return;
        };
        let first_line = info.lines().next().unwrap_or_default();
        egui::CollapsingHeader::new(egui::RichText::new("Info").strong())
            .id_salt(("view_info", view))
            .default_open(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("view_info_text", view))
                    .max_height(140.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(info).wrap().selectable(true));
                    });
            })
            .header_response
            .on_hover_text(first_line);
        ui.separator();
    }
}
