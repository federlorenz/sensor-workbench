//! Values worked out along a timeline, from the readings around each one:
//! running statistics over a window of time, the change from the previous
//! reading, cumulative sums and integrals, and earlier or later readings.
//!
//! A timeline is one source's readings before an aggregation, or one
//! group's rows after it, put in time order. Values are `f64`, with NaN for
//! missing: numbers as they are, durations and datetimes in milliseconds.
use crate::{
    dataset::{FieldKind, Value},
    table_view::WindowOperation,
};
use anyhow::{bail, Result};
use std::collections::{BTreeMap, VecDeque};

const HOUR_MS: f64 = 3_600_000.0;

/// How a window step works out its values, as the step describes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WindowRule {
    pub operation: WindowOperation,
    /// For running statistics, the window's length; for the others, the
    /// longest gap between readings to bridge, or 0 for any.
    pub span_ms: i64,
    /// Running statistics: centre the window on each reading rather than
    /// ending it there.
    pub centred: bool,
    /// Previous and next: how many readings back or ahead.
    pub readings: u32,
}

/// The kind of the values `operation` gives for values of kind `input`.
pub(crate) fn output_kind(operation: WindowOperation, input: FieldKind) -> Result<FieldKind> {
    use FieldKind::*;
    use WindowOperation as W;
    let numeric = matches!(input, Number | Record);
    Ok(match operation {
        W::Count => Number,
        W::Mean | W::Median | W::Min | W::Max | W::Sum | W::Std | W::CumulativeSum if numeric => {
            Number
        }
        W::Mean | W::Median | W::Min | W::Max | W::Sum | W::Std | W::CumulativeSum
            if input == Duration =>
        {
            Duration
        }
        W::Min | W::Max if input == Timestamp => Timestamp,
        W::Difference if numeric => Number,
        W::Difference if matches!(input, Duration | Timestamp) => Duration,
        W::Rate | W::Integral if numeric => Number,
        W::Previous | W::Next if numeric => Number,
        W::Previous | W::Next if matches!(input, Duration | Timestamp | Boolean) => input,
        _ => bail!(
            "{} needs a column of {}",
            operation.label(),
            match operation {
                W::Rate | W::Integral => "numbers",
                W::Mean | W::Median | W::Sum | W::Std | W::CumulativeSum => {
                    "numbers or durations"
                }
                W::Min | W::Max | W::Difference => "numbers, durations or datetimes",
                _ => "numbers, durations, datetimes or true/false values",
            }
        ),
    })
}

/// A value as a number on the timeline: NaN when missing or not numeric.
pub(crate) fn number(value: &Value) -> f64 {
    match *value {
        Value::Number(number) => number,
        Value::Record(record) => record as f64,
        Value::Duration(millis) | Value::Timestamp(millis) => millis as f64,
        Value::Bool(flag) => f64::from(u8::from(flag)),
        _ => f64::NAN,
    }
}

/// A value as `operation` reads it: a count counts any value that is set,
/// the rest read numbers.
pub(crate) fn reading(operation: WindowOperation, value: &Value) -> f64 {
    match (operation, value) {
        (_, Value::Missing) => f64::NAN,
        (WindowOperation::Count, _) => 1.0,
        (_, value) => number(value),
    }
}

/// A number from the timeline as a value of `kind`.
pub(crate) fn value(number: f64, kind: FieldKind) -> Value {
    if !number.is_finite() {
        return Value::Missing;
    }
    match kind {
        FieldKind::Duration => Value::Duration(number.round() as i64),
        FieldKind::Timestamp => Value::Timestamp(number.round() as i64),
        FieldKind::Boolean => Value::Bool(number != 0.0),
        _ => Value::Number(number),
    }
}

/// Work out `rule` along one timeline: `times` in milliseconds (None where
/// a row has no time) and `values` (NaN where missing), row for row. Rows
/// are put in time order, keeping their order among equal times; a row
/// without a time gets NaN.
pub(crate) fn compute(rule: &WindowRule, times: &[Option<i64>], values: &[f64]) -> Vec<f64> {
    debug_assert_eq!(times.len(), values.len());
    let mut order: Vec<usize> = (0..times.len()).filter(|&i| times[i].is_some()).collect();
    order.sort_by_key(|&i| times[i]);
    let ts: Vec<i64> = order
        .iter()
        .map(|&i| times[i].unwrap_or_default())
        .collect();
    let xs: Vec<f64> = order.iter().map(|&i| values[i]).collect();
    let sorted = along(rule, &ts, &xs);
    let mut output = vec![f64::NAN; times.len()];
    for (&row, result) in order.iter().zip(sorted) {
        output[row] = result;
    }
    output
}

