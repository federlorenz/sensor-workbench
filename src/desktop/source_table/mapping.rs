use super::{parse_source_literal, Desktop, Field, SourceCell, TagKind};
use anyhow::{ensure, Context, Result};
use eframe::egui;
use regex::Regex;
use sensor_workbench::{
    dataset::SourceEdit,
    model::{Source, IDENTIFIER, SENSOR},
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Join {
    And,
    Or,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operator {
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    In,
    Regex,
    Missing,
    Present,
}

impl Operator {
    const ALL: [Self; 10] = [
        Self::Eq,
        Self::Ne,
        Self::Gt,
        Self::Ge,
        Self::Lt,
        Self::Le,
        Self::In,
        Self::Regex,
        Self::Missing,
        Self::Present,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::In => "Is in list",
            Self::Regex => "Matches regex",
            Self::Missing => "Is missing",
            Self::Present => "Is not missing",
        }
    }
}

struct Rule {
    join: Join,
    field: Option<Field>,
    operator: Operator,
    value: String,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            join: Join::And,
            field: None,
            operator: Operator::Eq,
            value: String::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Otherwise {
    Keep,
    Set,
}

pub(super) struct Mapping {
    target: Option<Field>,
    rules: Vec<Rule>,
    true_value: String,
    false_value: String,
    otherwise: Otherwise,
    error: Option<String>,
}

impl Default for Mapping {
    fn default() -> Self {
        Self {
            target: None,
            rules: vec![Rule::default()],
            true_value: String::new(),
            false_value: String::new(),
            otherwise: Otherwise::Keep,
            error: None,
        }
    }
}

struct Predicate<'a> {
    field: &'a Field,
    operator: Operator,
    values: Vec<SourceCell>,
    regex: Option<Regex>,
}

impl Predicate<'_> {
    fn matches(&self, source: &Source) -> bool {
        match (self.operator, self.field.value(source)) {
            (Operator::Missing, value) => value.is_none(),
            (Operator::Present, value) => value.is_some(),
            (_, None) => false,
            // A typed value that can't be read differs from every value but
            // compares with none.
            (op, Some(SourceCell::Unreadable(..))) if op != Operator::Regex => op == Operator::Ne,
            (op, Some(value)) => match op {
                Operator::Eq => value == self.values[0],
                Operator::Ne => value != self.values[0],
                Operator::Gt => value > self.values[0],
                Operator::Ge => value >= self.values[0],
                Operator::Lt => value < self.values[0],
                Operator::Le => value <= self.values[0],
                Operator::In => self.values.contains(&value),
                // Searches the displayed text of the cell; anchor with ^ and $ to match it whole.
                Operator::Regex => self
                    .regex
                    .as_ref()
                    .is_some_and(|regex| regex.is_match(&value.label())),
                Operator::Missing | Operator::Present => unreachable!(),
            },
        }
    }
}

