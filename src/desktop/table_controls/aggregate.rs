use super::{column_picker, heading};
use crate::{
    dataset::FieldKind,
    desktop::linked_columns::{Pick, Picks},
    table_view::{
        Aggregation, CalendarComponent, CalendarGrouping, CompletenessScreen, EventRule, Statistic,
        TimeBasis, TimeBin, TimeUnit, WINDOW_START,
    },
};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// What standard errors and confidence intervals take for granted.
const INDEPENDENT_READINGS: &str =
    "Assumes each group's readings are independent. Readings close in time from one monitor \
     are not, nor are several days from the same monitor or household, nor several monitors in \
     one household. Aggregate to the independent unit first, usually the household (in a trial, \
     the unit that was randomised), and take se or ci of those means.";

#[derive(Deserialize, Serialize)]
#[serde(default)]
pub(super) struct AggregateControls {
    groups: BTreeSet<String>,
    values: BTreeSet<String>,
    statistics: BTreeSet<Statistic>,
    time_enabled: bool,
    time_field: String,
    amount: u32,
    unit: TimeUnit,
    calendar: BTreeSet<CalendarComponent>,
    screen_enabled: bool,
    empty_windows: bool,
    minimum_percent: u8,
    screening_amount: u32,
    screening_unit: TimeUnit,
    confidence: u8,
    events_enabled: bool,
    event_column: String,
    event_level: String,
    event_gap: u32,
    event_minimum: u32,
    threshold: String,
}

impl Default for AggregateControls {
    fn default() -> Self {
        Self {
            groups: BTreeSet::new(),
            values: BTreeSet::new(),
            statistics: BTreeSet::from([Statistic::Mean]),
            time_enabled: false,
            time_field: String::new(),
            amount: 1,
            unit: TimeUnit::Hour,
            calendar: BTreeSet::new(),
            screen_enabled: false,
            empty_windows: false,
            minimum_percent: 100,
            screening_amount: 1,
            screening_unit: TimeUnit::Hour,
            confidence: Aggregation::DEFAULT_CONFIDENCE,
            events_enabled: false,
            event_column: String::new(),
            event_level: String::new(),
            event_gap: 30,
            event_minimum: 0,
            threshold: String::new(),
        }
    }
}