/// `rule` along readings already in time order.
fn along(rule: &WindowRule, ts: &[i64], xs: &[f64]) -> Vec<f64> {
    use WindowOperation as W;
    let within = |earlier: i64, later: i64| rule.span_ms <= 0 || later - earlier <= rule.span_ms;
    match rule.operation {
        W::Mean | W::Median | W::Min | W::Max | W::Sum | W::Count | W::Std => running(rule, ts, xs),
        W::Difference | W::Rate => {
            let mut previous: Option<usize> = None;
            let mut output = Vec::with_capacity(xs.len());
            for i in 0..xs.len() {
                if xs[i].is_nan() {
                    output.push(f64::NAN);
                    continue;
                }
                output.push(match previous {
                    Some(p) if within(ts[p], ts[i]) => {
                        let change = xs[i] - xs[p];
                        if rule.operation == W::Rate {
                            let hours = (ts[i] - ts[p]) as f64 / HOUR_MS;
                            if hours > 0.0 {
                                change / hours
                            } else {
                                f64::NAN
                            }
                        } else {
                            change
                        }
                    }
                    _ => f64::NAN,
                });
                previous = Some(i);
            }
            output
        }
        W::CumulativeSum => {
            let mut total = Sum::default();
            xs.iter()
                .map(|&x| {
                    if x.is_nan() {
                        f64::NAN
                    } else {
                        total.add(x);
                        total.value()
                    }
                })
                .collect()
        }
        W::Integral => {
            let mut total = Sum::default();
            let mut previous: Option<usize> = None;
            let mut output = Vec::with_capacity(xs.len());
            for i in 0..xs.len() {
                if xs[i].is_nan() {
                    output.push(f64::NAN);
                    continue;
                }
                if let Some(p) = previous.filter(|&p| within(ts[p], ts[i])) {
                    // The trapezoid between the two readings, in value-hours.
                    total.add((xs[p] + xs[i]) / 2.0 * (ts[i] - ts[p]) as f64 / HOUR_MS);
                }
                output.push(total.value());
                previous = Some(i);
            }
            output
        }
        W::Previous | W::Next => {
            let step = rule.readings.max(1) as usize;
            (0..xs.len())
                .map(|i| {
                    let other = if rule.operation == W::Previous {
                        i.checked_sub(step)
                    } else {
                        Some(i + step).filter(|&j| j < xs.len())
                    };
                    match other {
                        Some(j) if within(ts[i.min(j)], ts[i.max(j)]) => xs[j],
                        _ => f64::NAN,
                    }
                })
                .collect()
        }
    }
}

/// Running statistics: at each reading, over the readings in the window
/// (t − span, t], or (t − span/2, t + span/2] when centred. Missing values
/// are left out; a window with none gives NaN, or a count of 0.
fn running(rule: &WindowRule, ts: &[i64], xs: &[f64]) -> Vec<f64> {
    use WindowOperation as W;
    let span = rule.span_ms.max(1);
    // Each window holds at least its own reading.
    let (before, after) = if rule.centred {
        ((span / 2).max(1), span / 2)
    } else {
        (span, 0)
    };
    let mut stats = Running::new(rule.operation);
    let (mut low, mut high) = (0, 0);
    let mut output = Vec::with_capacity(xs.len());
    for i in 0..xs.len() {
        while high < xs.len() && ts[high] <= ts[i] + after {
            stats.add(high, xs[high]);
            high += 1;
        }
        while ts[low] <= ts[i] - before {
            stats.remove(low, xs[low]);
            low += 1;
        }
        output.push(match rule.operation {
            W::Count => stats.count as f64,
            _ if stats.count == 0 => f64::NAN,
            _ => stats.value(),
        });
    }
    output
}

/// The readings in a running window, kept as each statistic needs them.
struct Running {
    operation: WindowOperation,
    count: usize,
    sum: Sum,
    squares: Sum,
    /// The first value added since the window was last empty, subtracted
    /// before squaring to keep the variance accurate for large values.
    shift: f64,
    /// Indices of candidate minimums or maximums, in order.
    extremes: VecDeque<(usize, f64)>,
    median: Median,
}

