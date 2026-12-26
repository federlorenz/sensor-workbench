//! Saved operations for a table view. The history contains settings, never records.
use crate::dataset::{Condition, FieldKind, Value};
use crate::linked::shared::Kept;
use crate::plot_view::{PlotEdit, PlotSettings};
use crate::render::SeriesColors;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::BTreeMap;

/// A filter: the rows whose value in `field` meets `condition` are kept.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct OwnedFilter {
    /// The column tested.
    pub field: String,
    pub condition: Condition,
}

impl OwnedFilter {
    /// The filter in words, with its values if they are few: `fuel is wood
    /// or LPG`.
    pub fn label(&self) -> String {
        let shown = |value: &Value| crate::query::display_view_cell(&self.field, value.clone());
        let listed = |values: Vec<&Value>| {
            // The first two of many: one more takes no longer to say.
            let told = if values.len() > 3 { 2 } else { 3 };
            let mut parts: Vec<_> = values.iter().take(told).map(|value| shown(value)).collect();
            if values.len() > told {
                parts.push(format!("{} more", values.len() - told));
            }
            match parts.is_empty() {
                true => format!("none of the values of {}", self.field),
                false => format!("{} is {}", self.field, parts.join(" or ")),
            }
        };
        let compared =
            |sign: &str, value: &Value| format!("{} {sign} {}", self.field, shown(value));
        match &self.condition {
            Condition::Eq(value) => format!("{} is {}", self.field, shown(value)),
            Condition::Ne(value) => format!("{} is not {}", self.field, shown(value)),
            Condition::Lt(value) => compared("<", value),
            Condition::Le(value) => compared("≤", value),
            Condition::Gt(value) => compared(">", value),
            Condition::Ge(value) => compared("≥", value),
            Condition::IsMissing => format!("{} is missing", self.field),
            Condition::IsPresent => format!("{} is not missing", self.field),
            Condition::In(values) => listed(values.iter().collect()),
            Condition::SelectedCategories(values) => listed(values.iter().collect()),
            Condition::Categories { hidden } => {
                format!("{} without {} of its values", self.field, hidden.len())
            }
            Condition::Regex(pattern) => format!("{} matches {pattern}", self.field),
            Condition::Range {
                min,
                max,
                include_missing,
                time_only,
            } => {
                let mut text = self.field.clone();
                let bound = |value: &Value| {
                    let whole = shown(value);
                    match whole.split_once(' ') {
                        Some((_, time)) if *time_only => time.to_owned(),
                        _ => whole,
                    }
                };
                if let Some(min) = min {
                    text += &format!(" from {}", bound(min));
                }
                if let Some(max) = max {
                    text += &format!(" to {}", bound(max));
                }
                if *include_missing && (min.is_some() || max.is_some()) {
                    text += ", or missing";
                }
                text
            }
            Condition::Negated(condition) => {
                let positive = Self {
                    field: self.field.clone(),
                    condition: (**condition).clone(),
                };
                format!("not ({})", positive.label())
            }
        }
    }
}

/// A colour on a table column: on every cell, or only on the cells that meet
/// a condition. Highlights change how the table looks, never what it holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ColumnHighlight {
    /// The column coloured.
    pub field: String,
    /// The colour, as red, green and blue from 0 to 255.
    pub color: [u8; 3],
    /// The cells to colour; None for the whole column.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<Condition>,
}

impl ColumnHighlight {
    /// Whether it colours the cell holding `value`. A whole-column
    /// highlight colours every cell; a rule only the cells meeting it,
    /// matched as the table shows them.
    pub fn colors(&self, value: &Value, regex: Option<&regex::Regex>) -> bool {
        self.condition
            .as_ref()
            .is_none_or(|condition| condition.matches(value, regex))
    }

    /// The regular expression a rule matches text with, if it has one.
    pub fn regex(&self) -> Option<regex::Regex> {
        match self.condition.as_ref().map(Condition::base) {
            Some(Condition::Regex(pattern)) => regex::Regex::new(pattern).ok(),
            _ => None,
        }
    }
}

/// Rows in the order of one column's values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Sort {
    /// The column sorted by.
    pub field: String,
    /// Largest or latest first.
    pub descending: bool,
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ColumnKind {
    #[default]
    Text,
    Number,
    Boolean,
    /// A length of time, from a calculation such as `timestamp - col('start')`.
    Duration,
    /// A date and time, from a calculation such as `timestamp + hours(2)`.
    Datetime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ColumnCast {
    Text,
    Number,
    /// Numbers of hours to durations.
    Duration,
    /// Text such as `2026-05-12 12:00:12` to datetimes, on the table's clock.
    Datetime,
    /// Text such as `true`, `no` or `1`, and numbers (zero is false), to
    /// true/false.
    Boolean,
}

impl ColumnCast {
    /// The datatypes a column of `kind` can be cast to.
    pub fn for_source(kind: FieldKind) -> &'static [Self] {
        match kind {
            FieldKind::Number => &[Self::Text, Self::Duration, Self::Boolean],
            FieldKind::Text => &[Self::Number, Self::Datetime, Self::Duration, Self::Boolean],
            FieldKind::Duration => &[Self::Number, Self::Text],
            FieldKind::Boolean => &[Self::Text, Self::Number],
            _ => &[],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Number => "Number",
            Self::Duration => "Duration",
            Self::Datetime => "Datetime",
            Self::Boolean => "True/false",
        }
    }

    pub(crate) fn kind(self) -> FieldKind {
        match self {
            Self::Text => FieldKind::Text,
            Self::Number => FieldKind::Number,
            Self::Duration => FieldKind::Duration,
            Self::Datetime => FieldKind::Timestamp,
            Self::Boolean => FieldKind::Boolean,
        }
    }
}

/// One condition of a Map step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct MapRule {
    /// The column tested.
    pub field: String,
    pub condition: Condition,
    /// Join this rule to the ones before it with OR rather than AND. Rules
    /// joined by AND are grouped first, so `a AND b OR c` is `(a AND b) OR c`.
    pub or: bool,
}

/// A step that makes a new column, or changes a column's values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub enum ColumnEdit {
    /// A new, empty column, to fill with Map steps.
    Add {
        /// The new column's name, unlike any other column's.
        name: String,
        kind: ColumnKind,
    },
    /// Set a column's value where conditions hold, such as `period` to
    /// `evening` where the hour is from 17 to 22.
    Map {
        /// The column set, which must exist (see Add); its type must suit
        /// the values.
        target: String,
        /// The conditions, at least one.
        rules: Vec<MapRule>,
        /// The value where the conditions hold.
        when_true: Value,
        /// The value elsewhere; null leaves other rows as they are.
        otherwise: Option<Value>,
    },
    /// Change a column's type in place, such as text to numbers.
    Cast {
        /// The column changed.
        target: String,
        to: ColumnCast,
    },
    /// A new column worked out from an expression over the other columns,
    /// row by row; see "Calculated column expressions".
    Calculate {
        /// The new column's name, unlike any other column's.
        target: String,
        /// Such as `col('particle-monitor_PM2.5') / 1000` or
        /// `elapsed / hours(1)`.
        expression: String,
        /// The result's type. The app works it out again from the
        /// expression, so it only needs to be a reasonable guess.
        kind: ColumnKind,
    },
    /// A new column worked out at each row from the rows around it in
    /// time: within each source before an aggregation, within each group
    /// after one.
    Window {
        /// The new column's name, unlike any other column's.
        target: String,
        /// The column read.
        column: String,
        operation: WindowOperation,
        /// The datetime column that puts rows in time order.
        time: String,
        /// For running statistics, the window's length in milliseconds. For
        /// the others, the longest gap between readings to bridge, or 0 for
        /// any.
        #[serde(default)]
        span_ms: i64,
        /// Running statistics: centre the window on each row rather than
        /// ending it there.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        centred: bool,
        /// Previous and next: how many rows back or ahead.
        #[serde(default = "default_readings")]
        readings: u32,
    },
    /// A new column of readings from other sources at about the same time,
    /// such as an outdoor monitor's PM2.5 beside each indoor reading.
    Match {
        /// The new column's name, unlike any other column's.
        target: String,
        /// The column read from the other sources' readings.
        column: String,
        mode: MatchMode,
        /// How far from each row's time a reading may be, in milliseconds.
        tolerance_ms: i64,
        /// The datetime column whose times are matched.
        time: String,
        /// Take readings only from sources with the row's value of this
        /// column, such as the same site.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        same: Option<String>,
        /// Take readings only from sources whose column has this value.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<SourceValue>,
    },
    /// Columns brought in from a table, matching its key column to `key`.
    /// Rows whose key the table lacks get blanks. Made from a file in the
    /// app, so not offered to assistants.
    #[schemars(skip)]
    Join {
        /// The view's column matched with the table's key.
        key: String,
        table: Box<JoinTable>,
    },
    /// Columns brought in from another dataset, by a rule over any of the
    /// two's columns: see [`crate::linked`]. Made from a file in the app, so
    /// not offered to assistants.
    #[schemars(skip)]
    Link {
        link: Box<crate::linked::DatasetLink>,
    },
}

