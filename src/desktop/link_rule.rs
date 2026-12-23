//! The form for how two datasets match: the columns compared, and what to
//! do when a row matches several. A view's **Link dataset** and a project's
//! links share it.
use super::table_controls::column_picker;
use crate::{
    dataset::{FieldKind, Value},
    linked::{LinkCounts, LinkPair, LinkRule, Linkable, Several},
    projects::ProjectLink,
    query::display_view_value,
    records::ReadCancellation,
    table_view::{heading, TimeUnit},
};
use anyhow::{Context, Result};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

/// What **Link dataset** offers to start from.
#[derive(Default)]
pub(super) struct LinkOffers {
    /// The other datasets open: their names and files.
    pub(super) open: Vec<(String, PathBuf)>,
    /// The project's links of the dataset shown: what to call each, the
    /// other dataset's file, and the rule from this dataset's side.
    pub(super) links: Vec<(String, PathBuf, ProjectLink)>,
}

/// What the form calls the two sides, and whether it has the width for a
/// pair of columns in one line.
pub(super) struct Sides<'a> {
    pub(super) here: &'a str,
    pub(super) there: &'a str,
    pub(super) wide: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct RuleForm {
    /// The view saved in the other dataset; empty for its whole table.
    pub(super) view: String,
    pairs: Vec<PairForm>,
    several: SeveralForm,
    /// The column that decides which match is first or last.
    by: String,
    /// Whether each of the other dataset's rows may match only one row.
    pub(super) once: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
struct PairForm {
    other: String,
    rule: LinkRule,
    column: String,
    /// How far apart the two may be; empty for any distance.
    within: String,
    unit: TimeUnit,
}

impl Default for PairForm {
    fn default() -> Self {
        Self {
            other: String::new(),
            rule: LinkRule::Equal,
            column: String::new(),
            within: String::new(),
            unit: TimeUnit::Day,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum SeveralForm {
    #[default]
    Stop,
    First,
    Last,
    Summarise,
}

impl SeveralForm {
    const ALL: [Self; 4] = [Self::Stop, Self::First, Self::Last, Self::Summarise];

    fn label(self) -> &'static str {
        match self {
            Self::Stop => "Don't link; tell me",
            Self::First => "Take the first by",
            Self::Last => "Take the last by",
            Self::Summarise => "Summarise them",
        }
    }
}

/// Work done in the background for `made_for`, until something else is
/// wanted.
pub(super) struct Task<K, T> {
    pub(super) made_for: K,
    cancel: Arc<ReadCancellation>,
    state: TaskState<T>,
}

enum TaskState<T> {
    Pending(mpsc::Receiver<Result<T>>),
    Done(Result<T, String>),
}

impl<K, T> Drop for Task<K, T> {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl<K, T: Send + 'static> Task<K, T> {
    pub(super) fn start(made_for: K, work: impl FnOnce() -> Result<T> + Send + 'static) -> Self {
        let cancel = Arc::new(ReadCancellation::default());
        let (send, receive) = mpsc::channel();
        let token = Arc::clone(&cancel);
        std::thread::spawn(move || {
            let _ = send.send(token.run(work));
        });
        Self {
            made_for,
            cancel,
            state: TaskState::Pending(receive),
        }
    }

    /// The result, or a spinner saying `doing` until there is one.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, doing: &str) -> Option<&Result<T, String>> {
        if let TaskState::Pending(receive) = &self.state {
            let result = match receive.try_recv() {
                Ok(result) => result.map_err(|error| format!("{error:#}")),
                Err(mpsc::TryRecvError::Disconnected) => Err("It stopped.".into()),
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(doing);
                    });
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(100));
                    return None;
                }
            };
            self.state = TaskState::Done(result);
        }
        match &self.state {
            TaskState::Done(result) => Some(result),
            TaskState::Pending(_) => None,
        }
    }
}

impl<K, T> Task<K, T> {
    /// Work that could not start.
    pub(super) fn failed_with(made_for: K, error: String) -> Self {
        Self {
            made_for,
            cancel: Arc::new(ReadCancellation::default()),
            state: TaskState::Done(Err(error)),
        }
    }
}

