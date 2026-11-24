//! Statistics and tick positions for box, bar, histogram and scatter plots,
//! following Matplotlib's defaults where it has them.
use plotters::coord::{ranged1d::Ranged, types::RangedCoordf64};
use sensor_workbench::plot_view::{BarStatistic, ErrorBars, HistogramScale};

/// A quantile of sorted values with linear interpolation, as NumPy's default.
pub(super) fn quantile(sorted: &[f64], q: f64) -> f64 {
    let position = q * (sorted.len() - 1) as f64;
    let (low, high) = (position.floor() as usize, position.ceil() as usize);
    sorted[low] + (sorted[high] - sorted[low]) * (position - low as f64)
}

/// What one box shows, as Matplotlib's `boxplot` computes it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct BoxStats {
    pub q1: f64,
    pub median: f64,
    pub q3: f64,
    /// The furthest readings within 1.5 times the interquartile range of the
    /// box, or the box edge when there are none.
    pub low_whisker: f64,
    pub high_whisker: f64,
    pub mean: f64,
    /// Readings beyond the whiskers.
    pub outliers: Vec<f64>,
}

impl BoxStats {
    pub fn new(values: &[f64]) -> Option<Self> {
        if values.is_empty() {
            return None;
        }
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        let (q1, median, q3) = (
            quantile(&sorted, 0.25),
            quantile(&sorted, 0.5),
            quantile(&sorted, 0.75),
        );
        let reach = 1.5 * (q3 - q1);
        let low_whisker = sorted
            .iter()
            .copied()
            .find(|value| *value >= q1 - reach)
            .filter(|value| *value <= q1)
            .unwrap_or(q1);
        let high_whisker = sorted
            .iter()
            .rev()
            .copied()
            .find(|value| *value <= q3 + reach)
            .filter(|value| *value >= q3)
            .unwrap_or(q3);
        Some(Self {
            q1,
            median,
            q3,
            low_whisker,
            high_whisker,
            mean: sorted.iter().sum::<f64>() / sorted.len() as f64,
            outliers: sorted
                .into_iter()
                .filter(|value| *value < low_whisker || *value > high_whisker)
                .collect(),
        })
    }
}

/// The statistic a bar shows, or None for no readings.
pub(super) fn bar_value(values: &[f64], statistic: BarStatistic) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let sorted = || {
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted
    };
    Some(match statistic {
        BarStatistic::Mean => values.iter().sum::<f64>() / values.len() as f64,
        BarStatistic::Median => quantile(&sorted(), 0.5),
        BarStatistic::Sum => values.iter().sum(),
        BarStatistic::Count => values.len() as f64,
        BarStatistic::Min => values.iter().copied().fold(f64::INFINITY, f64::min),
        BarStatistic::Max => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    })
}

/// Half the length of an error bar around a mean: the sample standard
/// deviation, the standard error, or a 95% confidence interval from the normal
/// approximation (1.96 standard errors). None below two readings.
pub(super) fn error_bar(values: &[f64], kind: ErrorBars) -> Option<f64> {
    let count = values.len() as f64;
    if values.len() < 2 || kind == ErrorBars::None {
        return None;
    }
    let mean = values.iter().sum::<f64>() / count;
    let sd = (values
        .iter()
        .map(|value| (value - mean).powi(2))
        .sum::<f64>()
        / (count - 1.0))
        .sqrt();
    Some(match kind {
        ErrorBars::None => unreachable!(),
        ErrorBars::Sd => sd,
        ErrorBars::Se => sd / count.sqrt(),
        ErrorBars::Ci95 => 1.96 * sd / count.sqrt(),
    })
}

/// Equal-width bin edges spanning the readings, as NumPy's `histogram`: a
/// single value gets a bin of width one around it.
pub(super) fn bin_edges(low: f64, high: f64, bins: usize) -> Vec<f64> {
    let (low, high) = if low == high {
        (low - 0.5, high + 0.5)
    } else {
        (low, high)
    };
    let width = (high - low) / bins as f64;
    (0..=bins)
        .map(|index| {
            if index == bins {
                high
            } else {
                low + width * index as f64
            }
        })
        .collect()
}

