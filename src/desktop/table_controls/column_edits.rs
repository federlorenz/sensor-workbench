use super::column_picker;
use anyhow::{ensure, Context, Result};
use eframe::egui;
use sensor_workbench::{
    dataset::{Condition, FieldKind, Value},
    model::{is_reserved_metadata_name, Revision},
    query::{parse_table_literal, table_field_kind},
    table_view::{ColumnCast, ColumnEdit, ColumnKind, MapRule, StepSection, TableSettings},
};
use serde::{Deserialize, Serialize};

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct ColumnControls {
    name: String,
    kind: ColumnKind,
    mapping: Mapping,
    calculation_name: String,
    expression: String,
    cast_field: String,
    cast_to: Option<ColumnCast>,
}

impl ColumnControls {
    pub(super) fn retain_fields(&mut self, fields: &[String]) {
        if !fields.contains(&self.mapping.target) {
            self.mapping.target.clear();
        }
        for rule in &mut self.mapping.rules {
            if !fields.contains(&rule.field) {
                rule.field.clear();
            }
        }
        if !fields.contains(&self.cast_field) {
            self.cast_field.clear();
            self.cast_to = None;
        }
    }

    /// Clear every form but the one for this section.
    pub(super) fn keep_only(&mut self, section: StepSection) {
        if section != StepSection::AddColumn {
            self.name.clear();
            self.kind = ColumnKind::default();
        }
        if section != StepSection::MapValues {
            self.mapping = Mapping::default();
        }
        if section != StepSection::CalculateValues {
            self.calculation_name.clear();
            self.expression.clear();
        }
        if section != StepSection::CastValues {
            self.cast_field.clear();
            self.cast_to = None;
        }
    }

    pub(super) fn reset_after(&mut self, edit: &ColumnEdit) {
        match edit {
            ColumnEdit::Add { .. } => {
                self.name.clear();
                self.kind = ColumnKind::default();
            }
            ColumnEdit::Map { .. } => self.mapping = Mapping::default(),
            ColumnEdit::Calculate { .. } => {
                self.calculation_name.clear();
                self.expression.clear();
            }
            ColumnEdit::Cast { .. } => {
                self.cast_field.clear();
                self.cast_to = None;
            }
        }
    }

