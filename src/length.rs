//! Source length: the recorded duration of a source, ignoring logging gaps.

use crate::{ingest::ScanCancellation, model::*};
use anyhow::{Context, Result};
use polars::prelude::ParquetReader;
use polars::prelude::SerReader;
use std::{fs::File, path::Path};

/// An interval longer than this multiple of the sampling interval is a gap.
const GAP_NUMERATOR: i64 = 3;
const GAP_DENOMINATOR: i64 = 2;

/// Median of a non-empty slice. Even counts take the midpoint of the middle pair.
pub(crate) fn median(values: &mut [i64]) -> Option<i64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 1 {
        values[middle]
    } else {
        values[middle - 1] + (values[middle] - values[middle - 1]) / 2
    })
}

/// Calculate a source's length in milliseconds from its timestamps.
///
/// Timestamps are sorted and de-duplicated first, so the intervals are all positive.
///
/// * Default: sum the intervals that are not gaps. The reference sampling interval is the
///   schema's `sampling_seconds`, or the median positive interval when the schema omits it.
///   An interval is a gap when it exceeds 1.5 times the reference.
/// * `median_gap`: distinct timestamps multiplied by the median positive interval. A single
///   distinct timestamp has no interval, so it counts one schema sampling interval.
///
/// Returns `None` only when there are no timestamps. A source with nothing to measure
/// (one timestamp and no sampling interval) has length zero.
pub fn calculate(times: Vec<i64>, sampling_ms: Option<i64>, median_gap: bool) -> Option<i64> {
    timing(times, sampling_ms, median_gap).length_ms
}

#[derive(Default)]
pub(crate) struct SourceTiming {
    pub length_ms: Option<i64>,
    pub median_gap_ms: Option<i64>,
}

fn timing(mut times: Vec<i64>, sampling_ms: Option<i64>, median_gap: bool) -> SourceTiming {
    times.sort_unstable();
    times.dedup();
    if times.is_empty() {
        return SourceTiming::default();
    }
    let mut intervals: Vec<i64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let median_gap_ms = median(&mut intervals);
    let length_ms = if median_gap {
        let interval = median_gap_ms.or(sampling_ms).unwrap_or(0);
        i64::try_from(times.len()).map_or(i64::MAX, |n| n.saturating_mul(interval))
    } else if let Some(reference) = sampling_ms.or(median_gap_ms) {
        let limit = reference.saturating_mul(GAP_NUMERATOR) / GAP_DENOMINATOR;
        intervals
            .into_iter()
            .take_while(|interval| *interval <= limit)
            .fold(0_i64, i64::saturating_add)
    } else {
        0
    };
    SourceTiming {
        length_ms: Some(length_ms),
        median_gap_ms,
    }
}

/// Read each source's timestamps once and calculate both duration and cadence.
pub(crate) fn source_timing(
    workspace: &Path,
    source: &Source,
    median_gap: bool,
    cancellation: &ScanCancellation,
) -> Result<SourceTiming> {
    let mut times = Vec::with_capacity(source.shards.iter().map(|shard| shard.rows).sum());
    for shard in &source.shards {
        cancellation.check()?;
        let path = workspace.join("parquet").join(&shard.file);
        let frame =
            ParquetReader::new(File::open(&path).with_context(|| {
                format!("Could not open imported data file {}", path.display())
            })?)
            .with_columns(Some(vec![TIME.to_owned()]))
            .finish()?;
        times.extend(frame.column(TIME)?.i64()?.into_no_null_iter());
    }
    let sampling_ms = source
        .schema
        .sampling_seconds
        .map(|seconds| i64::from(seconds) * 1000);
    Ok(timing(times, sampling_ms, median_gap))
}

pub fn format_duration_ms(millis: i64) -> String {
    let millis = millis.max(0);
    let seconds = millis / 1000;
    let days = seconds / 86_400;
    let hours = seconds / 3_600 % 24;
    let minutes = seconds / 60 % 60;
    format!(
        "{days}d {hours:02}:{minutes:02}:{:02}.{:03}",
        seconds % 60,
        millis % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::{calculate, format_duration_ms};

    #[test]
    fn duration_format_preserves_days_and_fractional_seconds() {
        assert_eq!(format_duration_ms(0), "0d 00:00:00.000");
        assert_eq!(format_duration_ms(90_125_007), "1d 01:02:05.007");
    }

    const S: i64 = 1000;

    fn times(seconds: &[i64]) -> Vec<i64> {
        seconds.iter().map(|s| s * S).collect()
    }

    #[test]
    fn default_sums_non_gap_intervals_with_the_schema_interval() {
        // 30 s sampling; a one-hour gap between 60 s and 3660 s is excluded.
        let data = times(&[0, 30, 60, 3660, 3690]);
        assert_eq!(calculate(data, Some(30 * S), false), Some(90 * S));
    }

    #[test]
    fn default_falls_back_to_the_median_positive_interval() {
        // Median interval is 30 s, so the 1000 s step is a gap.
        let data = times(&[0, 30, 60, 1060, 1090, 1120]);
        assert_eq!(calculate(data, None, false), Some(120 * S));
    }

    #[test]
    fn default_counts_jitter_but_not_gaps_and_ignores_duplicates_and_order() {
        let data = times(&[90, 0, 30, 30, 61, 31]);
        // Sorted distinct: 0, 30, 31, 61, 90 -> intervals 30, 1, 30, 29, all <= 45 s.
        assert_eq!(calculate(data, Some(30 * S), false), Some(90 * S));
    }

    #[test]
    fn default_with_no_interval_is_zero() {
        assert_eq!(calculate(times(&[5]), None, false), Some(0));
        assert_eq!(calculate(times(&[5, 5]), Some(30 * S), false), Some(0));
        assert_eq!(calculate(Vec::new(), Some(30 * S), false), None);
    }

    #[test]
    fn median_option_multiplies_distinct_timestamps_by_the_median_interval() {
        // Distinct 0, 30, 60, 3660: intervals 30, 30, 3600 -> median 30 s; 4 x 30 s.
        let data = times(&[0, 30, 30, 60, 3660]);
        assert_eq!(calculate(data, Some(60 * S), true), Some(120 * S));
    }

    #[test]
    fn median_option_averages_the_middle_pair_for_even_counts() {
        // Intervals 10, 20 -> median 15 s; three timestamps.
        assert_eq!(calculate(times(&[0, 10, 30]), None, true), Some(45 * S));
    }

    #[test]
    fn median_option_single_timestamp_uses_one_schema_interval() {
        assert_eq!(calculate(times(&[7, 7]), Some(30 * S), true), Some(30 * S));
        assert_eq!(calculate(times(&[7]), None, true), Some(0));
    }
}