impl Running {
    fn new(operation: WindowOperation) -> Self {
        Self {
            operation,
            count: 0,
            sum: Sum::default(),
            squares: Sum::default(),
            shift: 0.0,
            extremes: VecDeque::new(),
            median: Median::default(),
        }
    }

    fn add(&mut self, index: usize, x: f64) {
        use WindowOperation as W;
        if x.is_nan() {
            return;
        }
        if self.count == 0 {
            self.shift = x;
        }
        self.count += 1;
        match self.operation {
            W::Mean | W::Sum | W::Std => {
                let shifted = x - self.shift;
                self.sum.add(shifted);
                self.squares.add(shifted * shifted);
            }
            W::Min | W::Max => {
                let keep = |kept: f64| {
                    if self.operation == W::Min {
                        kept < x
                    } else {
                        kept > x
                    }
                };
                while self.extremes.back().is_some_and(|&(_, kept)| !keep(kept)) {
                    self.extremes.pop_back();
                }
                self.extremes.push_back((index, x));
            }
            W::Median => self.median.add(x),
            _ => {}
        }
    }

    fn remove(&mut self, index: usize, x: f64) {
        use WindowOperation as W;
        if x.is_nan() {
            return;
        }
        self.count -= 1;
        match self.operation {
            W::Mean | W::Sum | W::Std => {
                if self.count == 0 {
                    // Start again exactly, so rounding does not build up.
                    self.sum = Sum::default();
                    self.squares = Sum::default();
                } else {
                    let shifted = x - self.shift;
                    self.sum.add(-shifted);
                    self.squares.add(-(shifted * shifted));
                }
            }
            W::Min | W::Max => {
                if self
                    .extremes
                    .front()
                    .is_some_and(|&(kept, _)| kept == index)
                {
                    self.extremes.pop_front();
                }
            }
            W::Median => self.median.remove(x),
            _ => {}
        }
    }

    fn value(&self) -> f64 {
        use WindowOperation as W;
        let n = self.count as f64;
        match self.operation {
            W::Mean => self.shift + self.sum.value() / n,
            W::Sum => self.shift * n + self.sum.value(),
            W::Std => {
                if self.count < 2 {
                    return f64::NAN;
                }
                let mean = self.sum.value() / n;
                let variance = (self.squares.value() - n * mean * mean) / (n - 1.0);
                variance.max(0.0).sqrt()
            }
            W::Min | W::Max => self.extremes.front().map_or(f64::NAN, |&(_, x)| x),
            W::Median => self.median.value(),
            _ => f64::NAN,
        }
    }
}

/// A sum with Neumaier's compensation, so that adding and taking away many
/// values keeps its accuracy.
#[derive(Clone, Copy, Default)]
struct Sum {
    total: f64,
    compensation: f64,
}

impl Sum {
    fn add(&mut self, x: f64) {
        let total = self.total + x;
        if self.total.abs() >= x.abs() {
            self.compensation += (self.total - total) + x;
        } else {
            self.compensation += (x - total) + self.total;
        }
        self.total = total;
    }

    fn value(&self) -> f64 {
        self.total + self.compensation
    }
}

/// The median of a changing set of values: the lower half and the upper
/// half, each a counted set, kept within one value of each other in size.
#[derive(Default)]
struct Median {
    lower: BTreeMap<Key, usize>,
    upper: BTreeMap<Key, usize>,
    lower_len: usize,
    upper_len: usize,
}

/// An `f64` ordered as numbers are, for use as a map key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key(u64);

impl Key {
    fn new(x: f64) -> Self {
        let bits = x.to_bits();
        Self(if bits >> 63 == 1 {
            !bits
        } else {
            bits | 1 << 63
        })
    }

    fn get(self) -> f64 {
        let bits = self.0;
        f64::from_bits(if bits >> 63 == 1 {
            bits & !(1 << 63)
        } else {
            !bits
        })
    }
}

impl Median {
    fn add(&mut self, x: f64) {
        let key = Key::new(x);
        if self
            .lower
            .last_key_value()
            .is_some_and(|(&top, _)| key <= top)
        {
            *self.lower.entry(key).or_default() += 1;
            self.lower_len += 1;
        } else {
            *self.upper.entry(key).or_default() += 1;
            self.upper_len += 1;
        }
        self.balance();
    }

    fn remove(&mut self, x: f64) {
        let key = Key::new(x);
        if take(&mut self.lower, key) {
            self.lower_len -= 1;
        } else if take(&mut self.upper, key) {
            self.upper_len -= 1;
        }
        self.balance();
    }

