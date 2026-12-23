//! Keyboard shortcuts: Ctrl (Cmd on macOS) with Z to undo, Shift+Z or Y to
//! redo, S to save the dataset, O to open one, B to collapse or expand the
//! left sidebar and Shift+B the right one.
use super::*;
use egui::{Key, KeyboardShortcut, Modifiers};

pub(super) const UNDO: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Z);
pub(super) const REDO: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::Z);
/// Redo as Windows apps also have it.
const REDO_Y: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Y);
pub(super) const SAVE_DATASET: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
pub(super) const OPEN_DATASET: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
/// Collapse or expand the left sidebar, as in code editors.
pub(super) const TOGGLE_LEFT_SIDEBAR: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND, Key::B);
pub(super) const TOGGLE_RIGHT_SIDEBAR: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::B);

/// A label with its shortcut, for a tooltip: "Undo (Ctrl+Z)".
pub(super) fn with_shortcut(
    ctx: &egui::Context,
    label: &str,
    shortcut: &KeyboardShortcut,
) -> String {
    format!("{label} ({})", ctx.format_shortcut(shortcut))
}

impl Desktop {
    /// Act on the shortcuts pressed this frame. None act while a dialog is
    /// open or a job runs; undo and redo leave a text field being typed in
    /// to its own undo.
    pub(super) fn keyboard_shortcuts(&mut self, ctx: &egui::Context, modal_open: bool) {
        if modal_open || self.job.is_some() {
            return;
        }
        let typing = ctx.wants_keyboard_input();
        // The shortcut with more modifiers first: Ctrl+Z would also take
        // Ctrl+Shift+Z.
        let (redo, undo, save, open, right, left) = ctx.input_mut(|input| {
            let redo =
                !typing && (input.consume_shortcut(&REDO) || input.consume_shortcut(&REDO_Y));
            let undo = !typing && input.consume_shortcut(&UNDO);
            let right = input.consume_shortcut(&TOGGLE_RIGHT_SIDEBAR);
            (
                redo,
                undo,
                input.consume_shortcut(&SAVE_DATASET),
                input.consume_shortcut(&OPEN_DATASET),
                right,
                input.consume_shortcut(&TOGGLE_LEFT_SIDEBAR),
            )
        });
        if left || right {
            self.toggle_sidebar(left);
        }
        if undo || redo {
            self.step_shortcut(redo);
        }
        if save && self.open.document.is_some() {
            self.dataset_dialog = Some(DatasetDialog::SaveDataset);
        }
        if open {
            self.dataset_dialog = Some(DatasetDialog::OpenDataset);
        }
    }

    /// Undo or redo a step of the shown table view or combined figure, as
    /// its toolbar buttons do.
    fn step_shortcut(&mut self, redo: bool) {
        if self.project_shown() {
            self.step_project(redo);
            return;
        }
        let Some(doc) = &self.open.document else {
            return;
        };
        let view = doc.active_view();
        let result = match self.open.tab {
            Tab::Table => {
                let Some(history) = doc.table_history(view) else {
                    return;
                };
                let action = if redo {
                    if history.cursor() >= history.edits().len() || self.redo_block(view).is_some()
                    {
                        return;
                    }
                    table_controls::Action::Redo
                } else {
                    if history.cursor() == 0 {
                        return;
                    }
                    table_controls::Action::Undo
                };
                self.apply_table_action(view, action)
            }
            Tab::Combined => {
                let Some(history) = doc.figure_history(view) else {
                    return;
                };
                let action = if redo {
                    if history.cursor() >= history.edits().len() {
                        return;
                    }
                    combined_view::FigureAction::Redo
                } else {
                    if history.cursor() == 0 {
                        return;
                    }
                    combined_view::FigureAction::Undo
                };
                self.apply_figure_action(view, action)
            }
            _ => return,
        };
        if let Err(error) = result {
            self.show_error(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One frame with `keys` pressed, each with its modifiers.
    fn press(app: &mut Desktop, keys: &[(Modifiers, Key)], modal_open: bool) {
        let ctx = egui::Context::default();
        let events = keys
            .iter()
            .map(|&(modifiers, key)| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            })
            .collect();
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.keyboard_shortcuts(ctx, modal_open));
    }

    #[test]
    fn shortcuts_undo_redo_save_and_open() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut document, revision) = crate::demo::open(temp.path())?;
        let view = document.load_view("Help: Mean PM2.5 by site")?;
        let steps = document.table_history(view).unwrap().edits().len();
        assert!(steps > 1);
        let mut app = Desktop {
            open: DatasetState {
                document: Some(document),
                revision: Some(Arc::new(revision)),
                tab: Tab::Table,
                ..Default::default()
            },
            ..Desktop::default()
        };
        let cursor = |app: &Desktop| {
            let doc = app.open.document.as_ref().unwrap();
            doc.table_history(doc.active_view()).unwrap().cursor()
        };
        assert_eq!(cursor(&app), steps);
        let command = Modifiers::COMMAND;
        let shift = Modifiers::COMMAND.plus(Modifiers::SHIFT);

        press(&mut app, &[(command, Key::Z)], false);
        assert_eq!(cursor(&app), steps - 1);
        // Shift+Z redoes rather than undoing, as does Y.
        press(&mut app, &[(shift, Key::Z)], false);
        assert_eq!(cursor(&app), steps);
        press(&mut app, &[(command, Key::Z)], false);
        press(&mut app, &[(command, Key::Z)], false);
        assert_eq!(cursor(&app), steps - 2);
        press(&mut app, &[(command, Key::Y)], false);
        assert_eq!(cursor(&app), steps - 1);
        // Nothing past the last step, nor while a dialog is open.
        for _ in 0..3 {
            press(&mut app, &[(shift, Key::Z)], false);
        }
        assert_eq!(cursor(&app), steps);
        press(&mut app, &[(command, Key::Z)], true);
        assert_eq!(cursor(&app), steps);
        // Z alone types; it is no shortcut.
        press(&mut app, &[(Modifiers::NONE, Key::Z)], false);
        assert_eq!(cursor(&app), steps);

        press(&mut app, &[(command, Key::S)], false);
        assert_eq!(app.dataset_dialog, Some(DatasetDialog::SaveDataset));
        app.dataset_dialog = None;
        press(&mut app, &[(command, Key::O)], false);
        assert_eq!(app.dataset_dialog, Some(DatasetDialog::OpenDataset));
        // Without a dataset there is nothing to save.
        app.dataset_dialog = None;
        app.open.document = None;
        press(&mut app, &[(command, Key::S)], false);
        assert_eq!(app.dataset_dialog, None);
        Ok(())
    }
}
