//! Statistics and tick positions for box, bar, histogram and scatter plots,
//! following Matplotlib's defaults where it has them.
use crate::plot_view::{BarStatistic, ErrorBars, HistogramScale};
use plotters::coord::{ranged1d::Ranged, types::RangedCoordf64};

/// A quantile of sorted values with linear interpolation, as NumPy's default.
pub fn quantile(sorted: &[f64], q: f64) -> f64 {
    let position = q * (sorted.len() - 1) as f64;
    let (low, high) = (position.floor() as usize, position.ceil() as usize);
    sorted[low] + (sorted[high] - sorted[low]) * (position - low as f64)
}

/// What one box shows, as Matplotlib's `boxplot` computes it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxStats {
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
    /// For a violin, the density of the readings from the lowest to the
    /// highest, as (value, width) with the widest 1; empty for a box. With
    /// `log_shape`, the same of the readings' log10, for a log axis.
    pub shape: Vec<(f64, f64)>,
    pub log_shape: Vec<(f64, f64)>,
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
            shape: Vec::new(),
            log_shape: Vec::new(),
        })
    }

    /// The box with its violin's shape, on a linear and a log axis.
    pub fn with_violin(mut self, values: &[f64]) -> Self {
        self.shape = density_shape(values);
        let logged: Vec<f64> = values
            .iter()
            .filter(|value| **value > 0.0)
            .map(|value| value.log10())
            .collect();
        self.log_shape = density_shape(&logged);
        self
    }
}

/// How many points a violin's outline has.
const SHAPE_POINTS: usize = 128;

/// A Gaussian kernel density estimate of `values` with Silverman's
/// bandwidth, 0.9 · min(sd, IQR / 1.34) · n^(−1/5), from the lowest value to
/// the highest, scaled so its widest is 1. Empty when the values do not
/// vary. Large sets are binned first (2048 bins), which changes the
/// outline by far less than a pixel.
pub fn density_shape(values: &[f64]) -> Vec<(f64, f64)> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.len() < 2 {
        return Vec::new();
    }
    sorted.sort_by(f64::total_cmp);
    let (low, high) = (sorted[0], sorted[sorted.len() - 1]);
    let n = sorted.len() as f64;
    let mean = sorted.iter().sum::<f64>() / n;
    let sd = (sorted.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    let iqr = quantile(&sorted, 0.75) - quantile(&sorted, 0.25);
    let spread = if iqr > 0.0 { sd.min(iqr / 1.34) } else { sd };
    let bandwidth = 0.9 * spread * n.powf(-0.2);
    if !bandwidth.is_finite() || bandwidth <= 0.0 || high <= low {
        return Vec::new();
    }
    // (value, weight): the readings, or bin centres with counts.
    const BINS: usize = 2048;
    let weighted: Vec<(f64, f64)> = if sorted.len() > 4 * BINS {
        let width = (high - low) / BINS as f64;
        let mut counts = vec![0.0; BINS];
        for value in &sorted {
            let bin = (((value - low) / width) as usize).min(BINS - 1);
            counts[bin] += 1.0;
        }
        counts
            .into_iter()
            .enumerate()
            .filter(|(_, count)| *count > 0.0)
            .map(|(bin, count)| (low + (bin as f64 + 0.5) * width, count))
            .collect()
    } else {
        sorted.iter().map(|&value| (value, 1.0)).collect()
    };
    let mut shape: Vec<(f64, f64)> = (0..SHAPE_POINTS)
        .map(|index| {
            let at = low + (high - low) * index as f64 / (SHAPE_POINTS - 1) as f64;
            let density = weighted
                .iter()
                .map(|(value, weight)| {
                    let z = (at - value) / bandwidth;
                    weight * (-0.5 * z * z).exp()
                })
                .sum::<f64>();
            (at, density)
        })
        .collect();
    let widest = shape.iter().map(|(_, width)| *width).fold(0.0, f64::max);
    if widest <= 0.0 {
        return Vec::new();
    }
    for point in &mut shape {
        point.1 /= widest;
    }
    shape
}

