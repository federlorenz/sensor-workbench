//! Lines fitted to scatter points and Bland–Altman agreement, as used to
//! compare a sensor with a reference.

/// A least-squares line `y = slope · x + intercept`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearFit {
    pub slope: f64,
    /// Zero for a line through the origin.
    pub intercept: f64,
    /// For an ordinary fit, the squared correlation of X and Y. For a fit
    /// through zero, 1 − Σ(y − ŷ)² / Σy², as Excel and R's `lm(y ~ 0 + x)`
    /// report it: the line is measured against zero, not against the mean.
    pub r_squared: f64,
    pub count: usize,
}

impl LinearFit {
    /// Fit points with finite coordinates. None with fewer than two such
    /// points, or when X does not vary (or, through zero, is all zero).
    pub fn new(points: &[(f64, f64)], through_origin: bool) -> Option<Self> {
        let finite = || {
            points
                .iter()
                .copied()
                .filter(|(x, y)| x.is_finite() && y.is_finite())
        };
        let count = finite().count();
        if count < 2 {
            return None;
        }
        if through_origin {
            let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
            for (x, y) in finite() {
                xx += x * x;
                xy += x * y;
                yy += y * y;
            }
            if xx == 0.0 {
                return None;
            }
            let slope = xy / xx;
            let residual: f64 = finite().map(|(x, y)| (y - slope * x).powi(2)).sum();
            let r_squared = if yy == 0.0 { 1.0 } else { 1.0 - residual / yy };
            return Some(Self {
                slope,
                intercept: 0.0,
                r_squared,
                count,
            });
        }
        // Two passes: centring first keeps sums of large readings exact.
        let n = count as f64;
        let (sum_x, sum_y) = finite().fold((0.0, 0.0), |(sx, sy), (x, y)| (sx + x, sy + y));
        let (mean_x, mean_y) = (sum_x / n, sum_y / n);
        let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
        for (x, y) in finite() {
            let (dx, dy) = (x - mean_x, y - mean_y);
            xx += dx * dx;
            xy += dx * dy;
            yy += dy * dy;
        }
        if xx == 0.0 {
            return None;
        }
        let slope = xy / xx;
        // Y that does not vary lies on the fitted line exactly.
        let r_squared = if yy == 0.0 {
            1.0
        } else {
            (xy * xy / (xx * yy)).min(1.0)
        };
        Some(Self {
            slope,
            intercept: mean_y - slope * mean_x,
            r_squared,
            count,
        })
    }

    pub fn at(&self, x: f64) -> f64 {
        self.slope * x + self.intercept
    }

    /// Such as `y = 1.023x + 0.4127`, to four significant figures.
    pub fn equation(&self) -> String {
        self.equation_of("x", "y")
    }

    /// The equation with X and Y named, such as `log₁₀ y` for a fit made
    /// on a log axis.
    fn equation_of(&self, x: &str, y: &str) -> String {
        let slope = significant(self.slope);
        let gap = if x.contains(' ') { " " } else { "" };
        if self.intercept == 0.0 {
            return format!("{y} = {slope}{gap}{x}");
        }
        let sign = if self.intercept < 0.0 { '−' } else { '+' };
        format!(
            "{y} = {slope}{gap}{x} {sign} {}",
            significant(self.intercept.abs())
        )
    }

    /// The equation, R² and count, for the plot.
    pub fn summary(&self) -> String {
        self.summary_on(false, false)
    }

    /// The summary of a fit made on log axes, where it fits log10 of the
    /// values: a power law on two log axes.
    pub fn summary_on(&self, log_x: bool, log_y: bool) -> String {
        let name = |log: bool, axis: &'static str| {
            if log {
                format!("log₁₀ {axis}")
            } else {
                axis.to_owned()
            }
        };
        format!(
            "{}, R² = {:.3}, n = {}",
            self.equation_of(&name(log_x, "x"), &name(log_y, "y")),
            self.r_squared,
            self.count
        )
    }
}

/// Bland–Altman agreement of Y with X: the mean difference (bias) and the
/// limits within which 95% of differences are expected, bias ± 1.96 times
/// their standard deviation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Agreement {
    pub bias: f64,
    /// Sample standard deviation of the differences.
    pub sd: f64,
    pub count: usize,
}

