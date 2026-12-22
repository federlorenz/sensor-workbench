//! Asking for an encrypted form's passphrases before downloading it. They
//! go to Central in the download's request and are then forgotten: never
//! saved, shown or kept with the dataset.
use eframe::egui;
use odk_workbench::central::EncryptionKey;
use std::collections::BTreeMap;

pub struct PassphrasePrompt {
    form: String,
    keys: Vec<EncryptionKey>,
    /// What is typed for each managed key, by its place in `keys`.
    entered: Vec<String>,
}

pub enum Answer {
    /// Download with these passphrases, by key ID; empty for none.
    Download(BTreeMap<u64, String>),
    Cancel,
}

impl PassphrasePrompt {
    /// The prompt for `form`'s `keys`, or none when it isn't encrypted.
    pub fn new(form: &str, keys: Vec<EncryptionKey>) -> Option<Self> {
        (!keys.is_empty()).then(|| Self {
            form: form.to_owned(),
            entered: vec![String::new(); keys.len()],
            keys,
        })
    }

    /// Draw it; returns the answer once given.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<Answer> {
        let managed = self.keys.iter().filter(|key| key.managed).count();
        let own = self.keys.len() - managed;
        ui.strong(format!("{} is encrypted", self.form));
        if managed > 0 {
            ui.label(if managed == 1 {
                "Write the project's encryption passphrase, for Central to decrypt the \
                 submissions with. It goes to the server with the download, and isn't saved."
                    .to_owned()
            } else {
                format!(
                    "The submissions use {managed} of the project's encryption keys: write \
                     each one's passphrase. They go to the server with the download, and \
                     aren't saved."
                )
            });
        }
        if own > 0 {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Some submissions are encrypted with a key of the form's own. Central can't \
                 decrypt those, so they come without answers.",
            );
        }
        ui.add_space(4.0);
        let mut submit = false;
        let field = ui.visuals().widgets.inactive.bg_fill;
        egui::Grid::new("odk_passphrases")
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                for (key, entered) in self.keys.iter().zip(&mut self.entered) {
                    if !key.managed {
                        continue;
                    }
                    ui.label(if managed == 1 {
                        "Passphrase".to_owned()
                    } else {
                        format!("Key {}", key.id)
                    });
                    ui.vertical(|ui| {
                        let response = ui.add_sized(
                            [280.0, 20.0],
                            egui::TextEdit::singleline(entered)
                                .password(true)
                                .background_color(field),
                        );
                        submit |= response.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        if let Some(hint) = key.hint.as_deref().filter(|hint| !hint.is_empty()) {
                            ui.weak(format!("Hint: {hint}"));
                        }
                    });
                    ui.end_row();
                }
            });
        let ready = self
            .keys
            .iter()
            .zip(&self.entered)
            .all(|(key, entered)| !key.managed || !entered.is_empty());
        let mut answer = None;
        ui.horizontal(|ui| {
            let label = if managed > 0 {
                "Download"
            } else {
                "Download without their answers"
            };
            if ui.add_enabled(ready, egui::Button::new(label)).clicked() || (submit && ready) {
                let passphrases = self
                    .keys
                    .iter()
                    .zip(self.entered.iter_mut())
                    .filter(|(key, _)| key.managed)
                    .map(|(key, entered)| (key.id, std::mem::take(entered)))
                    .collect();
                answer = Some(Answer::Download(passphrases));
            }
            if ui.button("Cancel").clicked() {
                answer = Some(Answer::Cancel);
            }
        });
        if matches!(answer, Some(Answer::Cancel)) {
            self.entered.iter_mut().for_each(String::clear);
        }
        answer
    }
}