/// The statistic a bar shows, or None for no readings.
pub fn bar_value(values: &[f64], statistic: BarStatistic) -> Option<f64> {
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
pub fn error_bar(values: &[f64], kind: ErrorBars) -> Option<f64> {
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
pub fn bin_edges(low: f64, high: f64, bins: usize) -> Vec<f64> {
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
pub fn histogram(values: &[f64], edges: &[f64]) -> Vec<f64> {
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
pub fn normalise(counts: &[f64], total: f64, edges: &[f64], scale: HistogramScale) -> Vec<f64> {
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
pub fn format_number(value: f64) -> String {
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
pub fn numeric_ticks(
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

/// Ticks along a log axis from `low` to `high`, in log10 units: at each
/// power of ten, or every few powers where the labels of all would not
/// `fit`, with minor ticks between; or, where fewer than three powers show,
/// at 1, 2 and 5 times each power, which Matplotlib labels there too.
pub fn log_ticks(low: f64, high: f64, fits: impl Fn(&[f64]) -> bool) -> (Vec<f64>, Vec<f64>) {
    let within = |tick: &f64| (low - 1e-9..=high + 1e-9).contains(tick);
    let at = |power: i64, multiple: u32| power as f64 + f64::from(multiple).log10();
    let (first, last) = (low.floor() as i64, high.ceil() as i64);
    let powers: Vec<i64> = (first..=last)
        .filter(|power| within(&(*power as f64)))
        .collect();
    if powers.len() >= 3 {
        let mut chosen = (powers.clone(), 1);
        for step in [1, 2, 3, 5, 10, 20, 50, 100] {
            let picked: Vec<i64> = powers
                .iter()
                .copied()
                .filter(|power| power.rem_euclid(step) == 0)
                .collect();
            if picked.len() < 2 && step > 1 {
                break;
            }
            let ticks: Vec<f64> = picked.iter().map(|power| *power as f64).collect();
            chosen = (picked, step);
            if fits(&ticks) {
                break;
            }
        }
        let (picked, step) = chosen;
        let major: Vec<f64> = picked.iter().map(|power| *power as f64).collect();
        let minor: Vec<f64> = if step == 1 {
            (first..=last)
                .flat_map(|power| (2..=9).map(move |multiple| at(power, multiple)))
                .filter(within)
                .collect()
        } else {
            powers
                .iter()
                .filter(|power| !picked.contains(power))
                .map(|power| *power as f64)
                .collect()
        };
        return (major, minor);
    }
    let multiples = |set: &[u32]| -> Vec<f64> {
        (first..=last)
            .flat_map(|power| set.iter().map(move |multiple| at(power, *multiple)))
            .filter(within)
            .collect()
    };
    let mut major = multiples(&[1, 2, 5]);
    if major.len() < 2 || !fits(&major) {
        let every = multiples(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        if major.len() < 2 {
            major = every;
        } else {
            let ones = multiples(&[1]);
            if ones.len() >= 2 {
                major = ones;
            }
        }
    }
    let minor = multiples(&[1, 2, 3, 4, 5, 6, 7, 8, 9])
        .into_iter()
        .filter(|tick| !major.iter().any(|major| (major - tick).abs() < 1e-9))
        .collect();
    (major, minor)
}

/// The value at a position along a log axis: exactly a whole multiple of a
/// power of ten where the position is one, so labels read 0.2 or 5000.
pub fn log_value(position: f64) -> f64 {
    let power = position.floor();
    let multiple = 10f64.powf(position - power);
    let whole = multiple.round();
    if (multiple - whole).abs() < 1e-6 && (1.0..=10.0).contains(&whole) {
        if power >= 0.0 {
            whole * 10f64.powi(power as i32)
        } else {
            whole / 10f64.powi(-power as i32)
        }
    } else {
        10f64.powf(position)
    }
}

/// Ticks at each category, labelled every n-th category where the labels of
/// all would not `fit`.
pub fn category_ticks(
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

/// Ticks for blocks of the same categories separated by blank spacers, as
/// in a paired plot: when not every name fits, every block keeps the same
/// names (every second within a block, and so on), and spacers get none.
pub fn block_ticks(
    names: &[String],
    fits: impl Fn(&[f64], &[String]) -> bool,
) -> (Vec<f64>, Vec<String>) {
    let size = names
        .iter()
        .position(String::is_empty)
        .unwrap_or(names.len());
    let pick = |every: usize| -> (Vec<f64>, Vec<String>) {
        names
            .iter()
            .enumerate()
            .filter(|(index, name)| !name.is_empty() && (index % (size + 1)).is_multiple_of(every))
            .map(|(index, name)| (index as f64, name.clone()))
            .unzip()
    };
    (1..=size.max(1))
        .map(pick)
        .find(|(ticks, labels)| fits(ticks, labels))
        .unwrap_or_else(|| pick(size.max(1)))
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
        // Blocks of the same names keep the same ones in each block.
        let blocks: Vec<String> = ["a", "b", "c", "", "a", "b", "c", "", "a", "b", "c"]
            .map(String::from)
            .into();
        let (ticks, labels) = block_ticks(&blocks, |ticks, _| ticks.len() <= 6);
        assert_eq!(ticks, [0.0, 2.0, 4.0, 6.0, 8.0, 10.0]);
        assert_eq!(labels, ["a", "c", "a", "c", "a", "c"]);
        let (ticks, labels) = block_ticks(&blocks, |_, _| false);
        assert_eq!(
            (ticks, labels),
            (
                vec![0.0, 4.0, 8.0],
                vec!["a".into(), "a".into(), "a".into()]
            )
        );
        let (_, labels) = block_ticks(&blocks, |_, _| true);
        assert_eq!(labels.len(), 9);
    }

    #[test]
    fn log_ticks_follow_powers_of_ten() {
        // Several decades: each power, with minor ticks at 2 to 9 times.
        let (major, minor) = log_ticks(0.0, 3.0, |_| true);
        assert_eq!(major, [0.0, 1.0, 2.0, 3.0]);
        assert_eq!(minor.len(), 3 * 8);
        // Too many labels: every second power, the others as minor ticks.
        let (major, minor) = log_ticks(-4.0, 4.0, |ticks| ticks.len() <= 5);
        assert_eq!(major, [-4.0, -2.0, 0.0, 2.0, 4.0]);
        assert_eq!(minor, [-3.0, -1.0, 1.0, 3.0]);
        // Within a decade: 1, 2 and 5 times each power.
        let (major, _) = log_ticks(1.0_f64.log10(), 60.0_f64.log10(), |_| true);
        let values: Vec<f64> = major.iter().map(|tick| log_value(*tick)).collect();
        assert_eq!(values, [1.0, 2.0, 5.0, 10.0, 20.0, 50.0]);
        assert_eq!(log_value(-1.0), 0.1);
        assert_eq!(log_value(3.0f64.log10() + 2.0), 300.0);
    }

    #[test]
    fn violins_trace_the_density_of_the_readings() {
        // Two clusters: around 2 and around 8, the second twice as large.
        let values: Vec<f64> = (0..100)
            .map(|i| 2.0 + (i % 10) as f64 * 0.05)
            .chain((0..200).map(|i| 8.0 + (i % 10) as f64 * 0.05))
            .collect();
        let shape = density_shape(&values);
        assert_eq!(shape.len(), SHAPE_POINTS);
        assert_eq!((shape[0].0, shape[SHAPE_POINTS - 1].0), (2.0, 8.45));
        let widest = shape
            .iter()
            .cloned()
            .fold((0.0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
        assert_eq!(widest.1, 1.0);
        assert!(
            (7.9..8.6).contains(&widest.0),
            "the larger cluster: {widest:?}"
        );
        // Between the clusters the shape nearly closes.
        let middle = shape.iter().find(|(at, _)| *at > 5.0).unwrap();
        assert!(middle.1 < 0.01, "{middle:?}");
        // Readings that do not vary have no shape.
        assert!(density_shape(&[3.0, 3.0, 3.0]).is_empty());
        assert!(density_shape(&[3.0]).is_empty());
    }

    #[test]
    fn binned_densities_match_exact_ones() {
        let values: Vec<f64> = (0..20_000)
            .map(|i| ((i * 7919) % 10_007) as f64 / 1000.0)
            .collect();
        let binned = density_shape(&values);
        let exact = density_shape(&values[..8000]);
        assert_eq!(binned.len(), exact.len());
        // The first 8000 are a fair sample: the outlines agree closely.
        for (a, b) in binned.iter().zip(&exact) {
            assert!((a.1 - b.1).abs() < 0.1, "{a:?} {b:?}");
        }
        let box_stats = BoxStats::new(&values).unwrap().with_violin(&values);
        assert!(!box_stats.shape.is_empty() && !box_stats.log_shape.is_empty());
        assert!(box_stats
            .log_shape
            .iter()
            .all(|(at, _)| *at <= 10.007f64.log10()));
    }
}