impl Mapping {
    fn compile(&self, fields: &[Field]) -> Result<Vec<Vec<Predicate<'_>>>> {
        let mut groups = vec![Vec::new()];
        for (index, rule) in self.rules.iter().enumerate() {
            let predicate = (|| {
                let field = rule
                    .field
                    .as_ref()
                    .filter(|field| fields.contains(field))
                    .context("Choose a column")?;
                let regex = (rule.operator == Operator::Regex)
                    .then(|| {
                        ensure!(!rule.value.is_empty(), "Enter a regular expression");
                        Regex::new(&rule.value).context("Invalid regular expression")
                    })
                    .transpose()?;
                let values = match rule.operator {
                    Operator::Missing | Operator::Present | Operator::Regex => Vec::new(),
                    Operator::In => {
                        let values: Vec<_> = rule
                            .value
                            .lines()
                            .filter(|line| !line.trim().is_empty())
                            .map(|line| parse_source_literal(field, line))
                            .collect::<Result<_>>()?;
                        ensure!(!values.is_empty(), "Enter at least one list value");
                        values
                    }
                    _ => vec![parse_source_literal(field, &rule.value)?],
                };
                Ok::<_, anyhow::Error>(Predicate {
                    field,
                    operator: rule.operator,
                    values,
                    regex,
                })
            })()
            .with_context(|| format!("Condition {}", index + 1))?;
            if index > 0 && rule.join == Join::Or {
                groups.push(Vec::new());
            }
            groups.last_mut().unwrap().push(predicate);
        }
        Ok(groups)
    }

    fn value_for<'a>(&'a self, groups: &[Vec<Predicate<'_>>], source: &Source) -> Option<&'a str> {
        if groups
            .iter()
            .any(|group| group.iter().all(|predicate| predicate.matches(source)))
        {
            Some(&self.true_value)
        } else if self.otherwise == Otherwise::Set {
            Some(&self.false_value)
        } else {
            None
        }
    }

    fn show(&mut self, ui: &mut egui::Ui, tags: &[Field], fields: &[Field]) -> bool {
        if tags.is_empty() {
            ui.label("Add a metadata column first.");
            return false;
        }
        ui.label("Column to update");
        column_picker(ui, "map_target", &mut self.target, tags);
        ui.separator();
        ui.strong("Conditions");
        if self.rules.len() > 2 {
            ui.weak("AND takes precedence over OR.");
        }
        let can_remove = self.rules.len() > 1;
        let mut remove = None;
        for (index, rule) in self.rules.iter_mut().enumerate() {
            ui.push_id(index, |ui| {
                ui.horizontal(|ui| {
                    if index > 0 {
                        ui.selectable_value(&mut rule.join, Join::And, "AND");
                        ui.selectable_value(&mut rule.join, Join::Or, "OR");
                    }
                    if can_remove && ui.small_button("Remove").clicked() {
                        remove = Some(index);
                    }
                });
                column_picker(ui, "map_field", &mut rule.field, fields);
                egui::ComboBox::from_id_salt("map_operator")
                    .selected_text(rule.operator.label())
                    .show_ui(ui, |ui| {
                        for operator in Operator::ALL {
                            ui.selectable_value(&mut rule.operator, operator, operator.label());
                        }
                    });
                match rule.operator {
                    Operator::Missing | Operator::Present => {}
                    Operator::Regex => {
                        ui.add(
                            egui::TextEdit::singleline(&mut rule.value)
                                .hint_text("Regular expression")
                                .desired_width(ui.available_width()),
                        )
                        .on_hover_text(
                            "True when the column's text matches anywhere. \
                             Use ^ and $ to match the whole value, and (?i) to ignore case.",
                        );
                    }
                    Operator::In => {
                        ui.add(
                            egui::TextEdit::multiline(&mut rule.value)
                                .desired_rows(2)
                                .desired_width(ui.available_width())
                                .hint_text("One value per line"),
                        );
                    }
                    _ => {
                        let hint = match rule.field {
                            Some(Field::Rows) => "Whole row count",
                            Some(Field::Length) => "Duration in seconds",
                            Some(Field::Start | Field::End) => "UTC date and time",
                            Some(Field::Tag(_, TagKind::Number)) => "Number, such as 12.5",
                            Some(Field::Tag(_, TagKind::Datetime)) => "UTC date and time",
                            _ => "Value",
                        };
                        ui.add(egui::TextEdit::singleline(&mut rule.value).hint_text(hint));
                    }
                }
                ui.separator();
            });
        }
        if let Some(index) = remove {
            self.rules.remove(index);
        }
        if ui.button("Add condition").clicked() {
            self.rules.push(Rule::default());
        }
        ui.separator();
        ui.label("If true");
        ui.add(egui::TextEdit::singleline(&mut self.true_value).hint_text("Value (blank clears)"));
        ui.label("If false");
        egui::ComboBox::from_id_salt("map_otherwise")
            .selected_text(if self.otherwise == Otherwise::Keep {
                "Leave unchanged"
            } else {
                "Set value"
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.otherwise, Otherwise::Keep, "Leave unchanged");
                ui.selectable_value(&mut self.otherwise, Otherwise::Set, "Set value");
            });
        if self.otherwise == Otherwise::Set {
            ui.add(
                egui::TextEdit::singleline(&mut self.false_value).hint_text("Value (blank clears)"),
            );
        }
        ui.weak("Applies to all sources in the dataset.");
        let apply = ui
            .add_enabled(self.target.is_some(), egui::Button::new("Apply mapping"))
            .clicked();
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        apply
    }
}

