//! Calendar-aligned ticks and short labels for datetime axes.
//!
//! Plot times are milliseconds on the view's wall clock, so they are read as
//! naive date-times: a tick at a whole hour is a whole hour on the shown clock.
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike};

const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// More ticks than this are never readable, so such steps are skipped unseen.
const MOST_TICKS: i64 = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// A fixed duration, aligned to multiples of itself since the epoch. Every
    /// fixed step divides a day, so ticks land on whole units.
    Fixed(i64),
    /// Days 1, 1 + n, 1 + 2n, … of every month, so each month's first day is a
    /// tick and its label can name the month. A day too close to the next
    /// month's first is left out.
    MonthDays(u32),
    /// The first of every n-th month at midnight, counted from January.
    Months(u32),
}

const STEPS: &[Step] = &[
    Step::Fixed(1),
    Step::Fixed(2),
    Step::Fixed(5),
    Step::Fixed(10),
    Step::Fixed(20),
    Step::Fixed(50),
    Step::Fixed(100),
    Step::Fixed(200),
    Step::Fixed(500),
    Step::Fixed(SECOND),
    Step::Fixed(2 * SECOND),
    Step::Fixed(5 * SECOND),
    Step::Fixed(10 * SECOND),
    Step::Fixed(15 * SECOND),
    Step::Fixed(30 * SECOND),
    Step::Fixed(MINUTE),
    Step::Fixed(2 * MINUTE),
    Step::Fixed(5 * MINUTE),
    Step::Fixed(10 * MINUTE),
    Step::Fixed(15 * MINUTE),
    Step::Fixed(30 * MINUTE),
    Step::Fixed(HOUR),
    Step::Fixed(2 * HOUR),
    Step::Fixed(3 * HOUR),
    Step::Fixed(6 * HOUR),
    Step::Fixed(12 * HOUR),
    Step::Fixed(DAY),
    Step::MonthDays(2),
    Step::MonthDays(7),
    Step::MonthDays(14),
    Step::Months(1),
    Step::Months(2),
    Step::Months(3),
    Step::Months(6),
    Step::Months(12),
    Step::Months(24),
    Step::Months(60),
    Step::Months(120),
    Step::Months(240),
    Step::Months(600),
    Step::Months(1200),
];

/// The smallest calendar unit the labels show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Millisecond,
    Second,
    Minute,
    Day,
    Month,
    Year,
}

impl Step {
    fn level(self) -> Level {
        match self {
            Self::Fixed(step) if step < SECOND => Level::Millisecond,
            Self::Fixed(step) if step < MINUTE => Level::Second,
            Self::Fixed(step) if step < DAY => Level::Minute,
            Self::Fixed(_) | Self::MonthDays(_) => Level::Day,
            Self::Months(months) if months % 12 == 0 => Level::Year,
            Self::Months(_) => Level::Month,
        }
    }

    /// The tick times within `first..=last`, or None when there would be too many.
    fn ticks(self, first: i64, last: i64) -> Option<Vec<i64>> {
        let index = |time: i64| {
            let date = naive(time).date();
            i64::from(date.year()) * 12 + i64::from(date.month0())
        };
        let month_start = |month: i64| {
            let year = i32::try_from(month.div_euclid(12)).ok()?;
            NaiveDate::from_ymd_opt(year, month.rem_euclid(12) as u32 + 1, 1)
        };
        let millis = |date: NaiveDate| {
            date.and_time(chrono::NaiveTime::MIN)
                .and_utc()
                .timestamp_millis()
        };
        let (low, high) = (index(first), index(last));
        let mut ticks = Vec::new();
        match self {
            Self::Fixed(step) => {
                if (last - first) / step > MOST_TICKS {
                    return None;
                }
                let start = first.div_euclid(step) * step;
                let start = if start < first { start + step } else { start };
                ticks.extend(
                    (0..)
                        .map(|n| start + n * step)
                        .take_while(|time| *time <= last),
                );
            }
            Self::MonthDays(days) => {
                if (high - low + 1) * 31 / i64::from(days) > MOST_TICKS {
                    return None;
                }
                for month in low..=high {
                    let start = month_start(month)?;
                    let length = month_start(month + 1)?
                        .signed_duration_since(start)
                        .num_days() as u32;
                    for day in (1..=length).step_by(days as usize) {
                        if 2 * (length + 1 - day) < days {
                            break;
                        }
                        let time = millis(start.with_day(day)?);
                        if (first..=last).contains(&time) {
                            ticks.push(time);
                        }
                    }
                }
            }
            Self::Months(months) => {
                let months = i64::from(months);
                if (high - low) / months > MOST_TICKS {
                    return None;
                }
                let mut month = low.div_euclid(months) * months;
                while month <= high {
                    let time = millis(month_start(month)?);
                    if (first..=last).contains(&time) {
                        ticks.push(time);
                    }
                    month += months;
                }
            }
        }
        Some(ticks)
    }