impl AggregateControls {
    pub(super) fn from_specification(spec: &Aggregation) -> Self {
        let mut controls = Self {
            groups: spec.group_by.iter().cloned().collect(),
            values: spec.values.iter().cloned().collect(),
            statistics: spec.statistics.iter().copied().collect(),
            confidence: spec.confidence,
            empty_windows: spec.empty_windows,
            ..Self::default()
        };
        if let Some(time) = &spec.time {
            controls.time_enabled = true;
            controls.time_field.clone_from(&time.field);
            controls.amount = time.amount;
            controls.unit = time.unit;
        }
        if let Some(calendar) = &spec.calendar {
            controls.calendar = calendar.components.iter().copied().collect();
            controls.time_field.clone_from(&calendar.field);
        }
        if let Some(threshold) = spec.threshold {
            controls.threshold = threshold.to_string();
        }
        if let Some(rule) = &spec.events {
            controls.events_enabled = true;
            controls.event_column.clone_from(&rule.column);
            controls.event_level = rule.level.to_string();
            controls.event_gap = rule.gap_minutes;
            controls.event_minimum = rule.minimum_minutes;
            controls.time_field.clone_from(&rule.time);
        }
        if let Some(screen) = &spec.completeness {
            controls.screen_enabled = true;
            controls.minimum_percent = screen.minimum_percent;
            controls.screening_amount = screen.interval.amount;
            controls.screening_unit = screen.interval.unit;
            controls.time_field.clone_from(&screen.interval.field);
        }
        controls
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        picks: &mut Picks<'_>,
        (fields, kinds): (&[String], &[FieldKind]),
        idle: bool,
        can_screen: bool,
        time_basis: TimeBasis,
    ) -> Option<Aggregation> {
        let numeric: Vec<_> = fields
            .iter()
            .zip(kinds)
            .filter_map(|(field, kind)| {
                matches!(
                    kind,
                    FieldKind::Number | FieldKind::Record | FieldKind::Duration
                )
                .then_some(field)
            })
            .collect();
        let timestamps: Vec<_> = fields
            .iter()
            .zip(kinds)
            .filter_map(|(field, kind)| (*kind == FieldKind::Timestamp).then_some(field))
            .collect();
        // Time bins also take durations, such as elapsed; calendar parts and
        // screening need datetimes.
        let time_columns: Vec<_> = fields
            .iter()
            .zip(kinds)
            .filter_map(|(field, kind)| {
                matches!(kind, FieldKind::Timestamp | FieldKind::Duration).then_some(field)
            })
            .collect();
        let span = fields
            .iter()
            .zip(kinds)
            .any(|(field, kind)| field == &self.time_field && *kind == FieldKind::Duration);
        self.groups.retain(|field| fields.contains(field));
        self.values.retain(|field| numeric.contains(&field));

        ui.label("Group by");
        column_checks(
            ui,
            picks,
            "Group by",
            &fields.iter().collect::<Vec<_>>(),
            &FieldKind::ALL,
            &mut self.groups,
        );
        ui.label("Value columns");
        column_checks(
            ui,
            picks,
            "Value columns",
            &numeric,
            &[FieldKind::Number, FieldKind::Record, FieldKind::Duration],
            &mut self.values,
        );
        ui.label("Statistics");
        ui.horizontal_wrapped(|ui| {
            // The interval's two ends are one choice.
            for stat in Statistic::ALL
                .into_iter()
                .filter(|stat| *stat != Statistic::CiHigh)
            {
                let mut selected = self.statistics.contains(&stat);
                let label = if stat == Statistic::CiLow {
                    "ci"
                } else {
                    stat.name()
                };
                let mut response = ui.checkbox(&mut selected, label);
                response = match stat {
                    Statistic::Q1 | Statistic::Q3 => response.on_hover_text(
                        "First or third quartile, interpolated linearly between readings as \
                         NumPy's percentile does by default. With the median they give a \
                         median line its interquartile band",
                    ),
                    Statistic::Std => response.on_hover_text("Sample standard deviation (n − 1)"),
                    Statistic::Se => response.on_hover_text(format!(
                        "Standard error of the mean: std / √n.\n\n{INDEPENDENT_READINGS}"
                    )),
                    Statistic::CiLow => response.on_hover_text(format!(
                        "Confidence interval for the mean, from Student's t with n − 1 degrees \
                         of freedom: two columns, such as pm25_ci95_low and pm25_ci95_high.\n\n\
                         {INDEPENDENT_READINGS}"
                    )),
                    Statistic::TwMean => response.on_hover_text(
                        "Time-weighted mean: each reading counts for the time until its \
                         monitor's next one, up to twice the monitor's usual interval, so \
                         readings logged more often, or during a burst, do not count more",
                    ),
                    Statistic::TimeAbove => response.on_hover_text(
                        "How long the readings were above the threshold, with each reading \
                         standing for time as in twmean; a duration",
                    ),
                    Statistic::PctAbove => response.on_hover_text(
                        "The share of the time the readings were above the threshold, in \
                         percent, with each reading standing for time as in twmean",
                    ),
                    Statistic::Completeness => response.on_hover_text(
                        "The share of expected readings present, in percent: each monitor is \
                         expected to read at its cadence from its first reading to its last. \
                         Group by identifier (and source columns such as folder tags), with \
                         or without time bins",
                    ),
                    _ => response,
                };
                if response.changed() {
                    let both = [stat, Statistic::CiHigh];
                    let stats = if stat == Statistic::CiLow {
                        &both[..]
                    } else {
                        &both[..1]
                    };
                    for stat in stats {
                        if selected {
                            self.statistics.insert(*stat);
                        } else {
                            self.statistics.remove(stat);
                        }
                    }
                }
            }
        });
        let needs_threshold = self.statistics.contains(&Statistic::TimeAbove)
            || self.statistics.contains(&Statistic::PctAbove);
        let threshold = self
            .threshold
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|t| t.is_finite());
        if needs_threshold {
            ui.horizontal(|ui| {
                ui.label("Threshold");
                ui.add(
                    egui::TextEdit::singleline(&mut self.threshold)
                        .desired_width(70.0)
                        .hint_text("15"),
                );
            })
            .response
            .on_hover_text("time_above and pct_above count readings above this level");
        }
        if self.statistics.contains(&Statistic::CiLow) {
            ui.horizontal(|ui| {
                ui.label("Confidence level");
                ui.add(
                    egui::DragValue::new(&mut self.confidence)
                        .range(50..=99)
                        .suffix(" %"),
                );
            });
        }