impl RuleForm {
    /// The form filled in with a project's link, for a table with `columns`.
    pub(super) fn of(link: &ProjectLink, columns: &[(String, FieldKind)]) -> Self {
        let pairs = link
            .pairs
            .iter()
            .map(|pair| {
                let mut form = PairForm {
                    other: pair.other.clone(),
                    rule: pair.rule,
                    column: pair.column.clone(),
                    ..PairForm::default()
                };
                if let Some(within) = pair.within {
                    let time = kind_of(columns, &pair.column).is_some_and(is_time);
                    let (amount, unit) = if time {
                        in_units(within)
                    } else {
                        (within, form.unit)
                    };
                    form.within = amount.to_string();
                    form.unit = unit;
                }
                form
            })
            .collect();
        let (several, by) = match &link.several {
            Several::Stop => (SeveralForm::Stop, ""),
            Several::First { by } => (SeveralForm::First, by.as_str()),
            Several::Last { by } => (SeveralForm::Last, by.as_str()),
            Several::Summarise => (SeveralForm::Summarise, ""),
        };
        Self {
            view: link.view.clone().unwrap_or_default(),
            pairs,
            several,
            by: by.to_owned(),
            once: link.once,
        }
    }

    /// An empty form for the same table.
    pub(super) fn cleared(&self) -> Self {
        Self {
            view: self.view.clone(),
            ..Self::default()
        }
    }

    pub(super) fn view(&self) -> Option<String> {
        (!self.view.is_empty()).then(|| self.view.clone())
    }

    pub(super) fn summarises(&self) -> bool {
        self.several == SeveralForm::Summarise
    }

    /// Whether every choice is made.
    pub(super) fn is_ready(&self) -> bool {
        !self.pairs.is_empty()
            && self
                .pairs
                .iter()
                .all(|pair| !pair.other.is_empty() && !pair.column.is_empty())
            && (!matches!(self.several, SeveralForm::First | SeveralForm::Last)
                || !self.by.is_empty())
    }

    /// The other dataset's table to match. Returns whether it changed.
    pub(super) fn choose_view(&mut self, ui: &mut egui::Ui, label: &str, other: &Linkable) -> bool {
        ui.label(label);
        let whole = "(all its data)";
        let chosen = self.view.clone();
        egui::ComboBox::from_id_salt("link_view")
            .selected_text(if chosen.is_empty() { whole } else { &chosen })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.view, String::new(), whole);
                for view in &other.views {
                    ui.selectable_value(&mut self.view, view.clone(), view);
                }
            })
            .response
            .on_hover_text("All its data, or the table of a view saved in it");
        self.view != chosen
    }

    /// The pairs and what several matches do. `columns` are the table's
    /// whose rows are matched.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sides: &Sides<'_>,
        columns: &[(String, FieldKind)],
        other: &Linkable,
    ) {
        let kind_there = |name: &str| kind_of(&other.columns, name);
        let kind_here = |name: &str| kind_of(columns, name);
        // Columns another view or dataset had are not offered any more.
        for pair in &mut self.pairs {
            if kind_there(&pair.other).is_none() {
                pair.other.clear();
            }
            if kind_here(&pair.column).is_none() {
                pair.column.clear();
            }
        }
        if self.pairs.is_empty() {
            self.pairs.push(PairForm::default());
        }

        ui.separator();
        ui.strong("Match rows where");
        let mut removed = None;
        let several_pairs = self.pairs.len() > 1;
        for (index, pair) in self.pairs.iter_mut().enumerate() {
            let body = |ui: &mut egui::Ui| {
                if index > 0 {
                    ui.weak("and");
                }
                ui.label(sides.there);
                let names = other.columns.iter().map(|(name, _)| name);
                if column_picker(ui, "other", &mut pair.other, names)
                    && pair.column.is_empty()
                    && kind_here(&pair.other).is_some()
                {
                    // A column of the same name is the likely match.
                    pair.column.clone_from(&pair.other);
                }
                egui::ComboBox::from_id_salt("rule")
                    .selected_text(pair.rule.label())
                    .show_ui(ui, |ui| {
                        for rule in LinkRule::ALL {
                            ui.selectable_value(&mut pair.rule, rule, rule.label());
                        }
                    });
                ui.label(sides.here);
                column_picker(
                    ui,
                    "here",
                    &mut pair.column,
                    columns.iter().map(|(name, _)| name),
                );
                if pair.rule != LinkRule::Equal {
                    ui.horizontal(|ui| {
                        ui.label("within");
                        ui.add(
                            egui::TextEdit::singleline(&mut pair.within)
                                .desired_width(50.0)
                                .hint_text("any"),
                        )
                        .on_hover_text("How far apart they may be; empty for any distance");
                        if kind_here(&pair.column).is_some_and(is_time) {
                            egui::ComboBox::from_id_salt("unit")
                                .selected_text(pair.unit.label().to_lowercase())
                                .width(80.0)
                                .show_ui(ui, |ui| {
                                    for unit in TimeUnit::ALL {
                                        let label = unit.label().to_lowercase();
                                        ui.selectable_value(&mut pair.unit, unit, label);
                                    }
                                });
                        }
                    });
                }
                if several_pairs && ui.small_button("Remove").clicked() {
                    removed = Some(index);
                }
            };
            ui.push_id(("link_pair", index), |ui| {
                if sides.wide {
                    ui.horizontal(body);
                } else {
                    ui.vertical(body);
                }
            });
        }
        if let Some(index) = removed {
            self.pairs.remove(index);
        }
        if ui.button("Add columns to match").clicked() {
            self.pairs.push(PairForm::default());
        }

        ui.separator();
        ui.strong("If a row matches several");
        egui::ComboBox::from_id_salt("link_several")
            .selected_text(self.several.label())
            .show_ui(ui, |ui| {
                for several in SeveralForm::ALL {
                    ui.selectable_value(&mut self.several, several, several.label());
                }
            });
        if matches!(self.several, SeveralForm::First | SeveralForm::Last) {
            if kind_there(&self.by).is_none() {
                self.by.clear();
            }
            let names = other.columns.iter().map(|(name, _)| name);
            column_picker(ui, "link_by", &mut self.by, names);
        }
        ui.checkbox(&mut self.once, "Use each of its rows only once")
            .on_hover_text(
                "Don't link while two rows match the same row of the other dataset, such as two \
                 monitors taking the same visit; tell me which",
            );
    }

    pub(super) fn pairs(&self, columns: &[(String, FieldKind)]) -> Result<Vec<LinkPair>> {
        self.pairs
            .iter()
            .map(|pair| {
                let typed = pair.within.trim();
                let within = if pair.rule == LinkRule::Equal || typed.is_empty() {
                    None
                } else {
                    let amount: f64 = typed
                        .parse()
                        .with_context(|| format!("Read {typed:?} as a number"))?;
                    let time = kind_of(columns, &pair.column).is_some_and(is_time);
                    let unit = if time {
                        pair.unit.milliseconds() as f64
                    } else {
                        1.0
                    };
                    Some(amount * unit)
                };
                Ok(LinkPair {
                    column: pair.column.clone(),
                    other: pair.other.clone(),
                    rule: pair.rule,
                    within,
                })
            })
            .collect()
    }

    pub(super) fn several(&self) -> Several {
        match self.several {
            SeveralForm::Stop => Several::Stop,
            SeveralForm::First => Several::First {
                by: self.by.clone(),
            },
            SeveralForm::Last => Several::Last {
                by: self.by.clone(),
            },
            SeveralForm::Summarise => Several::Summarise,
        }
    }
}

