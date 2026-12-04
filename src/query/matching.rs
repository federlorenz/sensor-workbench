//! Readings from other sources at about the same time as each row: the
//! nearest one within a tolerance, or the mean of those within it. Rows
//! never take readings from their own source.
use std::collections::BTreeMap;

use crate::table_view::MatchMode;

/// The readings rows can take, in time order, with sums to take means of
/// any stretch of them quickly, overall and for each source.
#[derive(Default)]
pub(crate) struct Readings {
    times: Vec<i64>,
    values: Vec<f64>,
    sources: Vec<usize>,
    sums: Vec<f64>,
    /// Each source's own readings, to leave out a row's source.
    by_source: BTreeMap<usize, Series>,
}

#[derive(Default)]
struct Series {
    times: Vec<i64>,
    sums: Vec<f64>,
}

impl Readings {
    /// Readings as (time, value, source), in any order; missing values are
    /// left out.
    pub(crate) fn new(mut readings: Vec<(i64, f64, usize)>) -> Self {
        readings.retain(|(_, value, _)| value.is_finite());
        readings.sort_by_key(|&(time, _, source)| (time, source));
        let mut built = Self::default();
        let mut total = 0.0;
        built.sums.push(0.0);
        for &(time, value, source) in &readings {
            built.times.push(time);
            built.values.push(value);
            built.sources.push(source);
            total += value;
            built.sums.push(total);
            let series = built.by_source.entry(source).or_insert_with(|| Series {
                times: Vec::new(),
                sums: vec![0.0],
            });
            let last = *series.sums.last().unwrap_or(&0.0);
            series.times.push(time);
            series.sums.push(last + value);
        }
        built
    }

    /// The value for a row of `source` at `time`, or NaN if no other
    /// source has a reading within `tolerance` of it.
    pub(crate) fn find(&self, mode: MatchMode, time: i64, tolerance: i64, source: usize) -> f64 {
        match mode {
            MatchMode::Nearest => self.nearest(time, tolerance, source),
            MatchMode::Mean => self.mean(time, tolerance, source),
        }
    }

    fn nearest(&self, time: i64, tolerance: i64, source: usize) -> f64 {
        let at = self.times.partition_point(|&t| t < time);
        // The closest earlier (or equal) and later readings of other sources.
        let earlier = (0..at)
            .rev()
            .take_while(|&i| time - self.times[i] <= tolerance)
            .find(|&i| self.sources[i] != source);
        let later = (at..self.times.len())
            .take_while(|&i| self.times[i] - time <= tolerance)
            .find(|&i| self.sources[i] != source);
        let best = match (earlier, later) {
            (Some(e), Some(l)) => {
                if self.times[l] - time < time - self.times[e] {
                    Some(l)
                } else {
                    Some(e)
                }
            }
            (found, None) | (None, found) => found,
        };
        best.map_or(f64::NAN, |i| self.values[i])
    }

    fn mean(&self, time: i64, tolerance: i64, source: usize) -> f64 {
        let range = |times: &[i64]| {
            (
                times.partition_point(|&t| t < time - tolerance),
                times.partition_point(|&t| t <= time + tolerance),
            )
        };
        let (low, high) = range(&self.times);
        let mut sum = self.sums[high] - self.sums[low];
        let mut count = high - low;
        if let Some(own) = self.by_source.get(&source) {
            let (low, high) = range(&own.times);
            sum -= own.sums[high] - own.sums[low];
            count -= high - low;
        }
        if count == 0 {
            f64::NAN
        } else {
            sum / count as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;

    fn readings() -> Readings {
        // Source 1 reads every 10 minutes from 0, source 2 at 5 and 35,
        // source 3 (the row's own, below) every minute.
        let mut all: Vec<_> = (0..6).map(|i| (i * 10 * MIN, i as f64, 1)).collect();
        all.push((5 * MIN, 100.0, 2));
        all.push((35 * MIN, f64::NAN, 2));
        all.extend((0..60).map(|i| (i * MIN, -1.0, 3)));
        Readings::new(all)
    }

    #[test]
    fn the_nearest_reading_of_another_source() {
        let readings = readings();
        let nearest = |time, tolerance| readings.find(MatchMode::Nearest, time, tolerance, 3);
        assert_eq!(nearest(12 * MIN, 5 * MIN), 1.0);
        // 5 minutes from 0 and from 10: the earlier wins; source 2 is at 5.
        assert_eq!(nearest(5 * MIN, 5 * MIN), 100.0);
        assert_eq!(nearest(15 * MIN, 5 * MIN), 1.0);
        assert_eq!(nearest(16 * MIN, 5 * MIN), 2.0);
        // The missing reading at 35 is left out, and nothing is within 2.
        assert!(nearest(35 * MIN, 2 * MIN).is_nan());
        assert!(nearest(200 * MIN, 30 * MIN).is_nan());
        // Its own source is never taken, however near: source 1's own
        // reading at 10 is passed over for source 3's.
        assert_eq!(readings.find(MatchMode::Nearest, 10 * MIN, 0, 1), -1.0);
        assert!(readings.find(MatchMode::Nearest, 35 * MIN, 0, 3).is_nan());
    }

    #[test]
    fn the_mean_of_other_sources_readings() {
        let readings = readings();
        let mean =
            |time, tolerance, source| readings.find(MatchMode::Mean, time, tolerance, source);
        // Within 5 minutes of 5: 0 and 1 from source 1, 100 from source 2.
        assert_eq!(mean(5 * MIN, 5 * MIN, 3), 101.0 / 3.0);
        // From source 2 itself, only source 1's and 3's.
        let own_left_out = (0.0 + 1.0 - 11.0) / 13.0;
        assert!((mean(5 * MIN, 5 * MIN, 2) - own_left_out).abs() < 1e-12);
        assert!(mean(500 * MIN, MIN, 3).is_nan());
    }
}
