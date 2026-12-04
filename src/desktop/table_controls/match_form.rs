//! **Readings from other sources**: a column of readings from other
//! sources at about the same time as each row.
use super::column_picker;
use anyhow::{ensure, Context, Result};
use eframe::egui;
use sensor_workbench::{
    dataset::FieldKind,
    table_view::{ColumnEdit, MatchMode, SourceValue, TimeUnit},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct MatchForm {
    name: String,
    column: String,
    mode: MatchMode,
    amount: String,
    unit: TimeUnit,
    time: String,
    /// Empty for readings from any source.
    same: String,
    from_column: String,
    from_value: String,
}

impl Default for MatchForm {
    fn default() -> Self {
        Self {
            name: String::new(),
            column: String::new(),
            mode: MatchMode::default(),
            amount: String::new(),
            unit: TimeUnit::Minute,
            time: String::new(),
            same: String::new(),
            from_column: String::new(),
            from_value: String::new(),
        }
    }
}

impl MatchForm {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// The form, for a table whose columns and types are `columns`;
    /// `aggregated` when the table is aggregated, where it cannot apply.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        columns: &[(String, FieldKind)],
        aggregated: bool,
    ) -> Option<Result<ColumnEdit>> {
        if aggregated {
            ui.weak(
                "Match readings before an aggregation, on each reading: add this step before \
                 Aggregate (with History → Insert step), then aggregate to compare windows.",
            );
            return None;
        }
        let times: Vec<&String> = columns
            .iter()
            .filter(|(_, kind)| *kind == FieldKind::Timestamp)
            .map(|(name, _)| name)
            .collect();
        if !times.iter().any(|name| **name == self.time) {
            self.time = times
                .iter()
                .find(|name| name.as_str() == "timestamp")
                .or(times.first())
                .map_or_else(String::new, |name| name.to_string());
        }
        ui.label("Output column name");
        ui.text_edit_singleline(&mut self.name);
        ui.label("Take the");
        egui::ComboBox::from_id_salt("match_mode")
            .selected_text(self.mode.label())
            .show_ui(ui, |ui| {
                for mode in MatchMode::ALL {
                    ui.selectable_value(&mut self.mode, mode, mode.label());
                }
            });
        ui.label("Of column");
        let readable: Vec<&String> = columns
            .iter()
            .filter(|(_, kind)| match self.mode {
                MatchMode::Nearest => matches!(
                    kind,
                    FieldKind::Number
                        | FieldKind::Record
                        | FieldKind::Duration
                        | FieldKind::Timestamp
                        | FieldKind::Boolean
                ),
                MatchMode::Mean => {
                    matches!(
                        kind,
                        FieldKind::Number | FieldKind::Record | FieldKind::Duration
                    )
                }
            })
            .map(|(name, _)| name)
            .collect();
        if !self.column.is_empty() && !readable.iter().any(|name| **name == self.column) {
            self.column.clear();
        }
        column_picker(ui, "match_column", &mut self.column, readable);
        ui.label("Within");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.amount)
                    .desired_width(60.0)
                    .hint_text("2"),
            );
            egui::ComboBox::from_id_salt("match_unit")
                .selected_text(self.unit.label().to_lowercase())
                .width(90.0)
                .show_ui(ui, |ui| {
                    for unit in TimeUnit::ALL {
                        ui.selectable_value(&mut self.unit, unit, unit.label().to_lowercase());
                    }
                });
        });
        ui.label("of each row's");
        column_picker(ui, "match_time", &mut self.time, times);
        ui.label("From sources with the same");
        let names: Vec<&String> = columns.iter().map(|(name, _)| name).collect();
        egui::ComboBox::from_id_salt("match_same")
            .selected_text(if self.same.is_empty() {
                "(any source)"
            } else {
                self.same.as_str()
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.same, String::new(), "(any source)");
                for name in &names {
                    ui.selectable_value(&mut self.same, name.to_string(), name.as_str());
                }
            })
            .response
            .on_hover_text("Such as site: take readings only from sources at the row's site");
        ui.label("Only from sources where");
        egui::ComboBox::from_id_salt("match_from")
            .selected_text(if self.from_column.is_empty() {
                "(no condition)"
            } else {
                self.from_column.as_str()
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.from_column, String::new(), "(no condition)");
                for name in &names {
                    ui.selectable_value(&mut self.from_column, name.to_string(), name.as_str());
                }
            });
        if !self.from_column.is_empty() {
            ui.horizontal(|ui| {
                ui.label("is");
                ui.add(
                    egui::TextEdit::singleline(&mut self.from_value)
                        .desired_width(120.0)
                        .hint_text("outdoor"),
                );
            });
        }
        ui.weak(match self.mode {
            MatchMode::Nearest => {
                "At each row, the reading closest in time from another source, or a blank if \
                 none is within that time. Readings come from the whole dataset, whatever \
                 the filters, never from the row's own source."
            }
            MatchMode::Mean => {
                "At each row, the mean of the other sources' readings within that time either \
                 side. Readings come from the whole dataset, whatever the filters, never from \
                 the row's own source."
            }
        });
        if !ui.button("Add column").clicked() {
            return None;
        }
        Some(self.edit())
    }

    fn edit(&self) -> Result<ColumnEdit> {
        let name = self.name.trim();
        ensure!(!name.is_empty(), "Enter a name for the new column");
        ensure!(
            !self.column.is_empty(),
            "Choose the column to take readings of"
        );
        let amount: f64 = self
            .amount
            .trim()
            .parse()
            .ok()
            .filter(|amount: &f64| amount.is_finite() && *amount > 0.0)
            .context(
                "Enter how far from each row's time a reading may be, as a number above zero",
            )?;
        let from = if self.from_column.is_empty() {
            None
        } else {
            ensure!(
                !self.from_value.trim().is_empty(),
                "Enter the value {} must have",
                self.from_column
            );
            Some(SourceValue {
                column: self.from_column.clone(),
                value: self.from_value.trim().to_owned(),
            })
        };
        Ok(ColumnEdit::Match {
            target: name.to_owned(),
            column: self.column.clone(),
            mode: self.mode,
            tolerance_ms: (amount * self.unit.milliseconds() as f64).round() as i64,
            time: self.time.clone(),
            same: (!self.same.is_empty()).then(|| self.same.clone()),
            from,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_reads_its_choices() {
        let mut form = MatchForm {
            name: "outdoor".into(),
            column: "PM2.5".into(),
            amount: "2".into(),
            time: "timestamp".into(),
            same: "site".into(),
            ..MatchForm::default()
        };
        let ColumnEdit::Match {
            tolerance_ms,
            same,
            from,
            ..
        } = form.edit().unwrap()
        else {
            panic!("not a match step");
        };
        assert_eq!(
            (tolerance_ms, same.as_deref(), from),
            (120_000, Some("site"), None)
        );
        form.from_column = "location".into();
        assert!(form.edit().is_err(), "a condition needs a value");
        form.from_value = " outdoor ".into();
        assert!(matches!(
            form.edit().unwrap(),
            ColumnEdit::Match { from: Some(SourceValue { value, .. }), .. } if value == "outdoor"
        ));
        form.amount = "0".into();
        assert!(form.edit().is_err());
    }
}