fn column_picker(ui: &mut egui::Ui, id: &str, selected: &mut Option<Field>, fields: &[Field]) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected.as_ref().map_or("Choose column", Field::name))
        .show_ui(ui, |ui| {
            for field in fields {
                ui.selectable_value(selected, Some(field.clone()), field.name());
            }
        });
}

impl Desktop {
    pub(in crate::desktop) fn map_column_sidebar(&mut self, ui: &mut egui::Ui) {
        let Some(revision) = self.revision.clone().filter(|_| self.document.is_some()) else {
            return;
        };
        let kinds = revision.metadata_kinds();
        let tags: Vec<_> = revision
            .sources
            .iter()
            .flat_map(|source| source.tags.keys())
            .filter(|name| !matches!(name.as_str(), IDENTIFIER | SENSOR))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|name| Field::Tag(name.clone(), TagKind::of(&kinds, name)))
            .collect();
        let fields: Vec<_> = [
            Field::Identifier,
            Field::Sensor,
            Field::Rows,
            Field::Start,
            Field::End,
            Field::Length,
        ]
        .into_iter()
        .chain(tags.iter().cloned())
        .collect();
        let mut mapping = std::mem::take(&mut self.source_table.mapping);
        let apply = egui::ScrollArea::vertical()
            .id_salt("source_mapping")
            .show(ui, |ui| mapping.show(ui, &tags, &fields))
            .inner;
        if apply {
            let result = (|| {
                let target = mapping
                    .target
                    .as_ref()
                    .filter(|target| tags.contains(target))
                    .context("Choose a metadata column to update")?;
                let groups = mapping.compile(&fields)?;
                let name = target.name();
                let assignments: Vec<_> = revision
                    .sources
                    .iter()
                    .filter_map(|source| {
                        let value = mapping.value_for(&groups, source)?;
                        let current = source.tags.get(name).map_or("", String::as_str);
                        (value != current).then_some((source.key.as_str(), value))
                    })
                    .collect();
                if assignments.is_empty() {
                    self.status = "No source values changed.".into();
                    self.error = false;
                } else {
                    self.apply_source_edit(SourceEdit::MapTag {
                        name,
                        assignments: &assignments,
                    })?;
                    self.status = format!(
                        "Updated {} sources. Save dataset to keep the changes.",
                        assignments.len()
                    );
                }
                Ok::<_, anyhow::Error>(())
            })();
            mapping.error = result.err().map(|error| format!("{error:#}"));
        }
        self.source_table.mapping = mapping;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_conditions_and_assignments_use_the_original_source_values() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let config =
            sensor_workbench::model::Config::load(std::path::Path::new("demo/schemas.toml"))?;
        let revision = sensor_workbench::ingest::scan(
            std::path::Path::new("demo/logs"),
            temp.path(),
            &config,
        )?;
        let fields = [
            Field::Rows,
            Field::Sensor,
            Field::Tag("site".into(), TagKind::Text),
            Field::Tag("room".into(), TagKind::Text),
        ];
        let mut mapping = Mapping {
            rules: vec![
                Rule {
                    field: Some(fields[0].clone()),
                    operator: Operator::Lt,
                    value: "100".into(),
                    ..Rule::default()
                },
                Rule {
                    join: Join::Or,
                    field: Some(fields[1].clone()),
                    operator: Operator::In,
                    value: "particle-monitor\nother".into(),
                },
                Rule {
                    field: Some(fields[2].clone()),
                    operator: Operator::Eq,
                    value: "site-a".into(),
                    ..Rule::default()
                },
                Rule {
                    field: Some(fields[3].clone()),
                    operator: Operator::Present,
                    ..Rule::default()
                },
            ],
            true_value: "included".into(),
            ..Mapping::default()
        };
        let groups = mapping.compile(&fields)?;
        assert_eq!(groups.len(), 2);
        assert_eq!(
            revision
                .sources
                .iter()
                .filter(|source| mapping.value_for(&groups, source).is_some())
                .count(),
            2
        );
        let mut missing = revision.sources[0].clone();
        missing.tags.insert("room".into(), String::new());
        assert!(!groups[1][2].matches(&missing));
        assert!(Predicate {
            field: &fields[3],
            operator: Operator::Missing,
            values: vec![],
            regex: None,
        }
        .matches(&missing));