/// Counts of readings in each bin. The last bin includes its right edge.
pub(super) fn histogram(values: &[f64], edges: &[f64]) -> Vec<f64> {
    let bins = edges.len() - 1;
    let (low, high) = (edges[0], edges[bins]);
    let mut counts = vec![0.0; bins];
    for value in values {
        if (low..=high).contains(value) {
            let index = (((value - low) / (high - low)) * bins as f64) as usize;
            counts[index.min(bins - 1)] += 1.0;
        }
    }
    counts
}

/// Bar heights from counts: as they are, as percentages of `total`, or as
/// densities whose area over `total` readings is one.
pub(super) fn normalise(
    counts: &[f64],
    total: f64,
    edges: &[f64],
    scale: HistogramScale,
) -> Vec<f64> {
    if total == 0.0 {
        return vec![0.0; counts.len()];
    }
    match scale {
        HistogramScale::Count => counts.to_vec(),
        HistogramScale::Percent => counts.iter().map(|count| count / total * 100.0).collect(),
        HistogramScale::Density => counts
            .iter()
            .zip(edges.windows(2))
            .map(|(count, edge)| count / (total * (edge[1] - edge[0])))
            .collect(),
    }
}

/// A tick label for a number: up to three decimals, without trailing zeros,
/// or scientific notation for very small or large values.
pub(super) fn format_number(value: f64) -> String {
    if value != 0.0 && (value.abs() < 0.01 || value.abs() >= 1e5) {
        format!("{value:.2e}")
    } else {
        format!("{value:.3}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

/// Ticks for a numeric axis: the most round values, up to ten, whose labels
/// `fit`, and minor ticks dividing each step in four or five, as Matplotlib's
/// `AutoMinorLocator` does.
pub(super) fn numeric_ticks(
    low: f64,
    high: f64,
    format: impl Fn(f64) -> String,
    fits: impl Fn(&[f64], &[String]) -> bool,
) -> (Vec<f64>, Vec<f64>, Vec<String>) {
    let axis = RangedCoordf64::from(low..high);
    let mut chosen = (Vec::new(), Vec::new());
    for count in (2..=10).rev() {
        let ticks = axis.key_points(count);
        let labels: Vec<_> = ticks.iter().copied().map(&format).collect();
        let fitted = fits(&ticks, &labels);
        chosen = (ticks, labels);
        if fitted {
            break;
        }
    }
    let (ticks, labels) = chosen;
    let minor = match ticks.as_slice() {
        [first, second, ..] => {
            let step = second - first;
            let mantissa = 10f64.powf(step.log10().rem_euclid(1.0));
            let divisions = if [1.0, 2.5, 5.0, 10.0]
                .iter()
                .any(|nice| (mantissa - nice).abs() < 1e-6)
            {
                5
            } else {
                4
            };
            let minor_step = step / f64::from(divisions);
            let start = ((low - first) / minor_step).ceil() as i64;
            let end = ((high - first) / minor_step).floor() as i64;
            (start..=end)
                .map(|index| first + minor_step * index as f64)
                .collect()
        }
        _ => Vec::new(),
    };
    (ticks, minor, labels)
}

/// Ticks at each category, labelled every n-th category where the labels of
/// all would not `fit`.
pub(super) fn category_ticks(
    names: &[String],
    fits: impl Fn(&[f64], &[String]) -> bool,
) -> (Vec<f64>, Vec<String>) {
    // Without a category column there is one unnamed category, and no ticks.
    if names.iter().all(String::is_empty) {
        return (Vec::new(), Vec::new());
    }
    let ticks: Vec<_> = (0..names.len()).map(|index| index as f64).collect();
    let mut every = 1;
    while every < names.len() {
        let shown: Vec<_> = (0..names.len()).step_by(every).collect();
        let positions: Vec<_> = shown.iter().map(|index| *index as f64).collect();
        let labels: Vec<_> = shown.iter().map(|index| names[*index].clone()).collect();
        if fits(&positions, &labels) {
            break;
        }
        every += 1;
    }
    let labels = names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            if index % every == 0 {
                name.clone()
            } else {
                String::new()
            }
        })
        .collect();
    (ticks, labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_statistics_match_matplotlib() {
        // numpy.percentile and matplotlib.cbook.boxplot_stats on the same data.
        let values = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 40.0];
        let stats = BoxStats::new(&values).unwrap();
        assert_eq!((stats.q1, stats.median, stats.q3), (3.25, 5.5, 7.75));
        assert_eq!((stats.low_whisker, stats.high_whisker), (1.0, 9.0));
        assert_eq!(stats.outliers, [40.0]);
        assert_eq!(stats.mean, 8.5);
        let single = BoxStats::new(&[2.0]).unwrap();
        assert_eq!((single.low_whisker, single.high_whisker), (2.0, 2.0));
        assert!(BoxStats::new(&[]).is_none());
    }

    #[test]
    fn bars_and_error_bars() {
        let values = [2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0];
        assert_eq!(bar_value(&values, BarStatistic::Mean), Some(5.0));
        assert_eq!(bar_value(&values, BarStatistic::Median), Some(4.5));
        assert_eq!(bar_value(&values, BarStatistic::Sum), Some(40.0));
        assert_eq!(bar_value(&values, BarStatistic::Count), Some(8.0));
        assert_eq!(bar_value(&values, BarStatistic::Min), Some(2.0));
        assert_eq!(bar_value(&values, BarStatistic::Max), Some(9.0));
        let sd = error_bar(&values, ErrorBars::Sd).unwrap();
        assert!((sd - (32.0f64 / 7.0).sqrt()).abs() < 1e-12);
        let se = error_bar(&values, ErrorBars::Se).unwrap();
        assert!((se - sd / 8f64.sqrt()).abs() < 1e-12);
        assert!((error_bar(&values, ErrorBars::Ci95).unwrap() - 1.96 * se).abs() < 1e-12);
        assert_eq!(error_bar(&[1.0], ErrorBars::Sd), None);
    }

    #[test]
    fn histograms_match_numpy() {
        // numpy.histogram([1, 2, 2, 3, 3, 3, 4], bins=3)
        let values = [1.0, 2.0, 2.0, 3.0, 3.0, 3.0, 4.0];
        let edges = bin_edges(1.0, 4.0, 3);
        assert_eq!(edges, [1.0, 2.0, 3.0, 4.0]);
        let counts = histogram(&values, &edges);
        assert_eq!(counts, [1.0, 2.0, 4.0]);
        let scaled = |total, scale| normalise(&counts, total, &edges, scale);
        assert_eq!(scaled(7.0, HistogramScale::Count), counts);
        let percent = scaled(7.0, HistogramScale::Percent);
        assert!((percent.iter().sum::<f64>() - 100.0).abs() < 1e-9);
        let density = scaled(7.0, HistogramScale::Density);
        assert!((density.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        // Out of 14 readings in the panel, these seven are half.
        let share = scaled(14.0, HistogramScale::Percent);
        assert!((share.iter().sum::<f64>() - 50.0).abs() < 1e-9);
        assert_eq!(scaled(0.0, HistogramScale::Percent), [0.0; 3]);
        assert_eq!(bin_edges(5.0, 5.0, 2), [4.5, 5.0, 5.5]);
    }

    #[test]
    fn ticks_fit_their_labels() {
        let (ticks, minor, labels) =
            numeric_ticks(0.0, 10.0, format_number, |ticks, _| ticks.len() <= 6);
        assert_eq!(labels, ["0", "2", "4", "6", "8", "10"]);
        assert_eq!(ticks.len(), 6);
        // Steps of two divide in four, as AutoMinorLocator divides them.
        assert!((minor[1] - minor[0] - 0.5).abs() < 1e-9);
        let names: Vec<String> = ["a", "b", "c", "d", "e"].map(String::from).into();
        let (ticks, labels) = category_ticks(&names, |ticks, _| ticks.len() <= 3);
        assert_eq!(ticks, [0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(labels, ["a", "", "c", "", "e"]);
    }
}