impl Agreement {
    /// The multiple of the standard deviation that the limits lie at.
    pub const LIMIT: f64 = 1.96;

    /// From the differences of points with finite coordinates; None with
    /// fewer than two.
    pub fn new(points: &[(f64, f64)]) -> Option<Self> {
        let differences: Vec<f64> = points
            .iter()
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .map(|(x, y)| y - x)
            .collect();
        if differences.len() < 2 {
            return None;
        }
        let n = differences.len() as f64;
        let bias = differences.iter().sum::<f64>() / n;
        let variance = differences
            .iter()
            .map(|difference| (difference - bias).powi(2))
            .sum::<f64>()
            / (n - 1.0);
        Some(Self {
            bias,
            sd: variance.sqrt(),
            count: differences.len(),
        })
    }

    /// The lower and upper limits of agreement.
    pub fn limits(&self) -> (f64, f64) {
        (
            self.bias - Self::LIMIT * self.sd,
            self.bias + Self::LIMIT * self.sd,
        )
    }

    pub fn summary(&self) -> String {
        let (low, high) = self.limits();
        format!(
            "bias = {}, limits {} to {}, n = {}",
            significant(self.bias),
            significant(low),
            significant(high),
            self.count
        )
    }
}

/// How far Y is from X, such as a sensor from a reference instrument:
/// the mean difference Y − X (bias), the mean absolute difference (MAE)
/// and the root mean square difference (RMSE).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ErrorMetrics {
    pub bias: f64,
    pub mae: f64,
    pub rmse: f64,
    pub count: usize,
}

impl ErrorMetrics {
    /// From the points with finite coordinates; None without any.
    pub fn new(points: &[(f64, f64)]) -> Option<Self> {
        let differences: Vec<f64> = points
            .iter()
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .map(|(x, y)| y - x)
            .collect();
        if differences.is_empty() {
            return None;
        }
        let n = differences.len() as f64;
        Some(Self {
            bias: differences.iter().sum::<f64>() / n,
            mae: differences.iter().map(|d| d.abs()).sum::<f64>() / n,
            rmse: (differences.iter().map(|d| d * d).sum::<f64>() / n).sqrt(),
            count: differences.len(),
        })
    }

    pub fn summary(&self) -> String {
        format!(
            "Y − X: bias = {}, MAE = {}, RMSE = {}, n = {}",
            significant(self.bias),
            significant(self.mae),
            significant(self.rmse),
            self.count
        )
    }
}

/// Bland–Altman coordinates: the mean of X and Y, and Y − X.
pub fn agreement_point((x, y): (f64, f64)) -> (f64, f64) {
    ((x + y) / 2.0, y - x)
}

/// Four significant figures, without trailing zeros or exponent noise, with
/// a true minus sign in front.
pub fn significant(value: f64) -> String {
    significant_figures(value, 4)
}