    pub fn add(&mut self, ui: &mut egui::Ui) -> Option<Result<ColumnEdit>> {
        ui.label("Column name");
        ui.text_edit_singleline(&mut self.name);
        egui::ComboBox::from_id_salt("new_column_type")
            .selected_text(match self.kind {
                ColumnKind::Text => "Text",
                ColumnKind::Number => "Number",
                ColumnKind::Boolean => "Boolean",
                ColumnKind::Duration => "Duration",
                ColumnKind::Datetime => "Datetime",
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.kind, ColumnKind::Text, "Text");
                ui.selectable_value(&mut self.kind, ColumnKind::Number, "Number");
                ui.selectable_value(&mut self.kind, ColumnKind::Boolean, "Boolean");
                ui.selectable_value(&mut self.kind, ColumnKind::Datetime, "Datetime");
            });
        ui.weak("New cells start empty.");
        ui.add_enabled(
            !self.name.trim().is_empty(),
            egui::Button::new("Add column"),
        )
        .clicked()
        .then(|| {
            Ok(ColumnEdit::Add {
                name: self.name.trim().into(),
                kind: self.kind,
            })
        })
    }

    pub fn calculate(&mut self, ui: &mut egui::Ui, idle: bool) -> Option<(String, String)> {
        ui.label("Output column name");
        ui.text_edit_singleline(&mut self.calculation_name);
        ui.label("Expression");
        ui.add(
            egui::TextEdit::multiline(&mut self.expression)
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .code_editor()
                .hint_text("col('PM2.5') - mean(col('PM2.5'))"),
        );
        ui.collapsing("Expression syntax", |ui| {
            ui.label("Use column names or col('column name'), numbers, true or false, and 'quoted text'.");
            ui.label("Arithmetic: + - * / % **. Comparisons: == != < <= > >=. Boolean: & | ~.");
            ui.label("Text compares exactly and case-sensitively: col('filter type') == 'PTFE'.");
            ui.label("Math: abs, sqrt, exp, ln, log10, floor, ceil, round, sin, cos, tan.");
            ui.label("Choice: if(condition, value_if_true, value_if_false). Both values must be numbers, or both true/false. A missing condition gives a missing result.");
            ui.label("Blanks: is_missing(x) is true where x is missing, e.g. if(is_missing(x), y, x).");
            ui.label("Durations: days(n), hours(n), minutes(n), seconds(n). timestamp - col('start') is a duration; timestamp + hours(2) a datetime; elapsed / hours(1) a number of hours.");
            ui.label("Table statistics: mean, sum, min, max, count. They use the rows remaining at this step.");
        });
        ui.add_enabled(
            idle && !self.calculation_name.trim().is_empty() && !self.expression.trim().is_empty(),
            egui::Button::new("Calculate column"),
        )
        .clicked()
        .then(|| {
            (
                self.calculation_name.trim().into(),
                self.expression.trim().into(),
            )
        })
    }

    pub fn cast(
        &mut self,
        ui: &mut egui::Ui,
        options: &[(String, &[ColumnCast])],
    ) -> Option<ColumnEdit> {
        if options.is_empty() {
            ui.weak("No text, numeric or duration columns are available to cast.");
            return None;
        }
        if !options.iter().any(|(name, _)| name == &self.cast_field) {
            self.cast_field.clear();
        }
        ui.label("Column to cast");
        if column_picker(
            ui,
            "cast_column",
            &mut self.cast_field,
            options.iter().map(|(name, _)| name),
        ) {
            self.cast_to = None;
        }
        let available: &[ColumnCast] = options
            .iter()
            .find_map(|(name, to)| (name == &self.cast_field).then_some(*to))
            .unwrap_or_default();
        if self.cast_to.is_some_and(|to| !available.contains(&to)) {
            self.cast_to = None;
        }
        ui.label("Cast to");
        ui.add_enabled_ui(!available.is_empty(), |ui| {
            egui::ComboBox::from_id_salt("cast_to")
                .selected_text(self.cast_to.map_or("Choose datatype", ColumnCast::label))
                .show_ui(ui, |ui| {
                    for &to in available {
                        ui.selectable_value(&mut self.cast_to, Some(to), to.label());
                    }
                });
        });
        match self.cast_to {
            Some(ColumnCast::Number) => ui.weak(
                "Text that cannot be parsed as a finite number becomes missing. Durations \
                 become numbers of hours.",
            ),
            Some(ColumnCast::Duration) => ui.weak(
                "Numbers are read as hours. Text such as 2:30:00, 1d 02:00:00 or 90m is read \
                 as written; other text becomes missing.",
            ),
            Some(ColumnCast::Boolean) => ui.weak(
                "Text true, yes, y, t, on or 1 becomes true, and false, no, n, f, off or 0 \
                 false; other text becomes missing. Numbers are false when zero.",
            ),
            Some(ColumnCast::Text) => {
                ui.weak("Durations become text such as 0d 02:30:00; true/false as true or false.")
            }
            Some(ColumnCast::Datetime) => ui.weak(
                "Text such as 2026-05-12 12:00:12 is read on the table's clock; text that is \
                 not a datetime becomes missing.",
            ),
            _ => ui.weak(""),
        };
        let apply = ui.add_enabled(self.cast_to.is_some(), egui::Button::new("Cast values"));
        self.cast_to
            .filter(|_| apply.clicked())
            .map(|to| ColumnEdit::Cast {
                target: self.cast_field.clone(),
                to,
            })
    }

    pub fn map(
        &mut self,
        ui: &mut egui::Ui,
        revision: &Revision,
        settings: &TableSettings,
        fields: &[String],
    ) -> Option<Result<ColumnEdit>> {
        let mapping = &mut self.mapping;
        ui.label("Column to update");
        column_picker(
            ui,
            "map_target",
            &mut mapping.target,
            fields
                .iter()
                .filter(|field| !is_reserved_metadata_name(field)),
        );
        let mut remove = None;
        for (index, rule) in mapping.rules.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                if index > 0 {
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut rule.or, false, "AND");
                        ui.selectable_value(&mut rule.or, true, "OR");
                        if ui.small_button("Remove").clicked() {
                            remove = Some(index);
                        }
                    });
                }
                column_picker(ui, "map_column", &mut rule.field, fields);
                egui::ComboBox::from_id_salt("map_operator")
                    .selected_text(rule.operator.label())
                    .show_ui(ui, |ui| {
                        for operator in Operator::ALL {
                            ui.selectable_value(&mut rule.operator, operator, operator.label());
                        }
                    });
                match rule.operator {
                    Operator::Missing | Operator::Present => {}
                    Operator::In => {
                        ui.add(
                            egui::TextEdit::multiline(&mut rule.input)
                                .desired_rows(2)
                                .hint_text("One value per line"),
                        );
                    }
                    _ => {
                        ui.add(
                            egui::TextEdit::singleline(&mut rule.input)
                                .hint_text("Value or pattern"),
                        );
                    }
                }
                ui.separator();
            });
        }
        if let Some(index) = remove {
            mapping.rules.remove(index);
        }
        if ui.button("Add condition").clicked() {
            mapping.rules.push(Rule::default());
        }
        ui.label("If true, set value");
        ui.add(egui::TextEdit::singleline(&mut mapping.when_true).hint_text("Blank sets missing"));
        ui.checkbox(&mut mapping.set_otherwise, "Set a value if false");
        if mapping.set_otherwise {
            ui.add(
                egui::TextEdit::singleline(&mut mapping.otherwise).hint_text("Blank sets missing"),
            );
        }
        ui.add_enabled(
            fields.contains(&mapping.target) && !is_reserved_metadata_name(&mapping.target),
            egui::Button::new("Map values"),
        )
        .clicked()
        .then(|| mapping.edit(revision, settings, fields))
    }
}