        mapping.otherwise = Otherwise::Set;
        mapping.false_value = "excluded".into();
        let groups = mapping.compile(&fields)?;
        let assignments: Vec<_> = revision
            .sources
            .iter()
            .map(|source| {
                (
                    source.key.as_str(),
                    mapping.value_for(&groups, source).unwrap(),
                )
            })
            .collect();
        let updated = sensor_workbench::dataset::edit_sources(
            temp.path(),
            &revision,
            SourceEdit::MapTag {
                name: "site",
                assignments: &assignments,
            },
        )?;
        let path = temp.path().join("mapped.swb");
        let document =
            sensor_workbench::model::Document::new(temp.path().into(), updated.id.clone());
        sensor_workbench::project::save(&path, &document, &updated)?;
        let saved = sensor_workbench::Dataset::open(&path)?;
        assert_eq!(
            saved
                .revision()
                .sources
                .iter()
                .filter(|source| source.tags["site"] == "included")
                .count(),
            2
        );
        assert_eq!(
            saved
                .revision()
                .sources
                .iter()
                .filter(|source| source.tags["site"] == "excluded")
                .count(),
            2
        );

        mapping.rules[0].value = "invalid".into();
        assert!(mapping.compile(&fields).is_err());
        Ok(())
    }

    #[test]
    fn regex_conditions_search_cell_text_and_reject_invalid_patterns() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let config =
            sensor_workbench::model::Config::load(std::path::Path::new("demo/schemas.toml"))?;
        let revision = sensor_workbench::ingest::scan(
            std::path::Path::new("demo/logs"),
            temp.path(),
            &config,
        )?;
        let fields = [
            Field::Tag("site".into(), TagKind::Text),
            Field::Tag("room".into(), TagKind::Text),
        ];
        let count = |field: &Field, pattern: &str| -> Result<usize> {
            let mapping = Mapping {
                rules: vec![Rule {
                    field: Some(field.clone()),
                    operator: Operator::Regex,
                    value: pattern.into(),
                    ..Rule::default()
                }],
                ..Mapping::default()
            };
            let groups = mapping.compile(&fields)?;
            Ok(revision
                .sources
                .iter()
                .filter(|source| mapping.value_for(&groups, source).is_some())
                .count())
        };
        // The demo has three site-a sources, one of them in a walk folder
        // rather than a room, and one site-b source.
        assert_eq!(count(&fields[0], "site-a")?, 3);
        assert_eq!(count(&fields[0], "-a$")?, 3);
        assert_eq!(count(&fields[0], "^site-[ab]$")?, 4);
        assert_eq!(count(&fields[0], "^a")?, 0);
        assert_eq!(count(&fields[0], "(?i)SITE-B")?, 1);
        assert_eq!(count(&fields[1], "^room-\\d+$")?, 3);
        assert!(count(&fields[0], "(unclosed").is_err());
        assert!(count(&fields[0], "").is_err());

        // A missing value never matches, even for a pattern that matches the empty string.
        let mut source = revision.sources[0].clone();
        source.tags.insert("room".into(), String::new());
        let predicate = Predicate {
            field: &fields[1],
            operator: Operator::Regex,
            values: vec![],
            regex: Some(Regex::new("")?),
        };
        assert!(!predicate.matches(&source));
        Ok(())
    }
}