/// How a match step combines the readings it finds.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    /// The reading closest in time; the earlier of two equally close.
    #[default]
    Nearest,
    /// The mean of the readings.
    Mean,
}

impl MatchMode {
    pub const ALL: [Self; 2] = [Self::Nearest, Self::Mean];

    pub fn label(self) -> &'static str {
        match self {
            Self::Nearest => "Nearest reading",
            Self::Mean => "Mean of readings",
        }
    }
}

/// A column and a value it must have, such as `location` is `outdoor`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SourceValue {
    pub column: String,
    pub value: String,
}

/// A table joined into a view, kept whole in the step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct JoinTable {
    /// The file it was read from, for the history.
    pub file: String,
    /// The file's key column.
    pub key: String,
    /// The columns brought in, with their types.
    pub columns: Vec<JoinColumn>,
    /// Each row's key, then its values in the order of `columns`, as
    /// written in the file; empty for a blank.
    pub rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct JoinColumn {
    pub name: String,
    pub kind: ColumnKind,
}

fn default_readings() -> u32 {
    1
}

/// What a window step works out at each row.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum WindowOperation {
    /// The running mean over the `span_ms` before each reading (or around
    /// it, when centred). Median, min, max, sum, count and std are the same
    /// for their statistics.
    #[default]
    Mean,
    Median,
    Min,
    Max,
    Sum,
    Count,
    Std,
    /// The change from the previous reading.
    Difference,
    /// The change from the previous reading, per hour.
    Rate,
    /// The sum of the readings so far.
    CumulativeSum,
    /// The area under the readings so far, in value-hours, by trapezoids.
    Integral,
    /// The reading some rows back or ahead.
    Previous,
    Next,
}

impl WindowOperation {
    pub const ALL: [Self; 13] = [
        Self::Mean,
        Self::Median,
        Self::Min,
        Self::Max,
        Self::Sum,
        Self::Count,
        Self::Std,
        Self::Difference,
        Self::Rate,
        Self::CumulativeSum,
        Self::Integral,
        Self::Previous,
        Self::Next,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mean => "Running mean",
            Self::Median => "Running median",
            Self::Min => "Running minimum",
            Self::Max => "Running maximum",
            Self::Sum => "Running sum",
            Self::Count => "Running count",
            Self::Std => "Running standard deviation",
            Self::Difference => "Change from previous reading",
            Self::Rate => "Change per hour",
            Self::CumulativeSum => "Cumulative sum",
            Self::Integral => "Time integral",
            Self::Previous => "Previous reading",
            Self::Next => "Next reading",
        }
    }

    /// Whether this is a statistic over a window of time.
    pub fn is_running(self) -> bool {
        matches!(
            self,
            Self::Mean | Self::Median | Self::Min | Self::Max | Self::Sum | Self::Count | Self::Std
        )
    }
}

impl ColumnEdit {
    pub fn target(&self) -> &str {
        match self {
            Self::Add { name, .. } => name,
            Self::Map { target, .. }
            | Self::Cast { target, .. }
            | Self::Calculate { target, .. }
            | Self::Window { target, .. }
            | Self::Match { target, .. } => target,
            // A join changes no column of the view: it reads its key.
            Self::Join { key, .. } => key,
            // Nor does a link: it reads the columns it matches by, or those
            // its formula names.
            Self::Link { link } => match (link.pairs.first(), link.columns.first()) {
                (Some(pair), _) => &pair.column,
                (None, column) => column.map_or("", |column| &column.name),
            },
        }
    }

    /// Whether this step makes a new column (rather than changing one).
    pub fn adds_column(&self) -> bool {
        !self.added_columns().is_empty()
    }

    /// The columns this step makes.
    pub fn added_columns(&self) -> Vec<&str> {
        match self {
            Self::Add { .. }
            | Self::Calculate { .. }
            | Self::Window { .. }
            | Self::Match { .. } => vec![self.target()],
            Self::Join { table, .. } => table
                .columns
                .iter()
                .map(|column| column.name.as_str())
                .collect(),
            Self::Link { link } => link
                .columns
                .iter()
                .map(|column| column.name.as_str())
                .collect(),
            Self::Map { .. } | Self::Cast { .. } => Vec::new(),
        }
    }