#[derive(Deserialize, Serialize)]
struct Mapping {
    target: String,
    rules: Vec<Rule>,
    when_true: String,
    set_otherwise: bool,
    otherwise: String,
}

impl Default for Mapping {
    fn default() -> Self {
        Self {
            target: String::new(),
            rules: vec![Rule::default()],
            when_true: String::new(),
            set_otherwise: false,
            otherwise: String::new(),
        }
    }
}

impl Mapping {
    fn edit(
        &self,
        revision: &Revision,
        settings: &TableSettings,
        fields: &[String],
    ) -> Result<ColumnEdit> {
        let kind = table_field_kind(revision, settings, &self.target)?;
        let replacement = |input: &str| {
            if input.trim().is_empty() {
                Ok(Value::Missing)
            } else {
                parse_table_literal(kind, input)
            }
        };
        let rules = self
            .rules
            .iter()
            .map(|rule| {
                ensure!(
                    fields.contains(&rule.field),
                    "Select a column for every condition"
                );
                let kind = table_field_kind(revision, settings, &rule.field)?;
                Ok(MapRule {
                    field: rule.field.clone(),
                    condition: rule.operator.parse(kind, &rule.input)?,
                    or: rule.or,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(ColumnEdit::Map {
            target: self.target.clone(),
            when_true: replacement(&self.when_true)?,
            otherwise: self
                .set_otherwise
                .then(|| replacement(&self.otherwise))
                .transpose()?,
            rules,
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Rule {
    field: String,
    operator: Operator,
    input: String,
    or: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Operator {
    #[default]
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Regex,
    Missing,
    Present,
}

impl Operator {
    const ALL: [Self; 10] = [
        Self::Eq,
        Self::Ne,
        Self::Lt,
        Self::Le,
        Self::Gt,
        Self::Ge,
        Self::In,
        Self::Regex,
        Self::Missing,
        Self::Present,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::In => "Is in list",
            Self::Regex => "Matches regex",
            Self::Missing => "Is missing",
            Self::Present => "Is not missing",
        }
    }

    fn parse(self, kind: FieldKind, input: &str) -> Result<Condition> {
        let value = || parse_table_literal(kind, input);
        Ok(match self {
            Self::Eq => Condition::Eq(value()?),
            Self::Ne => Condition::Ne(value()?),
            Self::Lt => Condition::Lt(value()?),
            Self::Le => Condition::Le(value()?),
            Self::Gt => Condition::Gt(value()?),
            Self::Ge => Condition::Ge(value()?),
            Self::In => {
                let values = input
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(|line| parse_table_literal(kind, line))
                    .collect::<Result<Vec<_>>>()?;
                ensure!(!values.is_empty(), "Enter at least one list value");
                Condition::In(values)
            }
            Self::Regex => {
                regex::Regex::new(input).context("Invalid regular expression")?;
                Condition::Regex(input.into())
            }
            Self::Missing => Condition::IsMissing,
            Self::Present => Condition::IsPresent,
        })
    }
}
