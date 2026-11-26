//! Events in an events plot: where they start along each path, the readings
//! around each start, and the line and band through them.
use crate::desktop::plot_marks::quantile;
use sensor_workbench::{
    dataset::Value,
    plot_view::{ErrorBand, PairSummary},
    query::{display_view_cell, student_t},
};

const MINUTE_MS: f64 = 60_000.0;

/// The most moments the summary line is worked out at, so a long window over
/// frequent readings stays quick to draw.
const MAX_MOMENTS: usize = 2_000;

/// One event's readings around its start, as (minutes from the start,
/// reading), in pieces broken where readings are missing.
pub(super) type Trace = Vec<Vec<(f64, f64)>>;

/// The summary line at each moment, None where no event has a reading, and
/// its band there, None where it has none.
type Summary = (Vec<(f64, Option<f64>)>, Vec<Option<(f64, f64)>>);

/// Where readings rise above `level`: a reading above it, after one at or
/// below it, when no reading was above it in the `gap_ms` before. The quiet
/// gap must lie within the readings, so a rise sooner than the gap after the
/// first reading is not an event, as what came before it is unknown.
pub(super) fn level_starts(path: &[(f64, Option<f64>)], level: f64, gap_ms: f64) -> Vec<f64> {
    let mut starts = Vec::new();
    let mut first = None;
    let mut was_above = None;
    let mut last_above: Option<f64> = None;
    for &(time, value) in path {
        let Some(value) = value else {
            continue;
        };
        let first = *first.get_or_insert(time);
        let above = value > level;
        let quiet = time - last_above.unwrap_or(first) >= gap_ms;
        if above && was_above == Some(false) && quiet {
            starts.push(time);
        }
        if above {
            last_above = Some(time);
        }
        was_above = Some(above);
    }
    starts
}

/// Whether a marker value is set: not missing, empty, zero or false.
fn is_set(value: &Value) -> bool {
    match value {
        Value::Missing | Value::Bool(false) => false,
        Value::Number(number) => *number != 0.0 && !number.is_nan(),
        Value::Record(number) | Value::Duration(number) => *number != 0,
        Value::Text(text) => !text.trim().is_empty(),
        Value::Bool(true) | Value::Timestamp(_) => true,
    }
}

/// Where a marker column changes to `wanted`, as written or as a number;
/// with nothing wanted, where it changes to any value that is set.
pub(super) fn marker_starts(changes: &[(f64, Value)], field: &str, wanted: &str) -> Vec<f64> {
    let wanted = wanted.trim();
    let number: Option<f64> = wanted.parse().ok();
    let matches = |value: &Value| {
        if wanted.is_empty() {
            return is_set(value);
        }
        let as_number = match value {
            Value::Number(value) => Some(*value),
            Value::Record(value) => Some(*value as f64),
            Value::Duration(millis) => Some(sensor_workbench::duration::hours(*millis)),
            _ => None,
        };
        match (number, as_number) {
            (Some(number), Some(value)) => number == value,
            _ => display_view_cell(field, value.clone())
                .trim()
                .eq_ignore_ascii_case(wanted),
        }
    };
    changes
        .iter()
        .filter(|(_, value)| matches(value))
        .map(|(time, _)| *time)
        .collect()
}

/// Each event's readings from `before_ms` before its start to `after_ms`
/// after, in minutes from the start. The path is in time order.
pub(super) fn traces(
    path: &[(f64, Option<f64>)],
    starts: &[f64],
    before_ms: f64,
    after_ms: f64,
) -> Vec<Trace> {
    starts
        .iter()
        .map(|&start| {
            let from = path.partition_point(|(time, _)| *time < start - before_ms);
            let mut pieces = Vec::new();
            let mut piece = Vec::new();
            for &(time, value) in path[from..]
                .iter()
                .take_while(|(time, _)| *time <= start + after_ms)
            {
                match value {
                    Some(value) => piece.push(((time - start) / MINUTE_MS, value)),
                    None if !piece.is_empty() => pieces.push(std::mem::take(&mut piece)),
                    None => {}
                }
            }
            if !piece.is_empty() {
                pieces.push(piece);
            }
            pieces
        })
        .filter(|pieces: &Trace| !pieces.is_empty())
        .collect()
}