    /// A finer step for minor gridlines: the one dividing this step into the
    /// most parts, up to six. Steps within months use days or weeks.
    fn minor(self) -> Option<Self> {
        match self {
            Self::Fixed(step) => STEPS
                .iter()
                .filter_map(|minor| match *minor {
                    Self::Fixed(minor) if minor < step && step % minor == 0 => {
                        Some((step / minor, minor))
                    }
                    _ => None,
                })
                .filter(|(parts, _)| *parts <= 6)
                .max()
                .map(|(_, minor)| Self::Fixed(minor)),
            Self::MonthDays(14) | Self::Months(1) => Some(Self::MonthDays(7)),
            Self::MonthDays(_) => Some(Self::Fixed(DAY)),
            Self::Months(months) => STEPS
                .iter()
                .filter_map(|minor| match *minor {
                    Self::Months(minor) if minor < months && months % minor == 0 => {
                        Some((months / minor, minor))
                    }
                    _ => None,
                })
                .filter(|(parts, _)| *parts <= 6)
                .max()
                .map(|(_, minor)| Self::Months(minor)),
        }
    }
}

fn naive(time: i64) -> NaiveDateTime {
    DateTime::from_timestamp_millis(time)
        .unwrap_or_default()
        .naive_utc()
}

/// A complete label that names the date and time down to the step's unit,
/// for axes drawn without the shared context.
fn full_label(time: i64, level: Level) -> String {
    let format = match level {
        Level::Year => "%Y",
        Level::Month => "%Y-%m",
        Level::Day => "%Y-%m-%d",
        Level::Minute => "%Y-%m-%d %H:%M",
        Level::Second => "%Y-%m-%d %H:%M:%S",
        Level::Millisecond => "%Y-%m-%d %H:%M:%S%.3f",
    };
    naive(time).format(format).to_string()
}

/// A short label in the style of Matplotlib's concise date formatter: the
/// smallest unit that changes, with the next unit up where it rolls over.
fn label(time: i64, level: Level) -> String {
    let t = naive(time);
    let midnight = t.time() == chrono::NaiveTime::MIN;
    let format = match level {
        Level::Year => "%Y",
        Level::Month | Level::Day if t.month() == 1 && t.day() == 1 => "%Y",
        Level::Month => "%b",
        Level::Day if t.day() == 1 => "%b",
        Level::Day => "%d",
        Level::Minute if midnight => "%b-%d",
        Level::Minute => "%H:%M",
        Level::Second if t.second() == 0 => "%H:%M",
        Level::Second => "%H:%M:%S",
        Level::Millisecond if t.and_utc().timestamp_subsec_millis() == 0 => "%H:%M:%S",
        Level::Millisecond => "%S%.3f",
    };
    t.format(format).to_string()
}