        ui.add_enabled(
            !timestamps.is_empty(),
            egui::Checkbox::new(&mut self.events_enabled, "Events"),
        )
        .on_hover_text(
            "One row per event, such as each time PM2.5 rose above a level, with the \
             statistics of the readings during it, in place of time windows",
        );
        let events = (self.events_enabled && !timestamps.is_empty()).then(|| {
            self.time_enabled = false;
            self.calendar.clear();
            self.screen_enabled = false;
            ui.label("When");
            let event_columns = numeric.iter().copied().filter(|field| {
                fields
                    .iter()
                    .zip(kinds)
                    .any(|(name, kind)| name == *field && *kind != FieldKind::Duration)
            });
            column_picker(ui, "event_column", &mut self.event_column, event_columns);
            ui.horizontal(|ui| {
                ui.label("rises above");
                ui.add(
                    egui::TextEdit::singleline(&mut self.event_level)
                        .desired_width(70.0)
                        .hint_text("100"),
                );
            });
            ui.horizontal(|ui| {
                ui.label("after");
                ui.add(egui::DragValue::new(&mut self.event_gap).suffix(" min"));
            })
            .response
            .on_hover_text(
                "How long readings must stay at or below the level before a rise starts a new \
                 event. A rise sooner continues the event before it.",
            );
            ui.weak("at or below it");
            ui.horizontal(|ui| {
                ui.label("lasting at least");
                ui.add(egui::DragValue::new(&mut self.event_minimum).suffix(" min"));
            });
            if !timestamps.contains(&&self.time_field) {
                self.time_field = timestamps
                    .iter()
                    .find(|field| field.as_str() == "timestamp")
                    .or(timestamps.first())
                    .map(|field| field.to_string())
                    .unwrap_or_default();
            }
            ui.label("Time column");
            column_picker(
                ui,
                "event_time",
                &mut self.time_field,
                timestamps.iter().copied(),
            );
            ui.weak(
                "Each source's readings are searched for events on their own. Group by adds \
                 columns to each event's row; the statistics are of the readings from its \
                 start to its end.",
            );
            self.event_level
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|level| level.is_finite() && !self.event_column.is_empty())
                .map(|level| EventRule {
                    column: self.event_column.clone(),
                    level,
                    gap_minutes: self.event_gap,
                    minimum_minutes: self.event_minimum,
                    time: self.time_field.clone(),
                })
        });
        let has_time = !time_columns.is_empty() && !self.events_enabled;
        if span {
            self.calendar.clear();
            self.screen_enabled = false;
        }
        ui.add_enabled(
            has_time,
            egui::Checkbox::new(&mut self.time_enabled, "Time bins"),
        );
        ui.add_enabled_ui(has_time && !span, |ui| {
            ui.label("Calendar parts");
            let caption = if self.calendar.is_empty() {
                "Choose calendar parts".to_owned()
            } else {
                format!("{} selected", self.calendar.len())
            };
            egui::ComboBox::from_id_salt("aggregate_calendar")
                .selected_text(caption)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    for component in CalendarComponent::ALL {
                        let mut selected = self.calendar.contains(&component);
                        if ui.checkbox(&mut selected, component.label()).changed() {
                            if selected {
                                self.calendar.insert(component);
                            } else {
                                self.calendar.remove(&component);
                            }
                        }
                    }
                });
        });

        if !can_screen {
            self.screen_enabled = false;
        }
        let screening = ui.add_enabled(
            can_screen && has_time && !span,
            egui::Checkbox::new(&mut self.screen_enabled, "Screen incomplete windows"),
        ).on_hover_text("Requires measurement rows and a timestamp. Each selected value column must meet the minimum in each monitor window.");
        if screening.changed() && self.screen_enabled {
            self.screening_unit = if self.calendar.contains(&CalendarComponent::SecondOfMinute) {
                TimeUnit::Second
            } else if self.calendar.contains(&CalendarComponent::MinuteOfHour) {
                TimeUnit::Minute
            } else if self.calendar.contains(&CalendarComponent::HourOfDay)
                || self.calendar.is_empty()
            {
                TimeUnit::Hour
            } else {
                TimeUnit::Day
            };
        }

        let temporal = self.time_enabled || !self.calendar.is_empty() || self.screen_enabled;
        if temporal && has_time {
            if !time_columns.contains(&&self.time_field) {
                self.time_field = time_columns
                    .iter()
                    .find(|field| field.as_str() == WINDOW_START)
                    .or(timestamps.first())
                    .copied()
                    .unwrap_or(time_columns[0])
                    .clone();
            }
            ui.label("Time column");
            column_picker(
                ui,
                "aggregate_time",
                &mut self.time_field,
                time_columns.iter().copied(),
            );
            if span {
                ui.weak("Bins of a duration count from zero. Calendar parts and screening need a datetime.");
            }
        }

        let time = (self.time_enabled && has_time).then(|| {
            ui.label("Bin width");
            interval_picker(ui, "aggregate_unit", &mut self.amount, &mut self.unit);
            ui.checkbox(&mut self.empty_windows, "Show empty windows")
                .on_hover_text(
                    "Windows with no readings between a group's first and last, \
                     with counts and sums of zero",
                );
            TimeBin {
                field: self.time_field.clone(),
                amount: self.amount,
                unit: self.unit,
            }
        });
        let calendar = (!self.calendar.is_empty() && has_time).then(|| CalendarGrouping {
            field: self.time_field.clone(),
            components: self.calendar.iter().copied().collect(),
        });
        let completeness = (self.screen_enabled && has_time).then(|| {
            ui.label("Minimum completeness");
            ui.add(
                egui::DragValue::new(&mut self.minimum_percent)
                    .range(0..=100)
                    .suffix("%"),
            );
            let interval = time.clone().unwrap_or_else(|| {
                ui.label("Completeness interval");
                interval_picker(
                    ui,
                    "screening_unit",
                    &mut self.screening_amount,
                    &mut self.screening_unit,
                );
                TimeBin {
                    field: self.time_field.clone(),
                    amount: self.screening_amount,
                    unit: self.screening_unit,
                }
            });
            CompletenessScreen {
                interval,
                minimum_percent: self.minimum_percent,
            }
        });
        let available_time = !temporal || has_time;
        let events_ready = (!self.events_enabled || matches!(events, Some(Some(_))))
            && (!needs_threshold || threshold.is_some());
        ui.add_enabled(
            idle && !self.values.is_empty()
                && !self.statistics.is_empty()
                && available_time
                && events_ready,
            egui::Button::new("Apply aggregation"),
        )
        .clicked()
        .then(|| Aggregation {
            confidence: self.confidence,
            time_basis,
            group_by: fields
                .iter()
                .filter(|field| self.groups.contains(*field))
                .cloned()
                .collect(),
            values: fields
                .iter()
                .filter(|field| self.values.contains(*field))
                .cloned()
                .collect(),
            statistics: self.statistics.iter().copied().collect(),
            time,
            calendar,
            completeness,
            events: events.flatten().map(Box::new),
            threshold: threshold.filter(|_| needs_threshold),
            empty_windows: self.empty_windows,
        })
    }
}