/// The summary line through the events and its band, at evenly spaced
/// moments across the window: as often as the readings come (the median
/// step between them), each event's readings near a moment averaged so that
/// it counts once there. The line is None where no event has a reading; the
/// band needs two events, and goes with its statistic: SD, SE or a 95%
/// confidence interval (Student's t) around a mean, the interquartile range
/// around a median.
pub(super) fn summary(
    events: &[Trace],
    (before, after): (f64, f64),
    line: PairSummary,
    band: ErrorBand,
) -> Summary {
    if line == PairSummary::None || events.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut steps: Vec<f64> = events
        .iter()
        .flatten()
        .flat_map(|piece| piece.windows(2).map(|pair| pair[1].0 - pair[0].0))
        .filter(|step| *step > 0.0)
        .collect();
    steps.sort_by(f64::total_cmp);
    let span = before + after;
    let step = if steps.is_empty() {
        1.0
    } else {
        quantile(&steps, 0.5)
    }
    .max(span / MAX_MOMENTS as f64);
    let first = (-before / step).ceil() as i64;
    let last = (after / step).floor() as i64;
    let moments = (last - first + 1).max(0) as usize;
    // Each event's mean reading near each moment.
    let mut at_moment: Vec<Vec<f64>> = vec![Vec::new(); moments];
    for event in events {
        let mut sums = vec![(0.0, 0usize); moments];
        for &(minute, value) in event.iter().flatten() {
            let index = (minute / step).round() as i64 - first;
            if (0..moments as i64).contains(&index) {
                let sum = &mut sums[index as usize];
                *sum = (sum.0 + value, sum.1 + 1);
            }
        }
        for (values, (sum, count)) in at_moment.iter_mut().zip(sums) {
            if count > 0 {
                values.push(sum / count as f64);
            }
        }
    }
    at_moment
        .into_iter()
        .enumerate()
        .map(|(index, mut values)| {
            let minute = (first + index as i64) as f64 * step;
            if values.is_empty() {
                return ((minute, None), None);
            }
            values.sort_by(f64::total_cmp);
            let count = values.len() as f64;
            let mean = values.iter().sum::<f64>() / count;
            let sd = || {
                (values
                    .iter()
                    .map(|value| (value - mean).powi(2))
                    .sum::<f64>()
                    / (count - 1.0))
                    .sqrt()
            };
            let centre = match line {
                PairSummary::Median => quantile(&values, 0.5),
                _ => mean,
            };
            let spread = match (line, band) {
                _ if values.len() < 2 => None,
                (PairSummary::Mean, ErrorBand::Sd) => Some(sd()),
                (PairSummary::Mean, ErrorBand::Se) => Some(sd() / count.sqrt()),
                (PairSummary::Mean, ErrorBand::Ci) => {
                    Some(student_t::quantile(0.975, count - 1.0) * sd() / count.sqrt())
                }
                _ => None,
            };
            let band = match (line, band) {
                (PairSummary::Median, ErrorBand::Iqr) if values.len() >= 2 => {
                    Some((quantile(&values, 0.25), quantile(&values, 0.75)))
                }
                _ => spread.map(|spread| (mean - spread, mean + spread)),
            };
            ((minute, Some(centre)), band)
        })
        .unzip()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minutes(points: &[(f64, f64)]) -> Vec<(f64, Option<f64>)> {
        points
            .iter()
            .map(|&(minute, value)| (minute * MINUTE_MS, Some(value)))
            .collect()
    }

    #[test]
    fn rises_after_a_quiet_gap_start_events() {
        // Readings every 10 minutes: rises at 60, 100 (too soon after the
        // first) and 250 minutes; a rise at the very start is unknown.
        let mut points = vec![(0.0, 50.0)];
        points.extend((1..40).map(|step| {
            let minute = f64::from(step) * 10.0;
            let high = matches!(step, 6 | 7 | 10 | 25 | 26 | 27);
            (minute, if high { 80.0 } else { 10.0 })
        }));
        let path = minutes(&points);
        let starts = level_starts(&path, 40.0, 60.0 * MINUTE_MS);
        assert_eq!(starts, [60.0 * MINUTE_MS, 250.0 * MINUTE_MS]);
        // Without a gap, every rise from at or below the level counts.
        assert_eq!(level_starts(&path, 40.0, 0.0).len(), 3);
        // A longer gap leaves out the rise an hour after the first reading,
        // which was above the level.
        assert_eq!(
            level_starts(&path, 40.0, 70.0 * MINUTE_MS),
            [250.0 * MINUTE_MS]
        );
    }

    #[test]
    fn marker_changes_start_events() {
        let changes = vec![
            (1.0, Value::Text("cooking".into())),
            (2.0, Value::Text(String::new())),
            (3.0, Value::Text("Heating".into())),
            (4.0, Value::Number(0.0)),
            (5.0, Value::Number(1.0)),
        ];
        assert_eq!(marker_starts(&changes, "activity", ""), [1.0, 3.0, 5.0]);
        assert_eq!(marker_starts(&changes, "activity", "heating"), [3.0]);
        assert_eq!(marker_starts(&changes, "activity", "1"), [5.0]);
    }

    #[test]
    fn traces_and_their_mean_line_up_on_the_start() {
        // Two events, each rising by 10 a minute from its start, one with a
        // missing reading.
        let mut path = Vec::new();
        for start in [100.0, 200.0] {
            for minute in -5..=5 {
                let value = if minute < 0 {
                    0.0
                } else {
                    f64::from(minute) * 10.0 + start / 100.0
                };
                path.push(((start + f64::from(minute)) * MINUTE_MS, Some(value)));
            }
        }
        path[15].1 = None;
        let starts = [100.0 * MINUTE_MS, 200.0 * MINUTE_MS];
        let events = traces(&path, &starts, 2.0 * MINUTE_MS, 3.0 * MINUTE_MS);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].len(), 1);
        assert_eq!(events[0][0].first(), Some(&(-2.0, 0.0)));
        assert_eq!(events[0][0].last(), Some(&(3.0, 31.0)));
        // The second breaks at its missing reading, a minute before.
        assert_eq!(events[1].len(), 2);
        let (line, band) = summary(&events, (2.0, 3.0), PairSummary::Mean, ErrorBand::Ci);
        let minutes: Vec<f64> = line.iter().map(|(minute, _)| *minute).collect();
        assert_eq!(minutes, [-2.0, -1.0, 0.0, 1.0, 2.0, 3.0]);
        assert_eq!(line[1].1, Some(0.0));
        assert_eq!(line[5].1, Some(31.5));
        // One event a minute before: no band there.
        assert_eq!(band[1], None);
        assert_eq!(band[0], Some((0.0, 0.0)));
        // 1 and 2 at the start: a mean of 1.5, t(0.975, 1) × 0.5 either side.
        let (low, high) = band[2].unwrap();
        assert!((high - 1.5 - 12.706_204_736 * 0.5).abs() < 1e-6, "{high}");
        assert!((1.5 - low - (high - 1.5)).abs() < 1e-9);
        let (line, band) = summary(&events, (2.0, 3.0), PairSummary::Median, ErrorBand::Iqr);
        assert_eq!(line[2].1, Some(1.5));
        assert_eq!(band[2], Some((1.25, 1.75)));
        assert!(
            summary(&events, (2.0, 3.0), PairSummary::None, ErrorBand::Ci)
                .0
                .is_empty()
        );
    }
}