/// The context the labels leave out, such as the date of time-of-day ticks:
/// the largest calendar span that the whole axis shares.
fn offset(first: i64, last: i64, level: Level) -> Option<String> {
    let (a, b) = (naive(first), naive(last));
    let same_year = a.year() == b.year();
    let same_month = same_year && a.month() == b.month();
    let same_day = a.date() == b.date();
    let same_minute = same_day && (a.hour(), a.minute()) == (b.hour(), b.minute());
    let chain: &[(bool, &str)] = match level {
        Level::Millisecond => &[
            (same_minute, "%Y-%b-%d %H:%M"),
            (same_day, "%Y-%b-%d"),
            (same_month, "%Y-%b"),
            (same_year, "%Y"),
        ],
        Level::Second | Level::Minute => &[
            (same_day, "%Y-%b-%d"),
            (same_month, "%Y-%b"),
            (same_year, "%Y"),
        ],
        Level::Day => &[(same_month, "%Y-%b"), (same_year, "%Y")],
        Level::Month => &[(same_year, "%Y")],
        Level::Year => &[],
    };
    chain
        .iter()
        .find(|(shared, _)| *shared)
        .map(|(_, format)| a.format(format).to_string())
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct TimeAxis {
    pub ticks: Vec<i64>,
    pub minor: Vec<i64>,
    pub labels: Vec<String>,
    pub offset: Option<String>,
}

impl TimeAxis {
    /// Choose the finest calendar step whose labels `fit` along the axis, with
    /// concise labels and the shared context as a separate offset.
    pub fn new(first: i64, last: i64, fits: impl Fn(&[String]) -> bool) -> Self {
        Self::build(first, last, true, fits)
    }

    /// The same choice of ticks with complete labels and no offset. Longer
    /// labels can mean fewer ticks fit.
    pub fn full(first: i64, last: i64, fits: impl Fn(&[String]) -> bool) -> Self {
        Self::build(first, last, false, fits)
    }

    fn build(first: i64, last: i64, concise: bool, fits: impl Fn(&[String]) -> bool) -> Self {
        let format = if concise { label } else { full_label };
        let mut fallback = None;
        for &step in STEPS {
            let Some(ticks) = step.ticks(first, last) else {
                continue;
            };
            if ticks.is_empty() {
                // Coarser steps only have fewer ticks.
                break;
            }
            let level = step.level();
            let labels: Vec<_> = ticks.iter().map(|time| format(*time, level)).collect();
            let fitted = fits(&labels);
            fallback = Some((step, ticks, labels));
            if fitted {
                break;
            }
        }
        let Some((step, ticks, labels)) = fallback else {
            return Self::default();
        };
        let minor = step
            .minor()
            .and_then(|minor| minor.ticks(first, last))
            .unwrap_or_default();
        Self {
            offset: concise.then(|| offset(first, last, step.level())).flatten(),
            ticks,
            minor,
            labels,
        }
    }

    pub fn label(&self, time: i64) -> &str {
        self.ticks
            .iter()
            .position(|tick| *tick == time)
            .map_or("", |index| &self.labels[index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> i64 {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.3f")
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }

    fn at_most(count: usize) -> impl Fn(&[String]) -> bool {
        move |labels| labels.len() <= count
    }

    #[test]
    fn two_days_get_whole_hours_and_the_month_as_context() {
        let axis = TimeAxis::new(
            at("2026-03-01 00:00:00.000"),
            at("2026-03-02 23:50:00.000"),
            at_most(6),
        );
        assert_eq!(axis.labels, ["Mar-01", "12:00", "Mar-02", "12:00"]);
        assert_eq!(axis.ticks[1] - axis.ticks[0], 12 * HOUR);
        assert_eq!(axis.offset.as_deref(), Some("2026-Mar"));
        // Minor gridlines split each 12 hours into six.
        assert_eq!(axis.minor[1] - axis.minor[0], 2 * HOUR);
        assert_eq!(axis.label(axis.ticks[2]), "Mar-02");
        assert_eq!(axis.label(axis.ticks[2] + 1), "");
    }

    #[test]
    fn labels_roll_over_to_the_next_unit() {
        let day = TimeAxis::new(
            at("2026-03-01 06:00:00.000"),
            at("2026-03-01 18:30:00.000"),
            at_most(8),
        );
        assert_eq!(
            day.labels,
            ["06:00", "08:00", "10:00", "12:00", "14:00", "16:00", "18:00"]
        );
        assert_eq!(day.offset.as_deref(), Some("2026-Mar-01"));
        let weeks = TimeAxis::new(
            at("2026-01-20 00:00:00.000"),
            at("2026-03-10 00:00:00.000"),
            at_most(8),
        );
        // Weekly ticks start each month on its first, which names the month.
        assert_eq!(weeks.labels, ["22", "Feb", "08", "15", "22", "Mar", "08"]);
        assert_eq!(weeks.offset.as_deref(), Some("2026"));
        assert_eq!(weeks.minor[1] - weeks.minor[0], DAY);
        let years = TimeAxis::new(
            at("2024-05-01 00:00:00.000"),
            at("2026-02-01 00:00:00.000"),
            at_most(6),
        );
        assert_eq!(years.labels, ["Jul", "2025", "Jul", "2026"]);
        assert_eq!(years.offset, None);
        let fast = TimeAxis::new(
            at("2026-03-01 10:00:59.200"),
            at("2026-03-01 10:01:00.900"),
            at_most(5),
        );
        assert_eq!(fast.labels, ["59.500", "10:01:00", "00.500"]);
        assert_eq!(fast.offset.as_deref(), Some("2026-Mar-01"));
        let seconds = TimeAxis::new(
            at("2026-03-01 10:00:05.000"),
            at("2026-03-01 10:01:20.000"),
            at_most(6),
        );
        assert_eq!(
            seconds.labels,
            ["10:00:15", "10:00:30", "10:00:45", "10:01", "10:01:15"]
        );
        assert_eq!(seconds.offset.as_deref(), Some("2026-Mar-01"));
    }

    #[test]
    fn full_labels_name_the_whole_date_without_an_offset() {
        let axis = TimeAxis::full(
            at("2026-03-01 00:00:00.000"),
            at("2026-03-02 23:50:00.000"),
            at_most(6),
        );
        assert_eq!(
            axis.labels,
            [
                "2026-03-01 00:00",
                "2026-03-01 12:00",
                "2026-03-02 00:00",
                "2026-03-02 12:00"
            ]
        );
        assert_eq!(axis.offset, None);
        let months = TimeAxis::full(
            at("2024-05-01 00:00:00.000"),
            at("2026-02-01 00:00:00.000"),
            at_most(6),
        );
        assert_eq!(months.labels, ["2024-07", "2025-01", "2025-07", "2026-01"]);
        // Wider labels fit fewer ticks along the same axis.
        let width = |labels: &[String]| labels.iter().map(String::len).sum::<usize>() <= 60;
        let concise = TimeAxis::new(
            at("2026-03-01 06:00:00.000"),
            at("2026-03-01 18:30:00.000"),
            width,
        );
        let complete = TimeAxis::full(
            at("2026-03-01 06:00:00.000"),
            at("2026-03-01 18:30:00.000"),
            width,
        );
        assert!(complete.ticks.len() < concise.ticks.len());
    }

    #[test]
    fn falls_back_to_the_coarsest_step_with_ticks() {
        let axis = TimeAxis::new(
            at("2026-03-01 00:00:00.000"),
            at("2026-03-02 00:00:00.000"),
            |_| false,
        );
        assert!(!axis.ticks.is_empty());
        let none = TimeAxis::new(
            at("2026-03-01 00:00:00.100"),
            at("2026-03-01 00:00:00.100"),
            |_| true,
        );
        assert!(none.ticks.len() <= 1);
        // Far-apart values never build huge tick lists.
        let wide = TimeAxis::new(
            at("1900-01-01 00:00:00.000"),
            at("2100-01-01 00:00:00.000"),
            at_most(8),
        );
        assert_eq!(wide.labels, ["1900", "1950", "2000", "2050", "2100"]);
    }
}