fn interval_picker(ui: &mut egui::Ui, id: &str, amount: &mut u32, unit: &mut TimeUnit) {
    ui.horizontal(|ui| {
        ui.add(egui::DragValue::new(amount).range(1..=u32::MAX));
        egui::ComboBox::from_id_salt(id)
            .selected_text(unit.label())
            .show_ui(ui, |ui| {
                for option in TimeUnit::ALL {
                    ui.selectable_value(unit, option, option.label());
                }
            });
    });
}

fn column_checks(
    ui: &mut egui::Ui,
    picks: &mut Picks<'_>,
    input: &str,
    fields: &[&String],
    accepts: &[FieldKind],
    selection: &mut BTreeSet<String>,
) {
    selection.extend(picks.arrived(input, fields));
    let caption = if selection.is_empty() {
        "Choose columns".to_owned()
    } else {
        format!("{} selected", selection.len())
    };
    let any = !fields.is_empty() || picks.elsewhere();
    ui.add_enabled_ui(any, |ui| {
        egui::ComboBox::from_id_salt(("aggregate", input))
            .selected_text(caption)
            .height(240.0)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                // Those chosen from elsewhere stay in sight, to untick.
                let mut own = false;
                for &field in fields {
                    if picks.elsewhere() {
                        if !selection.contains(field) || picks.lists(field) {
                            continue;
                        }
                        own = true;
                    }
                    let mut selected = selection.contains(field);
                    let response =
                        ui.push_id(field, |ui| ui.checkbox(&mut selected, heading(field)));
                    if response.inner.changed() {
                        if selected {
                            selection.insert(field.clone());
                        } else {
                            selection.remove(field);
                        }
                    }
                }
                if own {
                    ui.separator();
                }
                let search = match picks.elsewhere() {
                    true => super::super::column_search(ui, ("aggregate", input)),
                    false => String::new(),
                };
                let ticked = |name: &str| selection.contains(name);
                match picks.list(ui, input, &search, accepts, ticked) {
                    Some(Pick::Add(name)) => {
                        selection.insert(name);
                    }
                    Some(Pick::Remove(name)) => {
                        selection.remove(&name);
                    }
                    None => {}
                }
            });
    });
}