    /// Keep the lower half the same size as the upper, or one larger.
    fn balance(&mut self) {
        while self.lower_len > self.upper_len + 1 {
            let (&key, _) = self
                .lower
                .last_key_value()
                .expect("lower half is not empty");
            take(&mut self.lower, key);
            *self.upper.entry(key).or_default() += 1;
            self.lower_len -= 1;
            self.upper_len += 1;
        }
        while self.upper_len > self.lower_len {
            let (&key, _) = self
                .upper
                .first_key_value()
                .expect("upper half is not empty");
            take(&mut self.upper, key);
            *self.lower.entry(key).or_default() += 1;
            self.upper_len -= 1;
            self.lower_len += 1;
        }
    }

    fn value(&self) -> f64 {
        let Some((&low, _)) = self.lower.last_key_value() else {
            return f64::NAN;
        };
        if self.lower_len > self.upper_len {
            low.get()
        } else {
            let (&high, _) = self.upper.first_key_value().expect("halves are balanced");
            (low.get() + high.get()) / 2.0
        }
    }
}

/// Take one `key` from a counted set; false if it holds none.
fn take(set: &mut BTreeMap<Key, usize>, key: Key) -> bool {
    match set.get_mut(&key) {
        Some(count) if *count > 1 => {
            *count -= 1;
            true
        }
        Some(_) => {
            set.remove(&key);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WindowOperation as W;

    const MIN: i64 = 60_000;

    fn rule(operation: WindowOperation, span_ms: i64) -> WindowRule {
        WindowRule {
            operation,
            span_ms,
            centred: false,
            readings: 1,
        }
    }

    fn at_minutes(minutes: &[i64]) -> Vec<Option<i64>> {
        minutes.iter().map(|&m| Some(m * MIN)).collect()
    }

    fn same(actual: &[f64], expected: &[f64]) {
        assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
        for (a, e) in actual.iter().zip(expected) {
            assert!(
                (a.is_nan() && e.is_nan()) || (a - e).abs() <= 1e-9 * e.abs().max(1.0),
                "{actual:?} vs {expected:?}"
            );
        }
    }

    /// The statistic over each trailing window, worked out directly.
    fn brute(
        operation: WindowOperation,
        span: i64,
        centred: bool,
        ts: &[i64],
        xs: &[f64],
    ) -> Vec<f64> {
        let (before, after) = if centred {
            ((span / 2).max(1), span / 2)
        } else {
            (span, 0)
        };
        ts.iter()
            .map(|&t| {
                let mut window: Vec<f64> = ts
                    .iter()
                    .zip(xs)
                    .filter(|&(&u, x)| u > t - before && u <= t + after && !x.is_nan())
                    .map(|(_, &x)| x)
                    .collect();
                let n = window.len() as f64;
                if operation == W::Count {
                    return n;
                }
                if window.is_empty() {
                    return f64::NAN;
                }
                window.sort_by(f64::total_cmp);
                let mean = window.iter().sum::<f64>() / n;
                match operation {
                    W::Mean => mean,
                    W::Sum => window.iter().sum(),
                    W::Min => window[0],
                    W::Max => window[window.len() - 1],
                    W::Median => {
                        let mid = window.len() / 2;
                        if window.len() % 2 == 1 {
                            window[mid]
                        } else {
                            (window[mid - 1] + window[mid]) / 2.0
                        }
                    }
                    W::Std if window.len() > 1 => {
                        (window.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt()
                    }
                    _ => f64::NAN,
                }
            })
            .collect()
    }

    #[test]
    fn running_statistics_match_working_them_out_directly() {
        // Irregular times, repeated times, gaps and missing values.
        let ts: Vec<i64> = [0, 1, 2, 2, 3, 5, 9, 10, 11, 30, 31, 32, 33, 40]
            .iter()
            .map(|m| m * MIN)
            .collect();
        let xs = [
            4.0,
            f64::NAN,
            7.5,
            -2.0,
            1e9,
            3.0,
            3.0,
            f64::NAN,
            0.25,
            12.0,
            11.0,
            10.0,
            f64::NAN,
            8.0,
        ];
        let times: Vec<_> = ts.iter().map(|&t| Some(t)).collect();
        for operation in [W::Mean, W::Median, W::Min, W::Max, W::Sum, W::Count, W::Std] {
            for span in [1, 3, 5, 60] {
                for centred in [false, true] {
                    let rule = WindowRule {
                        centred,
                        ..rule(operation, span * MIN)
                    };
                    same(
                        &compute(&rule, &times, &xs),
                        &brute(operation, span * MIN, centred, &ts, &xs),
                    );
                }
            }
        }
    }

    #[test]
    fn rows_are_put_in_time_order_and_back() {
        let times = vec![Some(2 * MIN), None, Some(0), Some(MIN)];
        let xs = [3.0, 100.0, 1.0, 2.0];
        same(
            &compute(&rule(W::CumulativeSum, 0), &times, &xs),
            &[6.0, f64::NAN, 1.0, 3.0],
        );
        same(
            &compute(&rule(W::Mean, 2 * MIN), &times, &xs),
            &[2.5, f64::NAN, 1.0, 1.5],
        );
    }

    #[test]
    fn changes_between_readings_bridge_only_short_gaps() {
        let times = at_minutes(&[0, 10, 20, 30, 120]);
        let xs = [1.0, 3.0, f64::NAN, 4.0, 10.0];
        same(
            &compute(&rule(W::Difference, 0), &times, &xs),
            &[f64::NAN, 2.0, f64::NAN, 1.0, 6.0],
        );
        // At most 30 minutes apart: the last reading is 90 minutes on.
        same(
            &compute(&rule(W::Difference, 30 * MIN), &times, &xs),
            &[f64::NAN, 2.0, f64::NAN, 1.0, f64::NAN],
        );
        // Per hour: +2 in 10 minutes is +12 an hour, +1 in 20 minutes +3.
        same(
            &compute(&rule(W::Rate, 0), &times, &xs),
            &[f64::NAN, 12.0, f64::NAN, 3.0, 4.0],
        );
    }

    #[test]
    fn integrals_add_trapezoids_in_value_hours() {
        let times = at_minutes(&[0, 30, 60, 240]);
        let xs = [10.0, 20.0, 20.0, 20.0];
        // 15 + 10 for the first hour; the 3-hour gap adds 60 unless skipped.
        same(
            &compute(&rule(W::Integral, 0), &times, &xs),
            &[0.0, 7.5, 17.5, 77.5],
        );
        same(
            &compute(&rule(W::Integral, 60 * MIN), &times, &xs),
            &[0.0, 7.5, 17.5, 17.5],
        );
    }

    #[test]
    fn earlier_and_later_readings_count_rows() {
        let times = at_minutes(&[0, 1, 2, 60]);
        let xs = [1.0, f64::NAN, 3.0, 4.0];
        let two_back = WindowRule {
            readings: 2,
            ..rule(W::Previous, 0)
        };
        same(
            &compute(&two_back, &times, &xs),
            &[f64::NAN, f64::NAN, 1.0, f64::NAN],
        );
        same(
            &compute(&rule(W::Next, 0), &times, &xs),
            &[f64::NAN, 3.0, 4.0, f64::NAN],
        );
        same(
            &compute(&rule(W::Next, 5 * MIN), &times, &xs),
            &[f64::NAN, 3.0, f64::NAN, f64::NAN],
        );
    }

    #[test]
    fn kinds_follow_the_column() {
        use FieldKind::*;
        assert_eq!(output_kind(W::Mean, Record).unwrap(), Number);
        assert_eq!(output_kind(W::Mean, Duration).unwrap(), Duration);
        assert_eq!(output_kind(W::Difference, Timestamp).unwrap(), Duration);
        assert_eq!(output_kind(W::Max, Timestamp).unwrap(), Timestamp);
        assert_eq!(output_kind(W::Previous, Boolean).unwrap(), Boolean);
        assert_eq!(output_kind(W::Count, Text).unwrap(), Number);
        assert!(output_kind(W::Mean, Timestamp).is_err());
        assert!(output_kind(W::Integral, Duration).is_err());
        assert!(output_kind(W::Rate, Text).is_err());
    }

    #[test]
    fn median_keys_order_as_numbers() {
        let mut keys: Vec<_> = [3.5, -0.0, -7.25, 1e300, -1e300, 0.0, 2.0]
            .map(Key::new)
            .to_vec();
        keys.sort();
        let back: Vec<f64> = keys.iter().map(|key| key.get()).collect();
        assert_eq!(back, [-1e300, -7.25, -0.0, 0.0, 2.0, 3.5, 1e300]);
    }
}