    fn label(&self) -> String {
        let action = match self {
            Self::Add { .. } => "Add",
            Self::Map { .. } => "Map",
            Self::Calculate { .. } => "Calculate",
            Self::Cast { target, to } => return format!("Cast column {target} to {}", to.label()),
            Self::Window {
                target,
                column,
                operation,
                ..
            } => return format!("{} of {column} as {target}", operation.label()),
            Self::Match {
                target,
                column,
                mode,
                ..
            } => {
                let what = match mode {
                    MatchMode::Nearest => "Nearest",
                    MatchMode::Mean => "Mean",
                };
                return format!("{what} {column} of other sources as {target}");
            }
            Self::Link { link } => return link.label(),
            Self::Join { key, table } => {
                let what = match table.columns.as_slice() {
                    [column] => column.name.clone(),
                    columns => format!("{} columns", columns.len()),
                };
                return format!("Join {what} from {} by {key}", table.file);
            }
        };
        format!("{action} column {}", self.target())
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Statistic {
    /// Each statistic of each value column becomes a column named
    /// `<value column>_<statistic>`, such as `particle-monitor_PM2.5_mean`.
    Mean,
    Sum,
    Min,
    Max,
    Count,
    Median,
    /// The first and third quartiles, interpolated linearly between the
    /// readings either side, as NumPy's `percentile` does by default.
    Q1,
    Q3,
    Std,
    /// Standard error of the mean: std / √n.
    Se,
    /// The lower and upper ends of a confidence interval for the mean, at the
    /// aggregation's `confidence` level, from Student's t distribution.
    CiLow,
    CiHigh,
    /// The share of the readings expected in the row's window that are
    /// there, in percent: each monitor is expected to read at its cadence
    /// from its first reading to its last.
    Completeness,
    /// The mean with each reading weighted by the time it stands for: until
    /// its source's next reading, at most twice the source's usual interval.
    TwMean,
    /// How long readings were above the aggregation's threshold, with each
    /// reading standing for time as in `TwMean`.
    TimeAbove,
    /// The share of that time above the threshold, in percent.
    PctAbove,
}

impl Statistic {
    pub const ALL: [Self; 16] = [
        Self::Mean,
        Self::Sum,
        Self::Min,
        Self::Max,
        Self::Count,
        Self::Median,
        Self::Q1,
        Self::Q3,
        Self::Std,
        Self::Se,
        Self::CiLow,
        Self::CiHigh,
        Self::Completeness,
        Self::TwMean,
        Self::TimeAbove,
        Self::PctAbove,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Mean => "mean",
            Self::Sum => "sum",
            Self::Min => "min",
            Self::Max => "max",
            Self::Count => "count",
            Self::Median => "median",
            Self::Q1 => "q1",
            Self::Q3 => "q3",
            Self::Std => "std",
            Self::Se => "se",
            Self::CiLow => "ci_low",
            Self::CiHigh => "ci_high",
            Self::Completeness => "completeness",
            Self::TwMean => "twmean",
            Self::TimeAbove => "time_above",
            Self::PctAbove => "pct_above",
        }
    }

    /// Whether this statistic weights readings by the time they stand for,
    /// which needs each source's readings in time order.
    pub fn is_timed(self) -> bool {
        matches!(self, Self::TwMean | Self::TimeAbove | Self::PctAbove)
    }

    /// The kind of this statistic of values of kind `input`: statistics of
    /// durations are durations, apart from counts and completeness.
    pub(crate) fn field_kind(self, input: FieldKind) -> FieldKind {
        match self {
            Self::Count => FieldKind::Record,
            Self::Completeness | Self::PctAbove => FieldKind::Number,
            Self::TimeAbove => FieldKind::Duration,
            _ if input == FieldKind::Duration => FieldKind::Duration,
            _ => FieldKind::Number,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeUnit {
    Second,
    Minute,
    Hour,
    Day,
    Week,
}

impl TimeUnit {
    pub const ALL: [Self; 5] = [
        Self::Second,
        Self::Minute,
        Self::Hour,
        Self::Day,
        Self::Week,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Second => "Seconds",
            Self::Minute => "Minutes",
            Self::Hour => "Hours",
            Self::Day => "Days",
            Self::Week => "Weeks",
        }
    }

    pub fn milliseconds(self) -> i64 {
        match self {
            Self::Second => 1_000,
            Self::Minute => 60_000,
            Self::Hour => 3_600_000,
            Self::Day => 86_400_000,
            Self::Week => 604_800_000,
        }
    }
}

/// Time windows of a fixed length, such as 1 hour or 15 minutes, which
/// become a `window_start` column.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TimeBin {
    /// The datetime column the windows follow, usually `timestamp`.
    pub field: String,
    /// How many units long each window is.
    pub amount: u32,
    pub unit: TimeUnit,
}

impl TimeBin {
    pub(crate) fn width_ms(&self) -> i64 {
        self.unit.milliseconds() * i64::from(self.amount)
    }

    pub(crate) fn start(&self, timestamp: i64) -> Result<i64> {
        let width = self.width_ms();
        ensure!(width > 0, "Time bin width must be positive");
        // The Unix epoch falls on a Thursday. Anchor weekly bins to the preceding Monday.
        let offset = if self.unit == TimeUnit::Week {
            -3 * TimeUnit::Day.milliseconds()
        } else {
            0
        };
        timestamp
            .checked_sub(offset)
            .and_then(|shifted| shifted.checked_sub(shifted.rem_euclid(width)))
            .and_then(|start| start.checked_add(offset))
            .ok_or_else(|| anyhow::anyhow!("Timestamp is outside the supported time bin range"))
    }

    /// The start of the bin of a duration, such as the time since a source's
    /// first reading: bins count from zero, whatever the unit.
    pub(crate) fn span_start(&self, millis: i64) -> Result<i64> {
        let width = self.width_ms();
        ensure!(width > 0, "Time bin width must be positive");
        Ok(millis - millis.rem_euclid(width))
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CalendarComponent {
    Weekday,
    HourOfDay,
    MinuteOfHour,
    SecondOfMinute,
    DayOfMonth,
    MonthOfYear,
    IsoWeek,
}

impl CalendarComponent {
    pub const ALL: [Self; 7] = [
        Self::Weekday,
        Self::HourOfDay,
        Self::MinuteOfHour,
        Self::SecondOfMinute,
        Self::DayOfMonth,
        Self::MonthOfYear,
        Self::IsoWeek,
    ];

    /// The part's name as an axis title.
    pub fn axis_label(self) -> &'static str {
        match self {
            Self::Weekday => "Weekday",
            Self::HourOfDay => "Hour of day",
            Self::MinuteOfHour => "Minute of hour",
            Self::SecondOfMinute => "Second of minute",
            Self::DayOfMonth => "Day of month",
            Self::MonthOfYear => "Month",
            Self::IsoWeek => "ISO week",
        }
    }

    pub fn field(self) -> &'static str {
        match self {
            Self::Weekday => "weekday",
            Self::HourOfDay => "hour_of_day",
            Self::MinuteOfHour => "minute_of_hour",
            Self::SecondOfMinute => "second_of_minute",
            Self::DayOfMonth => "day_of_month",
            Self::MonthOfYear => "month_of_year",
            Self::IsoWeek => "iso_week",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Weekday => "Weekday (Mon = 0)",
            Self::HourOfDay => "Hour of day",
            Self::MinuteOfHour => "Minute of hour",
            Self::SecondOfMinute => "Second of minute",
            Self::DayOfMonth => "Day of month",
            Self::MonthOfYear => "Month of year",
            Self::IsoWeek => "ISO week of year",
        }
    }

    pub(crate) fn value(self, time: chrono::DateTime<chrono::Utc>) -> i64 {
        use chrono::{Datelike, Timelike};
        i64::from(match self {
            Self::Weekday => time.weekday().num_days_from_monday(),
            Self::HourOfDay => time.hour(),
            Self::MinuteOfHour => time.minute(),
            Self::SecondOfMinute => time.second(),
            Self::DayOfMonth => time.day(),
            Self::MonthOfYear => time.month(),
            Self::IsoWeek => time.iso_week().week(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CalendarGrouping {
    /// The datetime column the parts are taken from, usually `timestamp`.
    pub field: String,
    /// Each becomes a column named as the part, such as `hour_of_day` or
    /// `weekday` (Monday is 0).
    pub components: Vec<CalendarComponent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct CompletenessScreen {
    /// The windows checked, such as each day.
    pub interval: TimeBin,
    /// The share of the expected readings a window needs, in percent.
    pub minimum_percent: u8,
}

pub const WINDOW_START: &str = "window_start";
/// The columns an aggregation by events gives for each event.
pub const EVENT_START: &str = "event_start";
pub const EVENT_END: &str = "event_end";
pub const EVENT_DURATION: &str = "event_duration";

/// How an aggregation by events finds them, as the Events plot does: an
/// event starts where a reading rises above `level` after at least
/// `gap_minutes` with none above it, and ends at its last reading above the
/// level before such a quiet stretch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EventRule {
    /// The column whose readings rise above the level.
    pub column: String,
    /// The level readings rise above.
    pub level: f64,
    /// How long readings must stay at or below the level between events.
    pub gap_minutes: u32,
    /// Events shorter than this, from first to last reading above the
    /// level, are left out.
    #[serde(default)]
    pub minimum_minutes: u32,
    /// The datetime column that puts readings in time order.
    pub time: String,
}

impl Eq for EventRule {}

/// The heading a column is shown under: built-in columns by name, others as
/// they are called.
pub fn heading(field: &str) -> &str {
    match field {
        "timestamp" => "Datetime",
        "timestamp_utc" => "Datetime (UTC)",
        "length" => "Length",
        "elapsed" => "Elapsed",
        WINDOW_START => "Window start",
        EVENT_START => "Event start",
        EVENT_END => "Event end",
        EVENT_DURATION => "Event duration",
        "source" => "Source",
        crate::model::IDENTIFIER => crate::model::IDENTIFIER,
        _ => field,
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum TimeBasis {
    /// Each source's local time, as its logger recorded it.
    #[default]
    SourceLocal,
    Utc,
}

impl TimeBasis {
    fn legacy_utc() -> Self {
        Self::Utc
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SourceLocal => "Source local time",
            Self::Utc => "UTC",
        }
    }
}

/// Summaries by group and time window, by calendar part or by event. The
/// table that results has only these columns, in this order: the
/// `group_by` columns, then `window_start` with `time`, `event_start`,
/// `event_end` and `event_duration` with `events`, the calendar parts
/// (such as `hour_of_day`), and a `<value column>_<statistic>` column for
/// each value and statistic.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Aggregation {
    /// The columns whose values make the groups, such as `site`; empty for
    /// one group.
    pub group_by: Vec<String>,
    /// The numeric (or duration) columns summarised.
    pub values: Vec<String>,
    /// The statistics worked out for each value column.
    pub statistics: Vec<Statistic>,
    /// Time windows; null for one row per group (or per calendar part).
    pub time: Option<TimeBin>,
    /// Calendar parts to group by, such as hour of day across all days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarGrouping>,
    /// Leave out windows with too few of the readings expected in them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completeness: Option<CompletenessScreen>,
    /// One row per event, such as each time PM2.5 rose above a level, in
    /// place of time windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Box<EventRule>>,
    /// The level `time_above` and `pct_above` count readings above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    /// Also give the time windows with no readings, between each group's
    /// first and last: their counts and sums are zero, other statistics
    /// blank. For counting things, as submissions a day.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub empty_windows: bool,
    /// The clock the windows and calendar parts follow. Give the table's own
    /// time basis; when left out it is UTC, as in aggregations saved before
    /// this setting existed.
    #[serde(default = "TimeBasis::legacy_utc")]
    pub time_basis: TimeBasis,
    /// The confidence level of `ci_low` and `ci_high`, in percent.
    #[serde(
        default = "Aggregation::default_confidence",
        skip_serializing_if = "Aggregation::is_default_confidence"
    )]
    pub confidence: u8,
}

impl Eq for Aggregation {}

impl Aggregation {
    pub const DEFAULT_CONFIDENCE: u8 = 95;

    fn default_confidence() -> u8 {
        Self::DEFAULT_CONFIDENCE
    }

    fn is_default_confidence(level: &u8) -> bool {
        *level == Self::DEFAULT_CONFIDENCE
    }

    /// The output column of `statistic` for `field`, such as `pm25_mean`,
    /// or `pm25_ci95_low` at a 95% confidence level.
    pub fn statistic_name(&self, field: &str, statistic: Statistic) -> String {
        match statistic {
            Statistic::CiLow => format!("{field}_ci{}_low", self.confidence),
            Statistic::CiHigh => format!("{field}_ci{}_high", self.confidence),
            statistic => format!("{field}_{}", statistic.name()),
        }
    }

    pub(crate) fn statistic_fields(&self) -> impl Iterator<Item = (String, Statistic)> + '_ {
        self.values.iter().flat_map(move |field| {
            self.statistics
                .iter()
                .map(move |&statistic| (self.statistic_name(field, statistic), statistic))
        })
    }

    /// Each statistic column with the value column it summarises.
    pub(crate) fn statistic_inputs(&self) -> impl Iterator<Item = (String, &str, Statistic)> + '_ {
        self.values.iter().flat_map(move |field| {
            self.statistics.iter().map(move |&statistic| {
                (
                    self.statistic_name(field, statistic),
                    field.as_str(),
                    statistic,
                )
            })
        })
    }

    pub(crate) fn output_names(&self) -> impl Iterator<Item = String> + '_ {
        self.group_by
            .iter()
            .cloned()
            .chain(self.time.iter().map(|_| WINDOW_START.to_owned()))
            .chain(
                self.events
                    .iter()
                    .flat_map(|_| [EVENT_START, EVENT_END, EVENT_DURATION].map(str::to_owned)),
            )
            .chain(self.calendar_fields().map(str::to_owned))
            .chain(self.statistic_fields().map(|(name, _)| name))
    }

    pub(crate) fn calendar_fields(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.calendar
            .iter()
            .flat_map(|group| group.components.iter().map(|component| component.field()))
    }

    fn validate(&self) -> Result<()> {
        ensure!(!self.values.is_empty(), "Select at least one value column");
        ensure!(!self.statistics.is_empty(), "Select at least one statistic");
        if self
            .statistics
            .iter()
            .any(|statistic| matches!(statistic, Statistic::CiLow | Statistic::CiHigh))
        {
            ensure!(
                (50..=99).contains(&self.confidence),
                "The confidence level must be between 50 and 99 percent"
            );
        }
        if let Some(bin) = &self.time {
            ensure!(bin.amount > 0, "Time bin width must be positive");
        }
        if self
            .statistics
            .iter()
            .any(|statistic| matches!(statistic, Statistic::TimeAbove | Statistic::PctAbove))
        {
            ensure!(
                self.threshold.is_some_and(f64::is_finite),
                "Enter the level time_above and pct_above count readings above"
            );
        }
        if let Some(events) = &self.events {
            ensure!(
                self.time.is_none() && self.calendar.is_none(),
                "Aggregate by events or by time windows and calendar parts, not both"
            );
            ensure!(
                self.completeness.is_none() && !self.statistics.contains(&Statistic::Completeness),
                "Completeness does not apply to events"
            );
            ensure!(
                events.level.is_finite(),
                "Enter the level readings rise above to start an event"
            );
        }
        if let Some(calendar) = &self.calendar {
            ensure!(
                !calendar.components.is_empty(),
                "Select at least one calendar component"
            );
        }
        if self.statistics.contains(&Statistic::Completeness) {
            ensure!(
                self.group_by
                    .iter()
                    .any(|field| field == crate::model::IDENTIFIER),
                "The completeness statistic needs a row for each monitor: group by identifier"
            );
            ensure!(
                self.calendar.is_none(),
                "The completeness statistic does not combine with calendar parts"
            );
            ensure!(
                self.completeness.is_none(),
                "Choose either Minimum completeness or the completeness statistic"
            );
            ensure!(
                self.time
                    .as_ref()
                    .is_none_or(|bin| matches!(bin.field.as_str(), "timestamp" | "timestamp_utc")),
                "The completeness statistic bins by the readings' own time"
            );
        }
        if let Some(screen) = &self.completeness {
            ensure!(
                screen.interval.amount > 0,
                "Completeness interval must be positive"
            );
            ensure!(
                screen.minimum_percent <= 100,
                "Minimum completeness must be between 0 and 100 percent"
            );
        }
        let mut names = std::collections::BTreeSet::new();
        for name in self.output_names() {
            ensure!(
                names.insert(name.clone()),
                "Duplicate aggregation output column {name:?}"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum TableEdit {
    /// Make a new column, or change a column's values: added, mapped, cast,
    /// calculated, worked out over time, matched from other sources or
    /// joined from a table.
    ColumnValues { edit: ColumnEdit },
    /// Choose the columns the table shows, and their order.
    Columns {
        /// The columns shown, in order; null for the view's usual columns.
        fields: Option<Vec<String>>,
    },
    /// Keep only the rows that meet a condition. Filters add up: a row must
    /// meet all of them.
    AddFilter { filter: OwnedFilter },
    /// Replace the filters on one column with this condition, or remove
    /// them when it is null.
    SetFilter {
        field: String,
        condition: Option<Condition>,
    },
    /// Remove one filter.
    RemoveFilter {
        /// The filter's position among the view's filters, from 0.
        index: usize,
        /// The filter removed, recorded when the step is applied, so that a
        /// step redone after others were inserted before it removes the same
        /// filter, wherever it now is. Absent in histories saved before.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schemars(skip)]
        filter: Option<OwnedFilter>,
    },
    /// Remove every filter.
    ClearFilters,
    /// Show times in each source's local time or in UTC.
    TimeBasis { basis: TimeBasis },
    /// Summarise the table by group and time window, calendar part or
    /// event. The steps after it work on the summary's columns.
    Aggregate { specification: Aggregation },
    /// Sort the rows by a column; null for the table's usual order.
    Sort { by: Option<Sort> },
    /// Change one section of the view's plot settings, which replaces that
    /// whole section.
    Plot { edit: PlotEdit },
    /// Colour a column, or the cells of it that meet a condition.
    AddHighlight { highlight: ColumnHighlight },
    /// Remove a highlight, matched by what it is rather than where it is in
    /// the list, so a step redone after others were inserted removes the
    /// same one.
    RemoveHighlight { highlight: ColumnHighlight },
    /// Remove every highlight.
    ClearHighlights,
    /// Set the view's info text, a note shown above its table and plot that
    /// says what the view shows; an empty text removes it.
    Info { text: String },
}

impl TableEdit {
    /// Whether the step changes the table's rows or columns. Plot steps and
    /// highlights change only how the view looks, so the table is not
    /// prepared again.
    pub fn changes_table(&self) -> bool {
        !matches!(
            self,
            Self::Plot { .. }
                | Self::AddHighlight { .. }
                | Self::RemoveHighlight { .. }
                | Self::ClearHighlights
                | Self::Info { .. }
        )
    }

    /// The step's link to another dataset, if it is one.
    pub(crate) fn link(&self) -> Option<&crate::linked::DatasetLink> {
        match self {
            Self::ColumnValues {
                edit: ColumnEdit::Link { link },
            } => Some(link),
            _ => None,
        }
    }

    pub fn is_highlight(&self) -> bool {
        matches!(
            self,
            Self::AddHighlight { .. } | Self::RemoveHighlight { .. } | Self::ClearHighlights
        )
    }

    pub fn label(&self) -> String {
        match self {
            Self::ColumnValues { edit } => edit.label(),
            Self::Columns {
                fields: Some(fields),
            } => format!("Show {} columns", fields.len()),
            Self::Columns { fields: None } => "Show all columns".into(),
            Self::AddFilter { filter } => format!("Filter {}", filter.field),
            Self::SetFilter { field, condition } => {
                if condition.is_some() {
                    format!("Filter {field}")
                } else {
                    format!("Show all values for {field}")
                }
            }
            Self::RemoveFilter {
                filter: Some(filter),
                ..
            } => format!("Remove filter on {}", filter.field),
            Self::RemoveFilter { index, .. } => format!("Remove filter {}", index + 1),
            Self::ClearFilters => "Clear filters".into(),
            Self::TimeBasis { basis } => format!("Use {}", basis.label()),
            Self::Aggregate { specification } => {
                format!("Aggregate {} value columns", specification.values.len())
            }
            Self::Sort { by: Some(sort) } => format!(
                "Sort {} ({})",
                sort.field,
                if sort.descending {
                    "descending"
                } else {
                    "ascending"
                }
            ),
            Self::Sort { by: None } => "Clear sort".into(),
            Self::Plot { edit } => edit.label().into(),
            Self::AddHighlight { highlight } => match &highlight.condition {
                None => format!("Highlight {}", highlight.field),
                Some(_) => format!("Highlight cells of {}", highlight.field),
            },
            Self::RemoveHighlight { highlight } => {
                format!("Remove highlight on {}", highlight.field)
            }
            Self::ClearHighlights => "Clear highlights".into(),
            Self::Info { text } if text.trim().is_empty() => "Clear info".into(),
            Self::Info { .. } => "Set info".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableLayout {
    #[default]
    Legacy,
    Full,
    Simplified,
}

impl TableLayout {
    fn is_legacy(&self) -> bool {
        *self == Self::Legacy
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct TableSettings {
    pub layout: TableLayout,
    pub time_basis: TimeBasis,
    pub fields: Option<Vec<String>>,
    pub filters: Vec<OwnedFilter>,
    pub sort: Option<Sort>,
    pub column_edits: Vec<ColumnEdit>,
    pub(crate) filter_stages: Vec<usize>,
    pub(crate) aggregate: Option<Box<AggregateStage>>,
    /// The rows it starts from. The steps work out each row's values from
    /// the whole dataset; rows not kept are gone before an aggregation.
    pub(crate) kept: Kept,
}

#[derive(Clone, PartialEq)]
pub(crate) struct AggregateStage {
    pub(crate) input: TableSettings,
    pub(crate) specification: Aggregation,
}

impl TableSettings {
    /// These settings with one more step applied, as a view's history
    /// would apply it next.
    pub fn after(&self, edit: &TableEdit) -> Result<TableSettings> {
        let mut settings = self.clone();
        apply(&mut settings, edit)?;
        Ok(settings)
    }

    pub fn is_aggregated(&self) -> bool {
        self.aggregate.is_some()
    }

    /// Bring the columns of a link that is to join one before it in with that
    /// one's, so that rows are not repeated again. Returns whether there was
    /// one.
    fn join_repeated(&mut self, edit: &ColumnEdit) -> Result<bool> {
        let ColumnEdit::Link { link } = edit else {
            return Ok(false);
        };
        if !link.joined {
            return Ok(false);
        }
        let inputs = link.inputs();
        for made in self.column_edits.iter_mut().rev() {
            match made {
                ColumnEdit::Link { link: before } if link.joins(before) => {
                    for column in &link.columns {
                        ensure!(
                            !before.columns.iter().any(|other| other.name == column.name),
                            "The view already has a column {:?}; bring the linked one in \
                             under another name",
                            column.name
                        );
                    }
                    before.columns.extend(link.columns.iter().cloned());
                    return Ok(true);
                }
                // It would match by other values.
                made if inputs.iter().any(|input| input == made.target()) => return Ok(false),
                _ => {}
            }
        }
        Ok(false)
    }

    /// The rows the first of its tables starts from.
    pub(crate) fn rows_kept(&self) -> &Kept {
        match &self.aggregate {
            Some(stage) => stage.input.rows_kept(),
            None => &self.kept,
        }
    }

    pub(crate) fn keep_rows(&mut self, kept: Kept) {
        match &mut self.aggregate {
            Some(stage) => stage.input.keep_rows(kept),
            None => self.kept = kept,
        }
    }

    /// The latest aggregation, if the table is aggregated.
    pub fn aggregation(&self) -> Option<&Aggregation> {
        self.aggregate.as_ref().map(|stage| &stage.specification)
    }

    /// Frequency of the current window column, including a window carried
    /// forward as a grouping key by a later summary.
    pub fn aggregation_time_bin(&self) -> Option<&TimeBin> {
        let mut stage = self.aggregate.as_deref()?;
        loop {
            if let Some(bin) = &stage.specification.time {
                return Some(bin);
            }
            if !stage
                .specification
                .group_by
                .iter()
                .any(|field| field == WINDOW_START)
            {
                return None;
            }
            stage = stage.input.aggregate.as_deref()?;
        }
    }

    pub(crate) fn filter_stage(&self, index: usize) -> usize {
        self.filter_stages
            .get(index)
            .copied()
            .unwrap_or(self.column_edits.len())
    }

    fn remove_filters_for(&mut self, field: &str) {
        for index in (0..self.filters.len()).rev() {
            if self.filters[index].field == field {
                self.filters.remove(index);
                self.filter_stages.remove(index);
            }
        }
    }
}

/// The sidebar section a step is made in: a table section on the left, the
/// table time above them, or a plot section on the right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepSection {
    TableTime,
    Columns,
    AddColumn,
    MapValues,
    CalculateValues,
    CastValues,
    WindowValues,
    JoinTable,
    LinkDataset,
    MatchReadings,
    Aggregate,
    Filters,
    Sort,
    Highlights,
    Info,
    PlotGeneral,
    PlotGrouping,
    PlotAxes,
    PlotReferences,
    PlotLegend,
    PlotVisual,
    PlotCanvas,
    PlotComponents,
    PlotPanel,
    PlotStyle,
}

impl StepSection {
    /// The section each kind of step is made in.
    pub fn of(edit: &TableEdit) -> Self {
        use crate::plot_view::PlotEdit;
        match edit {
            TableEdit::TimeBasis { .. } => Self::TableTime,
            TableEdit::Columns { .. } => Self::Columns,
            TableEdit::ColumnValues { edit } => match edit {
                ColumnEdit::Add { .. } => Self::AddColumn,
                ColumnEdit::Map { .. } => Self::MapValues,
                ColumnEdit::Calculate { .. } => Self::CalculateValues,
                ColumnEdit::Cast { .. } => Self::CastValues,
                ColumnEdit::Window { .. } => Self::WindowValues,
                ColumnEdit::Join { .. } => Self::JoinTable,
                ColumnEdit::Link { .. } => Self::LinkDataset,
                ColumnEdit::Match { .. } => Self::MatchReadings,
            },
            TableEdit::AddFilter { .. }
            | TableEdit::SetFilter { .. }
            | TableEdit::RemoveFilter { .. }
            | TableEdit::ClearFilters => Self::Filters,
            TableEdit::Aggregate { .. } => Self::Aggregate,
            TableEdit::Sort { .. } => Self::Sort,
            TableEdit::AddHighlight { .. }
            | TableEdit::RemoveHighlight { .. }
            | TableEdit::ClearHighlights => Self::Highlights,
            TableEdit::Info { .. } => Self::Info,
            TableEdit::Plot { edit } => match edit {
                PlotEdit::General { .. } => Self::PlotGeneral,
                PlotEdit::Grouping { .. } => Self::PlotGrouping,
                PlotEdit::Axes { .. } => Self::PlotAxes,
                PlotEdit::References { .. } => Self::PlotReferences,
                PlotEdit::Legend { .. } => Self::PlotLegend,
                PlotEdit::Visual { .. } => Self::PlotVisual,
                PlotEdit::Canvas { .. } => Self::PlotCanvas,
                PlotEdit::Components { .. } => Self::PlotComponents,
                PlotEdit::Panel { .. } => Self::PlotPanel,
                PlotEdit::Style { .. } | PlotEdit::Look { .. } => Self::PlotStyle,
            },
        }
    }
}

/// What a view showed in its central pane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepView {
    #[default]
    Table,
    Plot,
}

/// Where a step was made: its sidebar section, and what the view showed
/// just before it was applied. Going back to the step shows them again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepContext {
    pub section: StepSection,
    pub view: StepView,
}

/// Move entries keyed by step position after one is inserted at `at`.
fn shift_after_insert<T>(map: &mut BTreeMap<usize, T>, at: usize) {
    let later = map.split_off(&at);
    map.extend(later.into_iter().map(|(index, value)| (index + 1, value)));
}

/// Drop the entry for the step removed at `at`, and move later ones down.
fn shift_after_remove<T>(map: &mut BTreeMap<usize, T>, at: usize) {
    map.remove(&at);
    let later = map.split_off(&at);
    map.extend(later.into_iter().map(|(index, value)| (index - 1, value)));
}

/// Where a step applied after undoing goes: in place of the next undone
/// step, or before it, keeping it to redo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepPlacement {
    #[default]
    Replace,
    Insert,
}

/// The links to other datasets among `edits`.
pub(crate) fn links_in(
    edits: &mut [TableEdit],
) -> impl Iterator<Item = &mut crate::linked::DatasetLink> {
    edits.iter_mut().filter_map(|edit| match edit {
        TableEdit::ColumnValues {
            edit: ColumnEdit::Link { link },
        } => Some(&mut **link),
        _ => None,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TableHistory {
    version: u32,
    #[serde(default, skip_serializing_if = "TableLayout::is_legacy")]
    layout: TableLayout,
    edits: Vec<TableEdit>,
    cursor: usize,
    // Sidebar input before each edit, separate from the replayable data operations.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    drafts: BTreeMap<usize, Box<RawValue>>,
    /// Where each step was made. Steps saved before this was recorded have
    /// none; `context` works theirs out.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    contexts: BTreeMap<usize, StepContext>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    restore_before: bool,
    /// The colours the view's plot gave its groups, which it keeps through
    /// edits and undo, as they are not part of the steps.
    #[serde(default, skip_serializing_if = "SeriesColors::is_empty")]
    series_colors: SeriesColors,
    /// The rows the view starts from, as the open project says. No step, and
    /// not saved.
    #[serde(skip)]
    kept: Kept,
}

impl Default for TableHistory {
    fn default() -> Self {
        Self::new(TableLayout::Legacy)
    }
}

impl TableHistory {
    /// The applied steps' links to other datasets.
    pub(crate) fn links(&self) -> impl Iterator<Item = &crate::linked::DatasetLink> {
        self.edits[..self.cursor].iter().filter_map(TableEdit::link)
    }

    /// Every step's link to another dataset, undone steps' included.
    pub(crate) fn links_mut(&mut self) -> impl Iterator<Item = &mut crate::linked::DatasetLink> {
        links_in(&mut self.edits)
    }

    /// The colours the view's plot gave its groups.
    pub fn series_colors(&self) -> &SeriesColors {
        &self.series_colors
    }

    /// Start the view from these rows of its dataset only.
    pub fn keep_rows(&mut self, kept: Kept) {
        self.kept = kept;
    }

    pub(crate) fn kept(&self) -> &Kept {
        &self.kept
    }

    /// Keep the colours the view's plot gave its groups.
    pub fn set_series_colors(&mut self, colors: SeriesColors) {
        self.series_colors = colors;
    }

    pub fn new(layout: TableLayout) -> Self {
        Self {
            version: 1,
            layout,
            edits: Vec::new(),
            cursor: 0,
            drafts: BTreeMap::new(),
            contexts: BTreeMap::new(),
            restore_before: false,
            series_colors: SeriesColors::default(),
            kept: Kept::default(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.version == 1 && self.cursor <= self.edits.len(),
            "Invalid or unsupported table history version or cursor"
        );
        // Steps after the cursor are checked when they are redone: one may
        // no longer fit after a step inserted before it.
        self.replay(self.cursor)?;
        Ok(())
    }

    pub fn layout(&self) -> TableLayout {
        self.layout
    }

    pub fn edits(&self) -> &[TableEdit] {
        &self.edits
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// A step checked against the applied steps, with the filter a "Remove
    /// filter" step removes recorded.
    fn checked(&self, edit: TableEdit) -> Result<TableEdit> {
        let mut settings = self.settings()?;
        let edit = match edit {
            TableEdit::RemoveFilter {
                index,
                filter: None,
            } => TableEdit::RemoveFilter {
                index,
                filter: settings.filters.get(index).cloned(),
            },
            edit => edit,
        };
        apply(&mut settings, &edit)?;
        Ok(edit)
    }

    /// Apply a step after the current one, placed as asked when undone steps
    /// follow; with none, both placements add it at the end.
    pub fn apply_step(&mut self, edit: TableEdit, placement: StepPlacement) -> Result<()> {
        match placement {
            StepPlacement::Insert => self.push(edit),
            StepPlacement::Replace if self.cursor == self.edits.len() => self.push(edit),
            StepPlacement::Replace => {
                let edit = self.checked(edit)?;
                self.edits[self.cursor] = edit;
                self.drafts.remove(&self.cursor);
                self.contexts.remove(&self.cursor);
                self.cursor += 1;
                self.restore_before = false;
                Ok(())
            }
        }
    }

    pub fn apply_step_with_draft(
        &mut self,
        edit: TableEdit,
        draft: Box<RawValue>,
        placement: StepPlacement,
    ) -> Result<()> {
        self.apply_step(edit, placement)?;
        self.drafts.insert(self.cursor - 1, draft);
        Ok(())
    }

    /// Insert a step after the current one. Steps that were undone stay after
    /// it, to be redone on top of it; `break_history` removes them.
    pub fn push(&mut self, edit: TableEdit) -> Result<()> {
        let edit = self.checked(edit)?;
        // Sidebar inputs and contexts saved with later steps move along.
        shift_after_insert(&mut self.drafts, self.cursor);
        shift_after_insert(&mut self.contexts, self.cursor);
        self.edits.insert(self.cursor, edit);
        self.cursor += 1;
        self.restore_before = false;
        Ok(())
    }

    /// Remove a step. Applied steps after it become undone, for the caller
    /// to redo with checks, as they may no longer fit without it; returns
    /// how many there are.
    pub fn remove_step(&mut self, index: usize) -> Result<usize> {
        ensure!(index < self.edits.len(), "There is no step {}", index + 1);
        self.edits.remove(index);
        shift_after_remove(&mut self.drafts, index);
        shift_after_remove(&mut self.contexts, index);
        if index >= self.cursor {
            return Ok(0);
        }
        let later = self.cursor - index - 1;
        self.cursor = index;
        self.restore_before = false;
        Ok(later)
    }

    /// Show the next step's saved sidebar inputs, as after undoing it, so
    /// that it can be changed or replaced.
    pub fn restore_next_draft(&mut self) {
        self.restore_before = self.cursor < self.edits.len();
    }

    /// Remove every step after the current one.
    pub fn break_history(&mut self) -> usize {
        let removed = self.edits.len() - self.cursor;
        self.edits.truncate(self.cursor);
        self.drafts.retain(|&index, _| index < self.cursor);
        self.contexts.retain(|&index, _| index < self.cursor);
        removed
    }

    /// Record what the view showed just before step `index` was applied.
    pub fn set_view(&mut self, index: usize, view: StepView) {
        if let Some(edit) = self.edits.get(index) {
            let section = StepSection::of(edit);
            self.contexts.insert(index, StepContext { section, view });
        }
    }

    /// Where step `index` was made. For a step saved without one, its
    /// section follows from its kind, and plot steps are taken to have been
    /// made with the plot shown, table steps with the table.
    pub fn context(&self, index: usize) -> Option<StepContext> {
        let edit = self.edits.get(index)?;
        Some(self.contexts.get(&index).copied().unwrap_or_else(|| {
            let view = match edit {
                TableEdit::Plot { .. } => StepView::Plot,
                _ => StepView::Table,
            };
            StepContext {
                section: StepSection::of(edit),
                view,
            }
        }))
    }

    /// Redo the next step as `edit`: the same step, with what depends on the
    /// dataset (a calculation's result type) worked out again.
    pub fn redo_as(&mut self, edit: TableEdit) -> Result<()> {
        ensure!(self.cursor < self.edits.len(), "There is no step to redo");
        apply(&mut self.settings()?, &edit)?;
        self.edits[self.cursor] = edit;
        self.cursor += 1;
        self.restore_before = false;
        Ok(())
    }

    pub fn push_with_draft(&mut self, edit: TableEdit, draft: Box<RawValue>) -> Result<()> {
        self.push(edit)?;
        self.drafts.insert(self.cursor - 1, draft);
        Ok(())
    }

    pub fn draft(&self, index: usize) -> Option<&RawValue> {
        self.drafts.get(&index).map(Box::as_ref)
    }

    pub fn restoring_draft_before_edit(&self) -> bool {
        self.restore_before
    }

    pub fn undo(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            self.restore_before = true;
        }
    }

    pub fn redo(&mut self) {
        if self.cursor < self.edits.len() {
            self.cursor += 1;
            self.restore_before = false;
        }
    }

    pub fn settings(&self) -> Result<TableSettings> {
        self.replay(self.cursor)
    }

    pub fn plot_settings(&self) -> PlotSettings {
        let mut plot = PlotSettings::default();
        for edit in &self.edits[..self.cursor] {
            if let TableEdit::Plot { edit } = edit {
                edit.apply(&mut plot);
            }
        }
        plot
    }

    /// The view's highlights, in the order they were added: where several
    /// colour a cell, the latest shows.
    pub fn highlights(&self) -> Vec<ColumnHighlight> {
        let mut highlights: Vec<ColumnHighlight> = Vec::new();
        for edit in &self.edits[..self.cursor] {
            match edit {
                TableEdit::AddHighlight { highlight } => highlights.push(highlight.clone()),
                TableEdit::RemoveHighlight { highlight } => {
                    if let Some(index) = highlights.iter().position(|kept| kept == highlight) {
                        highlights.remove(index);
                    }
                }
                TableEdit::ClearHighlights => highlights.clear(),
                _ => {}
            }
        }
        highlights
    }

    /// The view's info text: the latest Info step's, or empty.
    pub fn info(&self) -> &str {
        self.edits[..self.cursor]
            .iter()
            .rev()
            .find_map(|edit| match edit {
                TableEdit::Info { text } => Some(text.trim()),
                _ => None,
            })
            .unwrap_or("")
    }

    fn replay(&self, through: usize) -> Result<TableSettings> {
        let mut settings = TableSettings {
            layout: self.layout,
            kept: self.kept.clone(),
            ..TableSettings::default()
        };
        for edit in &self.edits[..through] {
            apply(&mut settings, edit)?;
        }
        Ok(settings)
    }
}

fn apply(settings: &mut TableSettings, edit: &TableEdit) -> Result<()> {
    match edit {
        TableEdit::ColumnValues { edit } => {
            let target = edit.target();
            ensure!(!target.trim().is_empty(), "Enter a column name");
            if let Some(fields) = &mut settings.fields {
                for added in edit.added_columns() {
                    if !fields.iter().any(|field| field == added) {
                        fields.push(added.into());
                    }
                }
            }
            if !settings.join_repeated(edit)? {
                settings.column_edits.push(edit.clone());
            }
        }
        TableEdit::Columns { fields } => {
            if let Some(fields) = fields {
                ensure!(
                    !fields.is_empty()
                        && fields
                            .iter()
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            == fields.len(),
                    "Select at least one column and include each column only once"
                );
            }
            settings.fields.clone_from(fields);
        }
        TableEdit::AddFilter { filter } => {
            let mut filter = filter.clone();
            filter.condition.upgrade_saved(&filter.field);
            settings.filters.push(filter);
            settings.filter_stages.push(settings.column_edits.len());
        }
        TableEdit::SetFilter { field, condition } => {
            settings.remove_filters_for(field);
            if let Some(condition) = condition {
                let mut condition = condition.clone();
                condition.upgrade_saved(field);
                settings.filters.push(OwnedFilter {
                    field: field.clone(),
                    condition,
                });
                settings.filter_stages.push(settings.column_edits.len());
            }
        }
        TableEdit::RemoveFilter { index, filter } => {
            let filter = filter.clone().map(|mut filter| {
                filter.condition.upgrade_saved(&filter.field);
                filter
            });
            let index = match &filter {
                None => {
                    ensure!(
                        *index < settings.filters.len(),
                        "Invalid table filter index"
                    );
                    *index
                }
                // The same filter, preferring the position it was at.
                Some(filter) if settings.filters.get(*index) == Some(filter) => *index,
                Some(filter) => settings
                    .filters
                    .iter()
                    .position(|applied| applied == filter)
                    .with_context(|| {
                        format!("The view has no such filter on {} to remove", filter.field)
                    })?,
            };
            settings.filters.remove(index);
            settings.filter_stages.remove(index);
        }
        TableEdit::ClearFilters => {
            settings.filters.clear();
            settings.filter_stages.clear();
        }
        TableEdit::TimeBasis { basis } => {
            ensure!(
                !settings.is_aggregated(),
                "The aggregation has a saved time basis"
            );
            settings.time_basis = *basis;
        }
        TableEdit::Aggregate { specification } => {
            specification.validate()?;
            ensure!(
                specification.completeness.is_none() || !settings.is_aggregated(),
                "Completeness screening requires a table of measurements before aggregation"
            );
            ensure!(
                !specification.statistics.contains(&Statistic::Completeness)
                    || !settings.is_aggregated(),
                "The completeness statistic requires a table of measurements before aggregation"
            );
            let mut input = std::mem::take(settings);
            if !input.is_aggregated() {
                input.time_basis = specification.time_basis;
            }
            settings.layout = input.layout;
            settings.time_basis = input.time_basis;
            settings.aggregate = Some(Box::new(AggregateStage {
                input,
                specification: specification.clone(),
            }));
        }
        TableEdit::Sort { by } => settings.sort.clone_from(by),
        TableEdit::Plot { edit } => edit.validate()?,
        TableEdit::AddHighlight { highlight } => {
            ensure!(
                !highlight.field.trim().is_empty(),
                "Choose a column to highlight"
            );
            if let Some(Condition::Regex(pattern)) =
                highlight.condition.as_ref().map(Condition::base)
            {
                regex::Regex::new(pattern).context("Invalid regular expression")?;
            }
        }
        TableEdit::RemoveHighlight { .. } | TableEdit::ClearHighlights | TableEdit::Info { .. } => {
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dataset::{Condition, Value};

    fn filter(field: &str, above: f64) -> TableEdit {
        TableEdit::AddFilter {
            filter: OwnedFilter {
                field: field.into(),
                condition: Condition::Gt(Value::Number(above)),
            },
        }
    }

    fn sort(field: &str) -> TableEdit {
        TableEdit::Sort {
            by: Some(Sort {
                field: field.into(),
                descending: false,
            }),
        }
    }

    #[test]
    fn new_steps_go_before_undone_ones_until_the_history_is_broken() -> Result<()> {
        let mut history = TableHistory::new(TableLayout::Full);
        let draft = |text: &str| serde_json::value::to_raw_value(text).unwrap();
        history.push_with_draft(filter("a", 1.0), draft("first"))?;
        history.push_with_draft(sort("a"), draft("second"))?;
        history.undo();
        history.undo();
        history.push_with_draft(filter("b", 2.0), draft("inserted"))?;
        // The undone steps stay after the new one, with their sidebar inputs.
        assert_eq!(history.cursor(), 1);
        assert_eq!(history.edits().len(), 3);
        assert_eq!(history.edits()[1], filter("a", 1.0));
        let drafts: Vec<_> = (0..3)
            .map(|index| history.draft(index).map(|draft| draft.get().to_owned()))
            .collect();
        assert_eq!(
            drafts,
            [
                Some("\"inserted\"".to_owned()),
                Some("\"first\"".to_owned()),
                Some("\"second\"".to_owned())
            ]
        );
        history.redo_as(history.edits()[1].clone())?;
        assert_eq!(history.settings()?.filters.len(), 2);

        // Breaking the history removes the steps after the current one.
        assert_eq!(history.break_history(), 1);
        assert_eq!(history.edits().len(), 2);
        assert!(history.draft(2).is_none());
        assert_eq!(history.break_history(), 0);
        assert!(history.redo_as(sort("a")).is_err());
        Ok(())
    }

    #[test]
    fn a_change_after_undoing_replaces_the_next_step_unless_inserted() -> Result<()> {
        let draft = |text: &str| serde_json::value::to_raw_value(text).unwrap();
        let mut history = TableHistory::new(TableLayout::Full);
        for (edit, text) in [
            (filter("a", 1.0), "one"),
            (sort("a"), "two"),
            (filter("b", 2.0), "three"),
        ] {
            history.apply_step_with_draft(edit, draft(text), StepPlacement::Replace)?;
        }
        assert_eq!(history.edits().len(), 3);
        history.undo();
        history.undo();
        // Changing step 2 replaces it, with its sidebar inputs; step 3 stays.
        history.apply_step_with_draft(sort("b"), draft("changed"), StepPlacement::Replace)?;
        assert_eq!(
            history.edits(),
            [filter("a", 1.0), sort("b"), filter("b", 2.0)]
        );
        assert_eq!(
            (history.cursor(), history.draft(1).unwrap().get()),
            (2, "\"changed\"")
        );
        assert_eq!(history.draft(2).unwrap().get(), "\"three\"");
        // Inserting keeps step 2 after the new one.
        history.undo();
        history.apply_step(sort("c"), StepPlacement::Insert)?;
        assert_eq!(history.edits().len(), 4);
        assert_eq!(history.edits()[2], sort("b"));
        // A step that does not apply changes nothing.
        let before = history.edits().to_vec();
        assert!(history
            .apply_step(
                TableEdit::RemoveFilter {
                    index: 9,
                    filter: None
                },
                StepPlacement::Replace
            )
            .is_err());
        assert_eq!(history.edits(), before);
        Ok(())
    }

    #[test]
    fn removing_a_step_leaves_the_applied_steps_after_it_to_redo() -> Result<()> {
        let draft = |text: &str| serde_json::value::to_raw_value(text).unwrap();
        let mut history = TableHistory::new(TableLayout::Full);
        for (edit, text) in [
            (filter("a", 1.0), "one"),
            (sort("a"), "two"),
            (filter("b", 2.0), "three"),
            (sort("b"), "four"),
        ] {
            history.push_with_draft(edit, draft(text))?;
        }
        history.undo();
        // An undone step goes without moving the current step.
        assert_eq!(history.remove_step(3)?, 0);
        assert_eq!((history.cursor(), history.edits().len()), (3, 3));
        // An applied step goes, and the applied steps after it are left to
        // redo; their sidebar inputs move down with them.
        assert_eq!(history.remove_step(0)?, 2);
        assert_eq!(history.cursor(), 0);
        assert_eq!(history.edits(), [sort("a"), filter("b", 2.0)]);
        assert_eq!(history.draft(0).unwrap().get(), "\"two\"");
        assert_eq!(history.draft(1).unwrap().get(), "\"three\"");
        assert!(history.remove_step(2).is_err());
        Ok(())
    }

    #[test]
    fn each_step_keeps_where_it_was_made() -> Result<()> {
        use crate::plot_view::{PlotEdit, PlotLegend};
        let legend = TableEdit::Plot {
            edit: PlotEdit::Legend {
                settings: PlotLegend::default(),
            },
        };
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(sort("a"))?;
        history.set_view(0, StepView::Plot);
        history.push(legend.clone())?;
        // Without a record, a step's section follows from its kind and its
        // view from whether it is a plot step.
        let context = |history: &TableHistory, index| history.context(index).unwrap();
        assert_eq!(
            context(&history, 0),
            StepContext {
                section: StepSection::Sort,
                view: StepView::Plot
            }
        );
        assert_eq!(
            context(&history, 1),
            StepContext {
                section: StepSection::PlotLegend,
                view: StepView::Plot
            }
        );
        // Records move with their steps.
        history.undo();
        history.undo();
        history.push(filter("b", 1.0))?;
        history.set_view(0, StepView::Table);
        assert_eq!(context(&history, 1).view, StepView::Plot);
        assert_eq!(context(&history, 1).section, StepSection::Sort);
        history.remove_step(0)?;
        assert_eq!(context(&history, 0).section, StepSection::Sort);
        assert_eq!(context(&history, 0).view, StepView::Plot);
        // They are saved with the history.
        let text = serde_json::to_string(&history)?;
        assert!(text.contains(r#""section":"sort","view":"plot""#), "{text}");
        let saved: TableHistory = serde_json::from_str(&text)?;
        assert_eq!(context(&saved, 0), context(&history, 0));
        history.break_history();
        assert!(history.context(0).is_none());
        Ok(())
    }

    #[test]
    fn a_removed_filter_is_found_wherever_inserted_steps_moved_it() -> Result<()> {
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(filter("a", 1.0))?;
        history.push(filter("b", 2.0))?;
        history.push(TableEdit::RemoveFilter {
            index: 1,
            filter: None,
        })?;
        // The step records the filter it removed.
        let removal = history.edits()[2].clone();
        assert_eq!(removal.label(), "Remove filter on b");
        history.undo();
        history.undo();
        history.undo();
        // A filter inserted first moves "b" to the end; removing it still
        // removes "b", not whatever is second.
        history
            .push(TableEdit::RemoveFilter {
                index: 0,
                filter: None,
            })
            .unwrap_err();
        history.push(filter("c", 3.0))?;
        history.redo_as(history.edits()[1].clone())?;
        history.redo_as(history.edits()[2].clone())?;
        history.redo_as(history.edits()[3].clone())?;
        let fields: Vec<_> = history
            .settings()?
            .filters
            .iter()
            .map(|filter| filter.field.clone())
            .collect();
        assert_eq!(fields, ["c", "a"]);

        // A filter that is gone cannot be removed again, and a saved history
        // whose undone steps no longer fit still opens.
        history.undo();
        history.push(TableEdit::ClearFilters)?;
        assert!(matches!(history.edits()[4], TableEdit::RemoveFilter { .. }));
        let error = history.redo_as(history.edits()[4].clone()).unwrap_err();
        assert!(error.to_string().contains("no such filter on b"), "{error}");
        let saved: TableHistory = serde_json::from_str(&serde_json::to_string(&history)?)?;
        saved.validate()?;
        Ok(())
    }
}