/// Milliseconds in the largest unit that makes them a whole number.
fn in_units(milliseconds: f64) -> (f64, TimeUnit) {
    let unit = TimeUnit::ALL
        .into_iter()
        .rev()
        .find(|unit| milliseconds % unit.milliseconds() as f64 == 0.0)
        .filter(|_| milliseconds > 0.0)
        .unwrap_or(TimeUnit::Second);
    (milliseconds / unit.milliseconds() as f64, unit)
}

pub(super) fn kind_of(columns: &[(String, FieldKind)], name: &str) -> Option<FieldKind> {
    columns
        .iter()
        .find(|(column, _)| column == name)
        .map(|&(_, kind)| kind)
}

fn is_time(kind: FieldKind) -> bool {
    matches!(kind, FieldKind::Timestamp | FieldKind::Duration)
}

/// `survey: 120 of 130 rows match`, or `120 of 130 rows of monitors match`
/// with the name of the dataset whose rows are matched, where there is one.
pub(super) fn counted(counts: &LinkCounts, of: Option<&str>) -> String {
    let mut text = match of {
        Some(of) => format!("{} of {} rows of {of} match", counts.matched, counts.rows),
        None => format!(
            "{}: {} of {} rows match",
            counts.source, counts.matched, counts.rows
        ),
    };
    if counts.unmatched > 0 {
        text += &format!(", {} without a match", counts.unmatched);
    }
    let rows = |count: usize| if count == 1 { "row" } else { "rows" };
    let mut used = Vec::new();
    if counts.shared > 0 {
        used.push(format!("{} more than once", counts.shared));
    }
    if counts.unused > 0 {
        used.push(format!("{} never", counts.unused));
    }
    if !used.is_empty() {
        text += &format!(
            ". Of the {} {} of {}, it uses {}",
            counts.other_rows,
            rows(counts.other_rows),
            counts.source,
            used.join(" and ")
        );
    }
    text
}

