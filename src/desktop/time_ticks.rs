//! Datetime axis ticks and labels ported from Matplotlib: the tick choice of
//! `AutoDateLocator` and the labels of `ConciseDateFormatter`.
//!
//! Plot times are milliseconds on the view's wall clock, so they are read as
//! naive date-times: a tick at a whole hour is a whole hour on the shown clock.
use chrono::{DateTime, Datelike, Months, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

const SECOND: i64 = 1_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// More ticks than this are never readable, so such rules are skipped unseen.
const MOST_TICKS: i64 = 400;

/// `AutoDateLocator`'s defaults: the fewest ticks that select a frequency…
const MIN_TICKS: i64 = 5;
/// …and for each frequency, from years down to microseconds, the most ticks,
/// the intervals to choose from, and the unit's range that intervals step
/// through (months 1–12, days 1–31, hours 0–23, minutes and seconds 0–59).
const FREQUENCIES: [(Frequency, i64, &[i64]); 7] = [
    (
        Frequency::Yearly,
        11,
        &[
            1, 2, 4, 5, 10, 20, 40, 50, 100, 200, 400, 500, 1000, 2000, 4000, 5000, 10000,
        ],
    ),
    (Frequency::Monthly, 12, &[1, 2, 3, 4, 6]),
    // With interval multiples, Matplotlib swaps 3 for 4 days: 1, 4, …, 28, 31, 1
    // crowds the month end, while 1, 5, …, 25, 29, 1 does not.
    (Frequency::Daily, 11, &[1, 2, 4, 7, 14]),
    (Frequency::Hourly, 12, &[1, 2, 3, 4, 6, 12]),
    (Frequency::Minutely, 11, &[1, 5, 10, 15, 30]),
    (Frequency::Secondly, 11, &[1, 5, 10, 15, 30]),
    (
        Frequency::Microsecondly,
        8,
        &[
            1, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000, 50000, 100000,
            200000, 500000, 1000000,
        ],
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frequency {
    Yearly,
    Monthly,
    Daily,
    Hourly,
    Minutely,
    Secondly,
    Microsecondly,
}

/// Where ticks fall, as the rule `AutoDateLocator` builds with interval
/// multiples: each lists the values of its unit that get a tick, with every
/// smaller unit at zero (or the first of the month).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Rule {
    /// January 1st of years that are multiples of the base, as `YearLocator`.
    Years(i32),
    Months(Vec<u32>),
    MonthDays(Vec<u32>),
    Hours(Vec<u32>),
    Minutes(Vec<u32>),
    Seconds(Vec<u32>),
    /// Multiples of a number of milliseconds, as `MicrosecondLocator` places
    /// them; plot times have no finer resolution than a millisecond.
    Millis(i64),
}

fn naive(time: i64) -> NaiveDateTime {
    DateTime::from_timestamp_millis(time)
        .unwrap_or_default()
        .naive_utc()
}

fn millis(time: NaiveDateTime) -> i64 {
    time.and_utc().timestamp_millis()
}

/// Whole months from `a` to `b`, as `relativedelta` counts them.
fn whole_months(a: NaiveDateTime, b: NaiveDateTime) -> i64 {
    let mut months =
        i64::from(b.year() - a.year()) * 12 + i64::from(b.month()) - i64::from(a.month());
    let shifted = |months: i64| a.checked_add_months(Months::new(months.max(0) as u32));
    while months > 0 && shifted(months).is_none_or(|time| time > b) {
        months -= 1;
    }
    months.max(0)
}

/// The rule `AutoDateLocator` chooses for the range, with its limits on the
/// number of ticks lowered to `min_ticks` and `max_ticks` where those are
/// smaller than its defaults.
fn auto_rule(first: i64, last: i64, min_ticks: i64, max_ticks: i64) -> (Frequency, Rule) {
    let span = last - first;
    let months = whole_months(naive(first), naive(last));
    let counts = [
        months / 12,
        months,
        span / DAY,
        span / HOUR,
        span / MINUTE,
        span / SECOND,
        span.saturating_mul(1000),
    ];
    for ((frequency, most, intervals), count) in FREQUENCIES.into_iter().zip(counts) {
        if count < min_ticks {
            continue;
        }
        let most = most.min(max_ticks);
        // The first interval that gives no more than `most` ticks, or the
        // largest when none does.
        let interval = intervals
            .iter()
            .copied()
            .find(|interval| count <= interval * (most - 1))
            .unwrap_or(intervals[intervals.len() - 1]);
        let every = |range: std::ops::Range<u32>| range.step_by(interval as usize).collect();
        let rule = match frequency {
            Frequency::Yearly => Rule::Years(interval as i32),
            Frequency::Monthly => Rule::Months(every(1..13)),
            Frequency::Daily => Rule::MonthDays(match interval {
                // Matplotlib's special cases, which avoid the 29th.
                14 => vec![1, 15],
                7 => vec![1, 8, 15, 22],
                _ => every(1..32),
            }),
            Frequency::Hourly => Rule::Hours(every(0..24)),
            Frequency::Minutely => Rule::Minutes(every(0..60)),
            Frequency::Secondly => Rule::Seconds(every(0..60)),
            Frequency::Microsecondly => Rule::Millis((interval / 1000).max(1)),
        };
        return (frequency, rule);
    }
    (Frequency::Microsecondly, Rule::Millis(1))
}

impl Rule {
    /// The tick times within `first..=last`, or None when there would be too many.
    fn ticks(&self, first: i64, last: i64) -> Option<Vec<i64>> {
        let (a, b) = (naive(first), naive(last));
        let mut ticks = Vec::new();
        let mut push = |time: Option<NaiveDateTime>| {
            if let Some(time) = time
                .map(millis)
                .filter(|time| (first..=last).contains(time))
            {
                ticks.push(time);
            }
        };
        // Starts of each `unit` from the one holding `first` to `last`.
        let starts = |unit: i64| {
            let start = first.div_euclid(unit) * unit;
            ((last - start) / unit <= MOST_TICKS).then(|| {
                (0..)
                    .map(move |n| start + n * unit)
                    .take_while(move |time| *time <= last)
            })
        };
        match self {
            Self::Years(base) => {
                let base = *base;
                let low = a.year().div_euclid(base) * base;
                if (b.year() - low) / base > MOST_TICKS as i32 {
                    return None;
                }
                for year in (low..=b.year()).step_by(base as usize) {
                    push(
                        NaiveDate::from_ymd_opt(year, 1, 1).map(|day| day.and_time(NaiveTime::MIN)),
                    );
                }
            }
            Self::Months(months) => {
                if (b.year() - a.year()) * months.len() as i32 > MOST_TICKS as i32 {
                    return None;
                }
                for year in a.year()..=b.year() {
                    for &month in months {
                        push(
                            NaiveDate::from_ymd_opt(year, month, 1)
                                .map(|day| day.and_time(NaiveTime::MIN)),
                        );
                    }
                }
            }
            Self::MonthDays(days) => {
                let count = whole_months(a, b) + 2;
                if count * days.len() as i64 > MOST_TICKS {
                    return None;
                }
                let month = NaiveDate::from_ymd_opt(a.year(), a.month(), 1)?;
                for offset in 0..count {
                    let month = month.checked_add_months(Months::new(offset as u32))?;
                    for &day in days {
                        push(month.with_day(day).map(|day| day.and_time(NaiveTime::MIN)));
                    }
                }
            }
            Self::Hours(hours) => {
                for day in starts(DAY)? {
                    for &hour in hours {
                        push(Some(naive(day + i64::from(hour) * HOUR)));
                    }
                }
            }
            Self::Minutes(minutes) => {
                for hour in starts(HOUR)? {
                    for &minute in minutes {
                        push(Some(naive(hour + i64::from(minute) * MINUTE)));
                    }
                }
            }
            Self::Seconds(seconds) => {
                for minute in starts(MINUTE)? {
                    for &second in seconds {
                        push(Some(naive(minute + i64::from(second) * SECOND)));
                    }
                }
            }
            Self::Millis(step) => {
                for time in starts(*step)? {
                    push(Some(naive(time)));
                }
            }
        }
        if ticks.len() as i64 > MOST_TICKS {
            return None;
        }
        Some(ticks)
    }

    /// A finer rule for minor gridlines, which Matplotlib leaves out for dates:
    /// the one dividing each step into the most parts, up to six.
    fn minor(&self) -> Option<Self> {
        let all = |range: std::ops::Range<u32>| range.collect();
        let step = |values: &[u32], whole: u32| match values {
            [first, second, ..] => second - first,
            _ => whole,
        };
        let fixed = |step: i64| {
            const STEPS: [i64; 26] = [
                1,
                2,
                5,
                10,
                20,
                50,
                100,
                200,
                500,
                SECOND,
                2 * SECOND,
                5 * SECOND,
                10 * SECOND,
                15 * SECOND,
                30 * SECOND,
                MINUTE,
                2 * MINUTE,
                5 * MINUTE,
                10 * MINUTE,
                15 * MINUTE,
                30 * MINUTE,
                HOUR,
                2 * HOUR,
                3 * HOUR,
                6 * HOUR,
                12 * HOUR,
            ];
            STEPS
                .into_iter()
                .filter(|minor| *minor < step && step % minor == 0 && step / minor <= 6)
                .min()
                .map(Self::Millis)
        };
        match self {
            Self::Years(1) => Some(Self::Months(vec![1, 4, 7, 10])),
            Self::Years(base) => FREQUENCIES[0]
                .2
                .iter()
                .map(|minor| *minor as i32)
                .filter(|minor| minor < base && base % minor == 0 && base / minor <= 6)
                .min()
                .map(Self::Years),
            Self::Months(months) if step(months, 12) == 1 => {
                Some(Self::MonthDays(vec![1, 8, 15, 22]))
            }
            Self::Months(_) => Some(Self::Months(all(1..13))),
            Self::MonthDays(days) if days.len() >= 28 => Some(Self::Hours(vec![0, 6, 12, 18])),
            Self::MonthDays(days) if step(days, 31) == 14 => {
                Some(Self::MonthDays(vec![1, 8, 15, 22]))
            }
            Self::MonthDays(_) => Some(Self::MonthDays(all(1..32))),
            Self::Hours(hours) => fixed(i64::from(step(hours, 24)) * HOUR),
            Self::Minutes(minutes) => fixed(i64::from(step(minutes, 60)) * MINUTE),
            Self::Seconds(seconds) => fixed(i64::from(step(seconds, 60)) * SECOND),
            Self::Millis(step) => fixed(*step),
        }
    }
}

/// Labels and the offset string as `ConciseDateFormatter` writes them with its
/// default formats.
fn concise_labels(ticks: &[i64]) -> (Vec<String>, Option<String>) {
    const FORMATS: [&str; 6] = ["%Y", "%b", "%d", "%H:%M", "%H:%M", "%S.%6f"];
    const ZERO_FORMATS: [&str; 6] = ["", "%Y", "%b", "%b-%d", "%H:%M", "%H:%M"];
    const OFFSET_FORMATS: [&str; 6] = ["", "%Y", "%Y-%b", "%Y-%b-%d", "%Y-%b-%d", "%Y-%b-%d %H:%M"];
    const ZERO_VALUES: [u32; 6] = [0, 1, 1, 0, 0, 0];
    let times: Vec<_> = ticks.iter().map(|time| naive(*time)).collect();
    let parts = |time: &NaiveDateTime| {
        [
            time.year() as u32,
            time.month(),
            time.day(),
            time.hour(),
            time.minute(),
            time.second(),
        ]
    };
    // Label at the smallest unit that changes between ticks.
    let mut show_offset = true;
    let mut level = 5;
    for candidate in (0..6).rev() {
        let mut values: Vec<_> = times.iter().map(|time| parts(time)[candidate]).collect();
        values.sort_unstable();
        values.dedup();
        if values.len() > 1 {
            // A year or month of 1 means a tick already names the year.
            if candidate < 2 && values.contains(&1) {
                show_offset = false;
            }
            level = candidate;
            break;
        }
    }
    let mut labels: Vec<String> = times
        .iter()
        .map(|time| {
            let zero = if level < 5 {
                parts(time)[level] == ZERO_VALUES[level]
            } else {
                time.second() == 0 && time.nanosecond() == 0
            };
            let format = if zero {
                ZERO_FORMATS[level]
            } else {
                FORMATS[level]
            };
            time.format(format).to_string()
        })
        .collect();
    if level == 5 {
        // Drop the decimal zeros that every fractional label shares.
        let trailing = labels
            .iter()
            .filter(|label| label.contains('.'))
            .map(|label| label.len() - label.trim_end_matches('0').len())
            .min();
        if let Some(trailing) = trailing.filter(|trailing| *trailing > 0) {
            for label in labels.iter_mut().filter(|label| label.contains('.')) {
                label.truncate(label.len() - trailing);
                if label.ends_with('.') {
                    label.pop();
                }
            }
        }
    }
    let offset = times
        .last()
        .filter(|_| show_offset)
        .map(|time| time.format(OFFSET_FORMATS[level]).to_string())
        .filter(|offset| !offset.is_empty());
    (labels, offset)
}

/// A complete label that names the date, and the time where the ticks are
/// finer than days.
fn full_label(time: i64, frequency: Frequency) -> String {
    let format = match frequency {
        Frequency::Yearly => "%Y",
        Frequency::Monthly => "%Y-%m",
        Frequency::Daily => "%Y-%m-%d",
        Frequency::Hourly | Frequency::Minutely => "%Y-%m-%d %H:%M",
        Frequency::Secondly => "%Y-%m-%d %H:%M:%S",
        Frequency::Microsecondly => "%Y-%m-%d %H:%M:%S%.3f",
    };
    naive(time).format(format).to_string()
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct TimeAxis {
    pub ticks: Vec<i64>,
    pub minor: Vec<i64>,
    pub labels: Vec<String>,
    pub offset: Option<String>,
}

impl TimeAxis {
    /// Ticks as Matplotlib's `AutoDateLocator` places them, labelled as its
    /// `ConciseDateFormatter` labels them, with the shared context as an offset.
    pub fn new(first: i64, last: i64, fits: impl Fn(&[i64], &[String]) -> bool) -> Self {
        Self::build(first, last, true, fits)
    }

    /// The same ticks with complete labels and no offset. Longer labels can
    /// mean fewer ticks fit.
    pub fn full(first: i64, last: i64, fits: impl Fn(&[i64], &[String]) -> bool) -> Self {
        Self::build(first, last, false, fits)
    }

    /// Matplotlib draws its choice even when the labels overlap. Here, when
    /// the labels at their tick times would not `fit`, the limits a Matplotlib user would adjust are
    /// lowered in turn: first the most ticks (wider intervals of the same
    /// unit), then the fewest ticks (a larger unit), until the labels fit.
    fn build(
        first: i64,
        last: i64,
        concise: bool,
        fits: impl Fn(&[i64], &[String]) -> bool,
    ) -> Self {
        let mut tried = Vec::new();
        let mut fallback = None;
        'search: for min_ticks in (1..=MIN_TICKS).rev() {
            for max_ticks in (2..=12).rev() {
                let (frequency, rule) = auto_rule(first, last, min_ticks, max_ticks);
                if tried.contains(&rule) {
                    continue;
                }
                tried.push(rule.clone());
                let Some(ticks) = rule.ticks(first, last).filter(|ticks| !ticks.is_empty()) else {
                    continue;
                };
                let (labels, offset) = if concise {
                    concise_labels(&ticks)
                } else {
                    let labels = ticks
                        .iter()
                        .map(|time| full_label(*time, frequency))
                        .collect();
                    (labels, None)
                };
                let fitted = fits(&ticks, &labels);
                fallback = Some((rule, ticks, labels, offset));
                if fitted {
                    break 'search;
                }
            }
        }
        let Some((rule, ticks, labels, offset)) = fallback else {
            return Self::default();
        };
        let minor = rule
            .minor()
            .and_then(|minor| minor.ticks(first, last))
            .unwrap_or_default();
        Self {
            ticks,
            minor,
            labels,
            offset,
        }
    }

    #[cfg(test)]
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
        millis(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.3f").unwrap())
    }

    fn at_most(count: usize) -> impl Fn(&[i64], &[String]) -> bool {
        move |_, labels| labels.len() <= count
    }

    /// Ticks, labels and offsets from Matplotlib 3.11 (`AutoDateLocator` with
    /// `ConciseDateFormatter`, UTC) for the same axis limits.
    #[test]
    fn matches_matplotlib() {
        /// Axis limits, then Matplotlib's ticks, labels and offset.
        type Case<'a> = (&'a str, &'a str, &'a [&'a str], &'a [&'a str], &'a str);
        let cases: &[Case] = &[
            (
                "2026-03-01 00:00:00.000",
                "2026-03-02 23:50:00.000",
                &[
                    "2026-03-01 00:00:00.000",
                    "2026-03-01 06:00:00.000",
                    "2026-03-01 12:00:00.000",
                    "2026-03-01 18:00:00.000",
                    "2026-03-02 00:00:00.000",
                    "2026-03-02 06:00:00.000",
                    "2026-03-02 12:00:00.000",
                    "2026-03-02 18:00:00.000",
                ],
                &[
                    "Mar-01", "06:00", "12:00", "18:00", "Mar-02", "06:00", "12:00", "18:00",
                ],
                "2026-Mar-02",
            ),
            (
                "2026-03-01 06:00:00.000",
                "2026-03-01 18:30:00.000",
                &[
                    "2026-03-01 06:00:00.000",
                    "2026-03-01 08:00:00.000",
                    "2026-03-01 10:00:00.000",
                    "2026-03-01 12:00:00.000",
                    "2026-03-01 14:00:00.000",
                    "2026-03-01 16:00:00.000",
                    "2026-03-01 18:00:00.000",
                ],
                &[
                    "06:00", "08:00", "10:00", "12:00", "14:00", "16:00", "18:00",
                ],
                "2026-Mar-01",
            ),
            (
                "2026-01-20 00:00:00.000",
                "2026-03-10 00:00:00.000",
                &[
                    "2026-01-22 00:00:00.000",
                    "2026-02-01 00:00:00.000",
                    "2026-02-08 00:00:00.000",
                    "2026-02-15 00:00:00.000",
                    "2026-02-22 00:00:00.000",
                    "2026-03-01 00:00:00.000",
                    "2026-03-08 00:00:00.000",
                ],
                &["22", "Feb", "08", "15", "22", "Mar", "08"],
                "2026-Mar",
            ),
            (
                "2024-05-01 00:00:00.000",
                "2026-02-01 00:00:00.000",
                &[
                    "2024-05-01 00:00:00.000",
                    "2024-07-01 00:00:00.000",
                    "2024-09-01 00:00:00.000",
                    "2024-11-01 00:00:00.000",
                    "2025-01-01 00:00:00.000",
                    "2025-03-01 00:00:00.000",
                    "2025-05-01 00:00:00.000",
                    "2025-07-01 00:00:00.000",
                    "2025-09-01 00:00:00.000",
                    "2025-11-01 00:00:00.000",
                    "2026-01-01 00:00:00.000",
                ],
                &[
                    "May", "Jul", "Sep", "Nov", "2025", "Mar", "May", "Jul", "Sep", "Nov", "2026",
                ],
                "",
            ),
            (
                "2026-03-01 10:00:59.200",
                "2026-03-01 10:01:00.900",
                &[
                    "2026-03-01 10:00:59.500",
                    "2026-03-01 10:01:00.000",
                    "2026-03-01 10:01:00.500",
                ],
                &["59.5", "10:01", "00.5"],
                "2026-Mar-01 10:01",
            ),
            (
                "2026-03-01 10:00:05.000",
                "2026-03-01 10:01:20.000",
                &[
                    "2026-03-01 10:00:10.000",
                    "2026-03-01 10:00:20.000",
                    "2026-03-01 10:00:30.000",
                    "2026-03-01 10:00:40.000",
                    "2026-03-01 10:00:50.000",
                    "2026-03-01 10:01:00.000",
                    "2026-03-01 10:01:10.000",
                    "2026-03-01 10:01:20.000",
                ],
                &["10", "20", "30", "40", "50", "10:01", "10", "20"],
                "2026-Mar-01 10:01",
            ),
            (
                "2026-03-31 22:10:00.000",
                "2026-04-01 01:50:00.000",
                &[
                    "2026-03-31 22:30:00.000",
                    "2026-03-31 23:00:00.000",
                    "2026-03-31 23:30:00.000",
                    "2026-04-01 00:00:00.000",
                    "2026-04-01 00:30:00.000",
                    "2026-04-01 01:00:00.000",
                    "2026-04-01 01:30:00.000",
                ],
                &[
                    "22:30", "23:00", "23:30", "00:00", "00:30", "01:00", "01:30",
                ],
                "2026-Apr-01",
            ),
            (
                "2026-03-22 00:00:00.000",
                "2026-05-11 00:00:00.000",
                &[
                    "2026-03-22 00:00:00.000",
                    "2026-04-01 00:00:00.000",
                    "2026-04-08 00:00:00.000",
                    "2026-04-15 00:00:00.000",
                    "2026-04-22 00:00:00.000",
                    "2026-05-01 00:00:00.000",
                    "2026-05-08 00:00:00.000",
                ],
                &["22", "Apr", "08", "15", "22", "May", "08"],
                "2026-May",
            ),
            (
                "2026-04-01 00:37:00.000",
                "2026-04-01 01:16:59.000",
                &[
                    "2026-04-01 00:40:00.000",
                    "2026-04-01 00:45:00.000",
                    "2026-04-01 00:50:00.000",
                    "2026-04-01 00:55:00.000",
                    "2026-04-01 01:00:00.000",
                    "2026-04-01 01:05:00.000",
                    "2026-04-01 01:10:00.000",
                    "2026-04-01 01:15:00.000",
                ],
                &[
                    "00:40", "00:45", "00:50", "00:55", "01:00", "01:05", "01:10", "01:15",
                ],
                "2026-Apr-01",
            ),
            (
                "2026-03-01 10:00:00.000",
                "2026-03-01 10:00:00.040",
                &[
                    "2026-03-01 10:00:00.000",
                    "2026-03-01 10:00:00.010",
                    "2026-03-01 10:00:00.020",
                    "2026-03-01 10:00:00.030",
                    "2026-03-01 10:00:00.040",
                ],
                &["10:00", "00.01", "00.02", "00.03", "00.04"],
                "2026-Mar-01 10:00",
            ),
            (
                "1900-01-01 00:00:00.000",
                "2100-01-01 00:00:00.000",
                &[
                    "1900-01-01 00:00:00.000",
                    "1920-01-01 00:00:00.000",
                    "1940-01-01 00:00:00.000",
                    "1960-01-01 00:00:00.000",
                    "1980-01-01 00:00:00.000",
                    "2000-01-01 00:00:00.000",
                    "2020-01-01 00:00:00.000",
                    "2040-01-01 00:00:00.000",
                    "2060-01-01 00:00:00.000",
                    "2080-01-01 00:00:00.000",
                    "2100-01-01 00:00:00.000",
                ],
                &[
                    "1900", "1920", "1940", "1960", "1980", "2000", "2020", "2040", "2060", "2080",
                    "2100",
                ],
                "",
            ),
            (
                "2026-02-03 00:00:00.000",
                "2026-02-28 12:00:00.000",
                &[
                    "2026-02-05 00:00:00.000",
                    "2026-02-09 00:00:00.000",
                    "2026-02-13 00:00:00.000",
                    "2026-02-17 00:00:00.000",
                    "2026-02-21 00:00:00.000",
                    "2026-02-25 00:00:00.000",
                ],
                &["05", "09", "13", "17", "21", "25"],
                "2026-Feb",
            ),
            (
                "2025-06-15 00:00:00.000",
                "2026-03-01 00:00:00.000",
                &[
                    "2025-07-01 00:00:00.000",
                    "2025-08-01 00:00:00.000",
                    "2025-09-01 00:00:00.000",
                    "2025-10-01 00:00:00.000",
                    "2025-11-01 00:00:00.000",
                    "2025-12-01 00:00:00.000",
                    "2026-01-01 00:00:00.000",
                    "2026-02-01 00:00:00.000",
                    "2026-03-01 00:00:00.000",
                ],
                &[
                    "Jul", "Aug", "Sep", "Oct", "Nov", "Dec", "2026", "Feb", "Mar",
                ],
                "",
            ),
            (
                "2026-03-01 10:00:00.000",
                "2026-03-01 10:00:07.000",
                &[
                    "2026-03-01 10:00:00.000",
                    "2026-03-01 10:00:01.000",
                    "2026-03-01 10:00:02.000",
                    "2026-03-01 10:00:03.000",
                    "2026-03-01 10:00:04.000",
                    "2026-03-01 10:00:05.000",
                    "2026-03-01 10:00:06.000",
                    "2026-03-01 10:00:07.000",
                ],
                &["10:00", "01", "02", "03", "04", "05", "06", "07"],
                "2026-Mar-01 10:00",
            ),
            (
                "2019-01-01 00:00:00.000",
                "2026-07-01 00:00:00.000",
                &[
                    "2019-01-01 00:00:00.000",
                    "2020-01-01 00:00:00.000",
                    "2021-01-01 00:00:00.000",
                    "2022-01-01 00:00:00.000",
                    "2023-01-01 00:00:00.000",
                    "2024-01-01 00:00:00.000",
                    "2025-01-01 00:00:00.000",
                    "2026-01-01 00:00:00.000",
                ],
                &[
                    "2019", "2020", "2021", "2022", "2023", "2024", "2025", "2026",
                ],
                "",
            ),
        ];
        for (first, last, ticks, labels, offset) in cases {
            let axis = TimeAxis::new(at(first), at(last), |_, _| true);
            let shown: Vec<_> = axis
                .ticks
                .iter()
                .map(|time| naive(*time).format("%Y-%m-%d %H:%M:%S%.3f").to_string())
                .collect();
            assert_eq!(shown, *ticks, "ticks for {first} to {last}");
            assert_eq!(axis.labels, *labels, "labels for {first} to {last}");
            assert_eq!(
                axis.offset.as_deref().unwrap_or(""),
                *offset,
                "offset for {first} to {last}"
            );
        }
    }

    #[test]
    fn fewer_ticks_when_matplotlibs_labels_would_overlap() {
        // Matplotlib puts eight ticks on two days; with room for four, the
        // interval widens to 12 hours, and with room for two, to days.
        let (first, last) = (at("2026-03-01 00:00:00.000"), at("2026-03-02 23:50:00.000"));
        let four = TimeAxis::new(first, last, at_most(4));
        assert_eq!(four.labels, ["Mar-01", "12:00", "Mar-02", "12:00"]);
        // Minor gridlines split each 12 hours into six.
        assert_eq!(four.minor[1] - four.minor[0], 2 * HOUR);
        assert_eq!(four.label(four.ticks[2]), "Mar-02");
        assert_eq!(four.label(four.ticks[2] + 1), "");
        let two = TimeAxis::full(first, last, at_most(2));
        assert_eq!(two.labels, ["2026-03-01", "2026-03-02"]);
        assert_eq!(two.offset, None);
        assert_eq!(two.minor[1] - two.minor[0], 6 * HOUR);
    }

    #[test]
    fn full_labels_name_the_whole_date() {
        let axis = TimeAxis::full(
            at("2026-03-01 06:00:00.000"),
            at("2026-03-01 18:30:00.000"),
            |_, _| true,
        );
        assert_eq!(axis.labels[..2], ["2026-03-01 06:00", "2026-03-01 08:00"]);
        assert_eq!(axis.offset, None);
        let months = TimeAxis::full(
            at("2024-05-01 00:00:00.000"),
            at("2026-02-01 00:00:00.000"),
            at_most(6),
        );
        // Matplotlib's two-monthly ticks are too many; four-monthly ticks fit.
        assert_eq!(
            months.labels,
            ["2024-05", "2024-09", "2025-01", "2025-05", "2025-09", "2026-01"]
        );
        // Wider labels fit fewer ticks along the same axis.
        let width =
            |_: &[i64], labels: &[String]| labels.iter().map(String::len).sum::<usize>() <= 60;
        let range = (at("2026-03-01 06:00:00.000"), at("2026-03-01 18:30:00.000"));
        let concise = TimeAxis::new(range.0, range.1, width);
        let complete = TimeAxis::full(range.0, range.1, width);
        assert!(complete.ticks.len() < concise.ticks.len());
    }

    #[test]
    fn falls_back_to_the_coarsest_rule_with_ticks() {
        let axis = TimeAxis::new(
            at("2026-03-01 00:00:00.000"),
            at("2026-03-02 00:00:00.000"),
            |_, _| false,
        );
        assert!(!axis.ticks.is_empty());
        let single = TimeAxis::new(
            at("2026-03-01 00:00:00.100"),
            at("2026-03-01 00:00:00.100"),
            |_, _| true,
        );
        assert!(single.ticks.len() <= 1);
        // Months count as `relativedelta` counts them, clamping to month ends.
        let months = |a, b| whole_months(naive(at(a)), naive(at(b)));
        assert_eq!(
            months("2026-01-31 00:00:00.000", "2026-02-28 00:00:00.000"),
            1
        );
        assert_eq!(
            months("2026-01-31 00:00:00.000", "2026-03-30 00:00:00.000"),
            1
        );
        assert_eq!(
            months("2026-01-31 00:00:00.000", "2026-03-31 00:00:00.000"),
            2
        );
        assert_eq!(
            months("2026-01-31 12:00:00.000", "2026-02-28 06:00:00.000"),
            0
        );
    }
}