/// `figures` significant figures (at least one), as [`significant`] writes
/// four.
pub fn significant_figures(value: f64, figures: usize) -> String {
    if value == 0.0 || !value.is_finite() {
        return format!("{}", if value == 0.0 { 0.0 } else { value });
    }
    let figures = figures.max(1);
    let magnitude = value.abs().log10().floor() as i32;
    let text = if !(-4..6).contains(&magnitude) {
        let text = format!("{value:.precision$e}", precision = figures - 1);
        match text.split_once('e') {
            Some((mantissa, exponent)) if mantissa.contains('.') => {
                let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
                format!("{mantissa}e{exponent}")
            }
            _ => text,
        }
    } else {
        let decimals = (figures as i32 - 1 - magnitude).max(0) as usize;
        let text = format!("{value:.decimals$}");
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text
        }
    };
    match text.strip_prefix('-') {
        Some(magnitude) => format!("−{magnitude}"),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn least_squares_matches_numpy() {
        // np.polyfit(x, y, 1) and np.corrcoef(x, y)[0, 1] ** 2.
        let points = [(1.0, 2.1), (2.0, 3.9), (3.0, 6.2), (4.0, 7.8), (5.0, 10.1)];
        let fit = LinearFit::new(&points, false).unwrap();
        assert!((fit.slope - 1.99).abs() < 1e-12, "{fit:?}");
        assert!((fit.intercept - 0.05).abs() < 1e-12, "{fit:?}");
        assert!((fit.r_squared - 0.997_305_328_9).abs() < 1e-9, "{fit:?}");
        assert_eq!(fit.count, 5);
        assert_eq!(fit.equation(), "y = 1.99x + 0.05");

        // np.linalg.lstsq(x[:, None], y): slope Σxy / Σx² = 110.2 / 55.
        let origin = LinearFit::new(&points, true).unwrap();
        assert!((origin.slope - 110.2 / 55.0).abs() < 1e-12);
        assert_eq!(origin.intercept, 0.0);
        let residual: f64 = points
            .iter()
            .map(|(x, y)| (y - origin.slope * x).powi(2))
            .sum();
        let total: f64 = points.iter().map(|(_, y)| y * y).sum();
        assert!((origin.r_squared - (1.0 - residual / total)).abs() < 1e-15);
        assert_eq!(origin.equation(), "y = 2.004x");

        // Readings near a large offset fit as well as small ones.
        let shifted: Vec<_> = points.iter().map(|(x, y)| (x + 1e9, y + 1e9)).collect();
        let fit = LinearFit::new(&shifted, false).unwrap();
        assert!((fit.slope - 1.99).abs() < 1e-6, "{fit:?}");

        // Too few points, or X that does not vary, give no line.
        assert!(LinearFit::new(&[(1.0, 1.0)], false).is_none());
        assert!(LinearFit::new(&[(1.0, 1.0), (1.0, 2.0)], false).is_none());
        assert!(LinearFit::new(&[(1.0, f64::NAN), (2.0, 2.0)], false).is_none());
        let negative = LinearFit {
            slope: -0.5,
            intercept: -12.345_67,
            r_squared: 0.5,
            count: 3,
        };
        assert_eq!(negative.equation(), "y = −0.5x − 12.35");
    }

    #[test]
    fn agreement_limits_use_the_sample_deviation() {
        let points = [(10.0, 11.0), (20.0, 19.5), (30.0, 32.0), (40.0, 41.5)];
        let agreement = Agreement::new(&points).unwrap();
        // Differences 1, −0.5, 2, 1.5: mean 1, sample SD sqrt(7/6).
        assert!((agreement.bias - 1.0).abs() < 1e-15);
        assert!((agreement.sd - (7.0_f64 / 6.0).sqrt()).abs() < 1e-15);
        let (low, high) = agreement.limits();
        assert!((high - low - 2.0 * 1.96 * agreement.sd).abs() < 1e-12);
        assert_eq!(agreement_point((10.0, 11.0)), (10.5, 1.0));
        assert_eq!(
            agreement.summary(),
            "bias = 1, limits −1.117 to 3.117, n = 4"
        );
    }

    #[test]
    fn numbers_keep_four_significant_figures() {
        assert_eq!(significant(1.023456), "1.023");
        assert_eq!(significant(0.000_123_456), "0.0001235");
        assert_eq!(significant(12_345.6), "12346");
        assert_eq!(significant(2.0), "2");
        assert_eq!(significant(-0.5), "−0.5");
        assert_eq!(significant(1.5e-7), "1.5e-7");
        assert_eq!(significant(0.0), "0");
        assert_eq!(significant_figures(21.3456, 3), "21.3");
        assert_eq!(significant_figures(1234.6, 3), "1235");
        assert_eq!(significant_figures(-0.04567, 2), "−0.046");
    }

    #[test]
    fn error_metrics_of_y_against_x() {
        // Differences 1, −1, 3: bias 1, MAE 5/3, RMSE √(11/3).
        let points = [(0.0, 1.0), (2.0, 1.0), (4.0, 7.0), (f64::NAN, 3.0)];
        let errors = ErrorMetrics::new(&points).unwrap();
        assert_eq!((errors.bias, errors.count), (1.0, 3));
        assert!((errors.mae - 5.0 / 3.0).abs() < 1e-12);
        assert!((errors.rmse - (11.0f64 / 3.0).sqrt()).abs() < 1e-12);
        assert_eq!(
            errors.summary(),
            "Y − X: bias = 1, MAE = 1.667, RMSE = 1.915, n = 3"
        );
        assert!(ErrorMetrics::new(&[(f64::NAN, 1.0)]).is_none());
    }
}