/// Some of the matches, side by side.
fn show_pairs(ui: &mut egui::Ui, counts: &LinkCounts) {
    let apart = counts.pairs.iter().any(|pair| pair.apart.is_some());
    let title = if apart {
        "Matched rows, furthest apart first"
    } else {
        "Matched rows"
    };
    egui::CollapsingHeader::new(title)
        .id_salt("matched_pairs")
        .show(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt("matched_pairs")
                .max_height(240.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    egui::Grid::new("matched_pairs")
                        .striped(true)
                        .spacing([14.0, 4.0])
                        .show(ui, |ui| {
                            for (here, _) in &counts.columns {
                                ui.strong(heading(here));
                            }
                            for (_, there) in &counts.columns {
                                ui.strong(format!("{}: {}", counts.source, heading(there)));
                            }
                            if apart {
                                ui.strong("Apart");
                            }
                            ui.end_row();
                            for pair in counts.pairs.iter() {
                                for value in pair.here.iter().chain(&pair.there) {
                                    ui.label(display_view_value(value.clone()));
                                }
                                if let Some(apart) = &pair.apart {
                                    ui.label(apart_in_words(apart));
                                }
                                ui.end_row();
                            }
                        });
                });
        });
}

/// `0d 00:18:00 later`: where the other dataset's value is from the row's.
fn apart_in_words(apart: &Value) -> String {
    match *apart {
        Value::Duration(0) => "same time".into(),
        Value::Duration(time) => format!(
            "{} {}",
            display_view_value(Value::Duration(time.abs())),
            if time > 0 { "later" } else { "earlier" }
        ),
        Value::Number(number) => format!("{number:+}"),
        _ => String::new(),
    }
}

pub(super) fn show_counts(ui: &mut egui::Ui, counts: &LinkCounts, of: Option<&str>) {
    ui.label(format!("{}.", counted(counts, of)));
    if !counts.unmatched_examples.is_empty() {
        ui.weak(format!(
            "Without a match: {}",
            counts.unmatched_examples.join("; ")
        ));
    }
    if !counts.shared_examples.is_empty() {
        ui.weak(format!(
            "Used more than once: {}",
            counts.shared_examples.join("; ")
        ));
    }
    if !counts.unused_examples.is_empty() {
        ui.weak(format!("Never used: {}", counts.unused_examples.join("; ")));
    }
    if counts.utc && counts.has_datetimes() {
        ui.weak("Datetimes here are in UTC.");
    }
    if !counts.pairs.is_empty() {
        show_pairs(ui, counts);
    }
    if counts.once && counts.shared > 0 {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!(
                "The link does not apply while rows of {} are used more than once. Match by \
                 another column too, or within a shorter distance.",
                counts.source
            ),
        );
    }
    if counts.several > 0 {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!(
                "Rows that match several: {}, such as {}. Match by another column too, or choose what \
                 to do if a row matches several.",
                counts.several,
                counts.several_examples.join("; ")
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_projects_link_fills_the_form_and_reads_back() {
        let columns = [
            ("home".to_owned(), FieldKind::Text),
            ("time".to_owned(), FieldKind::Timestamp),
            ("dose".to_owned(), FieldKind::Number),
        ];
        let pair = |column: &str, rule, within| LinkPair {
            column: column.into(),
            other: format!("their {column}"),
            rule,
            within,
        };
        let link = ProjectLink {
            from: "a".into(),
            to: "b".into(),
            view: Some("Daily".into()),
            pairs: vec![
                pair("home", LinkRule::Equal, None),
                pair("time", LinkRule::Nearest, Some(3.0 * 86_400_000.0)),
                pair("dose", LinkRule::AtOrAfter, Some(0.5)),
            ],
            several: Several::Last { by: "when".into() },
            once: true,
        };
        let form = RuleForm::of(&link, &columns);
        assert!(form.is_ready());
        assert_eq!(
            (form.pairs[1].within.as_str(), form.pairs[1].unit),
            ("3", TimeUnit::Day)
        );
        assert_eq!(form.pairs(&columns).unwrap(), link.pairs);
        assert_eq!(
            (form.view(), form.several(), form.once),
            (link.view, link.several, link.once)
        );
        assert!(!form.cleared().is_ready());
    }
}
