use super::*;
use crate::table_view::{AggregateStage, Statistic, TimeBin, WINDOW_START};

pub(crate) mod completeness;
mod events;
mod grouped;
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn field_kind(
    columns: &DatasetColumns,
    stage: &AggregateStage,
    name: &str,
) -> Result<FieldKind> {
    let spec = &stage.specification;
    if spec.group_by.iter().any(|field| field == name) {
        return edited::edited_kind(columns, &stage.input, name);
    }
    if let Some(bin) = spec.time.as_ref().filter(|_| name == WINDOW_START) {
        return window_kind(columns, stage, bin);
    }
    if spec.calendar_fields().any(|field| field == name) {
        return Ok(FieldKind::Record);
    }
    if spec.events.is_some() {
        if let Some((_, kind)) = events::fields()
            .into_iter()
            .find(|(field, _)| *field == name)
        {
            return Ok(kind);
        }
    }
    let (_, input, stat) = spec
        .statistic_inputs()
        .find(|(field, _, _)| field == name)
        .with_context(|| format!("Unknown aggregate column {name:?}"))?;
    Ok(stat.field_kind(edited::edited_kind(columns, &stage.input, input)?))
}

/// Time bins of a datetime start at datetimes; of a duration, such as
/// elapsed, at durations.
fn window_kind(
    columns: &DatasetColumns,
    stage: &AggregateStage,
    bin: &TimeBin,
) -> Result<FieldKind> {
    Ok(
        match edited::edited_kind(columns, &stage.input, &bin.field)? {
            FieldKind::Duration => FieldKind::Duration,
            _ => FieldKind::Timestamp,
        },
    )
}

pub(super) fn schema(
    columns: &DatasetColumns,
    stage: &AggregateStage,
) -> Result<Vec<(String, FieldKind)>> {
    let spec = &stage.specification;
    for field in &spec.values {
        let kind = edited::edited_kind(columns, &stage.input, field)?;
        ensure!(
            matches!(
                kind,
                FieldKind::Number | FieldKind::Record | FieldKind::Duration
            ),
            "Aggregation value column {field:?} must be numeric or a duration"
        );
    }
    if let Some(bin) = &spec.time {
        let kind = edited::edited_kind(columns, &stage.input, &bin.field)?;
        ensure!(
            matches!(kind, FieldKind::Timestamp | FieldKind::Duration),
            "Column {:?} must be a datetime or a duration for time bins",
            bin.field
        );
    }
    ensure!(
        !stage.input.is_aggregated()
            || !spec.statistics.iter().any(|statistic| statistic.is_timed()),
        "twmean, time_above and pct_above weight each reading by the time it stands for: \
         take them of readings, not of an aggregated table"
    );
    if let Some(rule) = &spec.events {
        let kind = edited::edited_kind(columns, &stage.input, &rule.column)?;
        ensure!(
            matches!(kind, FieldKind::Number | FieldKind::Record),
            "Events are found in a column of numbers; {:?} is not one",
            rule.column
        );
    }
    let time_fields = spec.calendar.iter().map(|calendar| &calendar.field).chain(
        spec.completeness
            .iter()
            .map(|screen| &screen.interval.field)
            .chain(spec.events.iter().map(|rule| &rule.time)),
    );
    for field in time_fields {
        ensure!(
            edited::edited_kind(columns, &stage.input, field)? == FieldKind::Timestamp,
            "Column {field:?} must be a datetime"
        );
    }
    let mut fields = spec
        .group_by
        .iter()
        .map(|field| {
            Ok((
                field.clone(),
                edited::edited_kind(columns, &stage.input, field)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(bin) = &spec.time {
        fields.push((WINDOW_START.to_owned(), window_kind(columns, stage, bin)?));
    }
    if spec.events.is_some() {
        fields.extend(
            events::fields()
                .into_iter()
                .map(|(name, kind)| (name.to_owned(), kind)),
        );
    }
    fields.extend(
        spec.calendar_fields()
            .map(|name| (name.to_owned(), FieldKind::Record)),
    );
    for (name, input, stat) in spec.statistic_inputs() {
        let kind = stat.field_kind(edited::edited_kind(columns, &stage.input, input)?);
        fields.push((name, kind));
    }
    Ok(fields)
}

/// Student's t distribution, for confidence intervals of a mean.
pub mod student_t {
    use std::{cell::RefCell, collections::HashMap};

    /// ln Γ(x) for x > 0 (Lanczos, g = 7), accurate to about 1e-15.
    fn ln_gamma(x: f64) -> f64 {
        const COEFFICIENTS: [f64; 9] = [
            0.999_999_999_999_809_9,
            676.520_368_121_885_1,
            -1_259.139_216_722_402_8,
            771.323_428_777_653_1,
            -176.615_029_162_140_6,
            12.507_343_278_686_905,
            -0.138_571_095_265_720_12,
            9.984_369_578_019_572e-6,
            1.505_632_735_149_311_6e-7,
        ];
        if x < 0.5 {
            // Reflection.
            let pi = std::f64::consts::PI;
            return (pi / (pi * x).sin()).ln() - ln_gamma(1.0 - x);
        }
        let x = x - 1.0;
        let mut sum = COEFFICIENTS[0];
        for (index, coefficient) in COEFFICIENTS.iter().enumerate().skip(1) {
            sum += coefficient / (x + index as f64);
        }
        let t = x + 7.5;
        0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + sum.ln()
    }

    /// The regularised incomplete beta function I_x(a, b), by Lentz's
    /// continued fraction.
    fn incomplete_beta(x: f64, a: f64, b: f64) -> f64 {
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        if x > (a + 1.0) / (a + b + 2.0) {
            return 1.0 - incomplete_beta(1.0 - x, b, a);
        }
        let front = (ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln())
            .exp()
            / a;
        const TINY: f64 = 1e-300;
        let (mut c, mut d) = (1.0, 1.0 - (a + b) * x / (a + 1.0));
        d = if d.abs() < TINY { TINY } else { d };
        d = 1.0 / d;
        let mut fraction = d;
        for m in 1..=300 {
            let m = f64::from(m);
            for numerator in [
                m * (b - m) * x / ((a + 2.0 * m - 1.0) * (a + 2.0 * m)),
                -(a + m) * (a + b + m) * x / ((a + 2.0 * m) * (a + 2.0 * m + 1.0)),
            ] {
                d = 1.0 + numerator * d;
                d = if d.abs() < TINY { TINY } else { d };
                c = 1.0 + numerator / c;
                c = if c.abs() < TINY { TINY } else { c };
                d = 1.0 / d;
                fraction *= c * d;
            }
            if (c * d - 1.0).abs() < 1e-15 {
                break;
            }
        }
        front * fraction
    }

    /// P(T ≤ t) for `df` degrees of freedom.
    pub fn cdf(t: f64, df: f64) -> f64 {
        let tail = 0.5 * incomplete_beta(df / (df + t * t), df / 2.0, 0.5);
        if t >= 0.0 {
            1.0 - tail
        } else {
            tail
        }
    }

    /// The t with P(T ≤ t) = p, for 0.5 ≤ p < 1, by bisection on the CDF.
    /// Results are kept, since groups share their degrees of freedom.
    pub fn quantile(p: f64, df: f64) -> f64 {
        thread_local! {
            static KNOWN: RefCell<HashMap<(u64, u64), f64>> = RefCell::new(HashMap::new());
        }
        if !(0.5..1.0).contains(&p) || df.is_nan() || df <= 0.0 {
            return f64::NAN;
        }
        let key = (p.to_bits(), df.to_bits());
        if let Some(t) = KNOWN.with(|known| known.borrow().get(&key).copied()) {
            return t;
        }
        let mut high = 2.0;
        while cdf(high, df) < p && high < 1e12 {
            high *= 2.0;
        }
        let mut low = 0.0;
        for _ in 0..200 {
            let middle = 0.5 * (low + high);
            if cdf(middle, df) < p {
                low = middle;
            } else {
                high = middle;
            }
            if high - low <= 1e-13 * high.max(1.0) {
                break;
            }
        }
        let t = 0.5 * (low + high);
        KNOWN.with(|known| {
            let mut known = known.borrow_mut();
            if known.len() > 4096 {
                known.clear();
            }
            known.insert(key, t);
        });
        t
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn quantiles_match_published_tables() {
            for (p, df, expected) in [
                (0.975, 1.0, 12.706_204_736),
                (0.975, 2.0, 4.302_652_730),
                (0.975, 5.0, 2.570_581_836),
                (0.975, 10.0, 2.228_138_852),
                (0.975, 30.0, 2.042_272_456),
                (0.975, 1e7, 1.959_964_222),
                (0.95, 9.0, 1.833_112_933),
                (0.995, 4.0, 4.604_094_871),
                (0.5, 3.0, 0.0),
            ] {
                let t = super::quantile(p, df);
                assert!(
                    (t - expected).abs() < 1e-8 * expected.max(1.0),
                    "t({p}, {df}) = {t}, expected {expected}"
                );
            }
            assert!(super::quantile(0.975, 0.0).is_nan());
        }
    }
}

fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(value) if value.is_finite() => Some(*value),
        Value::Record(value) => Some(*value as f64),
        // Durations are summarised in milliseconds.
        Value::Duration(millis) => Some(*millis as f64),
        _ => None,
    }
}

#[derive(Default)]
struct Measures {
    count: i64,
    sum: f64,
    min: f64,
    max: f64,
    extra: Option<Box<ExtraMeasures>>,
}

struct ExtraMeasures {
    samples: Option<Vec<f64>>,
    variance: Option<Variance>,
    /// Readings with their times and sources, for statistics weighted by
    /// the time each reading stands for.
    timed: Option<Timed>,
}

struct Timed {
    /// (source, time in milliseconds, value).
    readings: Vec<(u32, i64, f64)>,
    threshold: f64,
}

impl Timed {
    fn new(threshold: Option<f64>) -> Self {
        Self {
            readings: Vec::new(),
            threshold: threshold.unwrap_or(f64::NAN),
        }
    }
}

/// The time each reading stands for, in milliseconds, with its value:
/// until its source's next reading, but at most twice the source's usual
/// (median) interval; a reading before a longer gap, and a source's last
/// reading, stand for the usual interval. A source with a single reading
/// takes the usual interval of the others, and with none known every
/// reading counts equally.
fn time_weights(readings: &mut [(u32, i64, f64)]) -> Vec<(f64, f64)> {
    readings.sort_by_key(|&(source, time, _)| (source, time));
    let mut sources: Vec<(usize, usize, Option<i64>)> = Vec::new();
    let mut start = 0;
    while start < readings.len() {
        let source = readings[start].0;
        let end = start + readings[start..].partition_point(|reading| reading.0 == source);
        let mut intervals: Vec<i64> = readings[start..end]
            .windows(2)
            .map(|pair| pair[1].1 - pair[0].1)
            .filter(|&interval| interval > 0)
            .collect();
        let usual = (!intervals.is_empty()).then(|| {
            let middle = intervals.len() / 2;
            *intervals.select_nth_unstable(middle).1
        });
        sources.push((start, end, usual));
        start = end;
    }
    let mut known: Vec<i64> = sources.iter().filter_map(|&(_, _, usual)| usual).collect();
    let fallback = (!known.is_empty()).then(|| {
        let middle = known.len() / 2;
        *known.select_nth_unstable(middle).1
    });
    let mut weighted = Vec::with_capacity(readings.len());
    for (start, end, usual) in sources {
        let Some(usual) = usual.or(fallback) else {
            weighted.extend(
                readings[start..end]
                    .iter()
                    .map(|&(_, _, value)| (1.0, value)),
            );
            continue;
        };
        for index in start..end {
            let interval = readings
                .get(index + 1)
                .filter(|_| index + 1 < end)
                .map(|next| next.1 - readings[index].1)
                .filter(|&interval| interval <= 2 * usual)
                .unwrap_or(usual);
            weighted.push((interval as f64, readings[index].2));
        }
    }
    weighted
}

#[derive(Default)]
struct Variance {
    origin: f64,
    mean: f64,
    squared_deviations: f64,
}

impl Variance {
    fn add(&mut self, value: f64, count: i64) {
        if count == 1 {
            self.origin = value;
            return;
        }
        // Apply Welford's update to offsets so a large shared baseline does
        // not round away small differences between measurements.
        let centered = value - self.origin;
        let delta = centered - self.mean;
        self.mean += delta / count as f64;
        self.squared_deviations += delta * (centered - self.mean);
    }
}

fn median(samples: &mut [f64]) -> f64 {
    let even = samples.len().is_multiple_of(2);
    let (lower, middle, _) = samples.select_nth_unstable_by(samples.len() / 2, f64::total_cmp);
    if even {
        let lower_middle = lower.iter().copied().max_by(f64::total_cmp).unwrap();
        lower_middle.midpoint(*middle)
    } else {
        *middle
    }
}

/// The `q` quantile with linear interpolation between the readings either
/// side of its position, NumPy's default: q · (n − 1) from the smallest.
fn quantile(samples: &mut [f64], q: f64) -> f64 {
    let position = q * (samples.len() - 1) as f64;
    let low = position.floor() as usize;
    let fraction = position - low as f64;
    let (_, lower, above) = samples.select_nth_unstable_by(low, f64::total_cmp);
    let lower = *lower;
    match above.iter().copied().min_by(f64::total_cmp) {
        Some(higher) if fraction > 0.0 => lower + (higher - lower) * fraction,
        _ => lower,
    }
}

impl Measures {
    fn add(&mut self, value: &Value) {
        if let Some(number) = numeric(value) {
            self.add_number(number);
        }
    }

    fn add_number(&mut self, number: f64) {
        if self.count == 0 {
            self.min = number;
            self.max = number;
        } else {
            self.min = self.min.min(number);
            self.max = self.max.max(number);
        }
        self.count += 1;
        self.sum += number;
        if let Some(extra) = &mut self.extra {
            if let Some(samples) = &mut extra.samples {
                samples.push(number);
            }
            if let Some(variance) = &mut extra.variance {
                variance.add(number, self.count);
            }
        }
    }

    /// Add a reading of `source` at `time`, also for time-weighted
    /// statistics.
    fn add_timed(&mut self, value: &Value, time: i64, source: u32) {
        let Some(number) = numeric(value) else {
            return;
        };
        self.add_number(number);
        if let Some(timed) = self.extra.as_mut().and_then(|extra| extra.timed.as_mut()) {
            timed.readings.push((source, time, number));
        }
    }

    /// A statistic weighted by the time each reading stands for.
    fn timed_result(&mut self, statistic: Statistic) -> Value {
        let Some(timed) = self.extra.as_mut().and_then(|extra| extra.timed.as_mut()) else {
            return Value::Missing;
        };
        let threshold = timed.threshold;
        let weighted = time_weights(&mut timed.readings);
        let total: f64 = weighted.iter().map(|(weight, _)| weight).sum();
        if weighted.is_empty() || total <= 0.0 {
            return Value::Missing;
        }
        let above = || {
            weighted
                .iter()
                .filter(|(_, value)| *value > threshold)
                .map(|(weight, _)| weight)
                .sum::<f64>()
        };
        Value::Number(match statistic {
            Statistic::TwMean => {
                weighted
                    .iter()
                    .map(|(weight, value)| weight * value)
                    .sum::<f64>()
                    / total
            }
            // With no time known, the readings above are the time above.
            Statistic::TimeAbove => above(),
            Statistic::PctAbove => above() * 100.0 / total,
            _ => return Value::Missing,
        })
    }

    #[cfg(test)]
    fn result(&mut self, statistic: Statistic) -> Value {
        self.result_at(
            statistic,
            crate::table_view::Aggregation::DEFAULT_CONFIDENCE,
        )
    }

    fn samples(&mut self) -> &mut [f64] {
        self.extra.as_mut().unwrap().samples.as_mut().unwrap()
    }

    /// The sample standard deviation (n − 1).
    fn std(&self) -> f64 {
        let variance = self.extra.as_ref().unwrap().variance.as_ref().unwrap();
        (variance.squared_deviations / (self.count - 1) as f64).sqrt()
    }

    /// A statistic, with confidence intervals at `confidence` percent.
    fn result_at(&mut self, statistic: Statistic, confidence: u8) -> Value {
        let value = match statistic {
            // Worked out from the row's monitor and window, not its readings.
            Statistic::Completeness => return Value::Missing,
            Statistic::TwMean | Statistic::TimeAbove | Statistic::PctAbove => {
                return self.timed_result(statistic)
            }
            Statistic::Count => return Value::Record(self.count),
            Statistic::Sum => self.sum,
            _ if self.count == 0 => return Value::Missing,
            Statistic::Mean => self.sum / self.count as f64,
            Statistic::Min => self.min,
            Statistic::Max => self.max,
            Statistic::Median => median(self.samples()),
            Statistic::Q1 => quantile(self.samples(), 0.25),
            Statistic::Q3 => quantile(self.samples(), 0.75),
            Statistic::Std | Statistic::Se | Statistic::CiLow | Statistic::CiHigh
                if self.count < 2 =>
            {
                return Value::Missing
            }
            Statistic::Std => self.std(),
            Statistic::Se => self.std() / (self.count as f64).sqrt(),
            Statistic::CiLow | Statistic::CiHigh => {
                let mean = self.sum / self.count as f64;
                let tail = (1.0 - f64::from(confidence) / 100.0) / 2.0;
                let half = student_t::quantile(1.0 - tail, (self.count - 1) as f64) * self.std()
                    / (self.count as f64).sqrt();
                if statistic == Statistic::CiLow {
                    mean - half
                } else {
                    mean + half
                }
            }
        };
        if value.is_finite() {
            Value::Number(value)
        } else {
            Value::Missing
        }
    }
}

/// Use projected Polars columns for a simple summary and retain the existing
/// reducer, including its accumulation order, median and sample variance rules.
fn raw_numeric_summary(
    workspace: &Path,
    revision: &Revision,
    index: &ViewIndex,
    fields: &[String],
    mut measures: Vec<Measures>,
    statistics: &[Statistic],
    confidence: u8,
) -> Result<Option<Rows>> {
    for block in &index.blocks {
        check_cancelled()?;
        let source = &revision.sources[block.source];
        let shard = &source.shards[block.shard];
        let projection = Projection::new(&index.columns, source, shard, fields, index.time_basis);
        let frame = if projection.physical.is_empty() {
            DataFrame::empty()
        } else {
            read_shard(workspace, shard, None, Some(projection.physical))?
        };
        for (binding, measure) in projection.bindings.iter().zip(&mut measures) {
            let Some(values) = selected_numbers(
                &binding.bind(&frame),
                &block.selection,
                block.selection.len(shard),
            )?
            else {
                return Ok(None);
            };
            for (row, value) in values.into_iter().enumerate() {
                if row % 4096 == 0 {
                    check_cancelled()?;
                }
                if let Some(value) = value.filter(|value| value.is_finite()) {
                    measure.add_number(value);
                }
            }
        }
    }
    let mut result = Vec::with_capacity(fields.len() * statistics.len());
    for measure in &mut measures {
        result.extend(
            statistics
                .iter()
                .map(|&statistic| measure.result_at(statistic, confidence)),
        );
    }
    Ok(Some(vec![result]))
}

/// A recent aggregation result.
struct Cached {
    workspace: std::path::PathBuf,
    revision: String,
    stage: AggregateStage,
    rows: Arc<Rows>,
    /// The linked datasets it was made from.
    linked: Vec<crate::linked::Stamp>,
}

/// Aggregations kept for reuse, most recent first. A table and its plot read
/// the same stage, and edits after an aggregation (filters, calculated
/// columns, sorting) leave it unchanged, so neither switching between table
/// and plot nor those edits need to aggregate the source data again.
static RECENT: std::sync::Mutex<Vec<Cached>> = std::sync::Mutex::new(Vec::new());
const CACHED_STAGES: usize = 4;
/// About 250 MB of values in all; larger results are not kept.
const CACHED_CELLS: usize = 8_000_000;

fn cells(rows: &Rows) -> usize {
    rows.len() * rows.first().map_or(0, Vec::len)
}

/// Forget kept aggregations, such as when another dataset opens.
pub fn forget_cached() {
    if let Ok(mut recent) = RECENT.lock() {
        recent.clear();
    }
}

/// Aggregate a stage, reusing a recent result for the same input.
pub(super) fn execute(
    workspace: &Path,
    revision: &Revision,
    columns: &DatasetColumns,
    stage: &AggregateStage,
) -> Result<Arc<Rows>> {
    let matches = |cached: &Cached| {
        cached.revision == revision.id && cached.workspace == workspace && cached.stage == *stage
    };
    let current = |cached: &Cached| cached.linked.iter().all(crate::linked::Stamp::is_current);
    if let Ok(mut recent) = RECENT.lock() {
        let kept = |cached: &Cached| matches(cached) && current(cached);
        if let Some(position) = recent.iter().position(kept) {
            let cached = recent.remove(position);
            crate::linked::note(&cached.linked);
            let rows = Arc::clone(&cached.rows);
            recent.insert(0, cached);
            return Ok(rows);
        }
    }
    // Cancelled or failed aggregations return early and are not kept.
    let (rows, linked) = crate::linked::tracked(|| compute(workspace, revision, columns, stage))?;
    let rows = Arc::new(rows);
    if cells(&rows) <= CACHED_CELLS {
        if let Ok(mut recent) = RECENT.lock() {
            recent.retain(|cached| !matches(cached));
            recent.insert(
                0,
                Cached {
                    workspace: workspace.to_owned(),
                    revision: revision.id.clone(),
                    stage: stage.clone(),
                    rows: Arc::clone(&rows),
                    linked,
                },
            );
            let mut total = 0;
            let mut keep = 0;
            for cached in recent.iter() {
                total += cells(&cached.rows);
                if keep == CACHED_STAGES || total > CACHED_CELLS {
                    break;
                }
                keep += 1;
            }
            recent.truncate(keep.max(1));
        }
    }
    Ok(rows)
}

/// A reading's time bin in source local time, as a grouping key: the two
/// times the clock passes a bin, in the hour it goes back, are two bins, the
/// second after the first. [`bin_start`] gives the bin's start from its key.
/// `memo` keeps the last bin's second start, as readings come in bins.
pub(super) fn local_window_key(
    bin: &TimeBin,
    wall: i64,
    zone: SourceTimeZone,
    utc: Option<i64>,
    memo: &mut Option<(i64, Option<i64>)>,
) -> Result<i64> {
    let start = bin.start(wall)?;
    let second = match *memo {
        Some((known, second)) if known == start => second,
        _ => {
            let second = zone.second_pass_start(start, bin.width_ms());
            *memo = Some((start, second));
            second
        }
    };
    let pass = second.zip(utc).is_some_and(|(second, utc)| utc >= second);
    start
        .checked_mul(2)
        .and_then(|key| key.checked_add(i64::from(pass)))
        .context("Timestamp is outside the supported time bin range")
}

/// The start of the bin a [`local_window_key`] is for.
fn bin_start(key: i64) -> i64 {
    key.div_euclid(2)
}

/// The most windows [`fill_empty_windows`] adds, against narrow windows
/// over a long span.
const EMPTY_WINDOWS_LIMIT: usize = 1_000_000;

/// Give each group, keyed by its first `window` values then its window, a
/// row for every window with no readings between its first and last.
fn fill_empty_windows(
    groups: &mut BTreeMap<Vec<Value>, Vec<Measures>>,
    window: usize,
    bin: &TimeBin,
    local_bins: bool,
    fresh: &dyn Fn() -> Vec<Measures>,
) -> Result<()> {
    // Local windows are keyed at twice their start, plus one for the second
    // pass of a repeated hour.
    let scale = if local_bins { 2 } else { 1 };
    let step = bin
        .width_ms()
        .checked_mul(scale)
        .context("Time bin width is outside the supported range")?;
    let mut spans = BTreeMap::<Vec<Value>, (i64, i64)>::new();
    for key in groups.keys() {
        let Some(Value::Timestamp(at)) = key.get(window) else {
            continue;
        };
        let at = at - at.rem_euclid(scale);
        let span = spans.entry(key[..window].to_vec()).or_insert((at, at));
        span.0 = span.0.min(at);
        span.1 = span.1.max(at);
    }
    let mut added = 0;
    for (group, (first, last)) in spans {
        let mut at = first;
        while let Some(next) = at.checked_add(step).filter(|next| *next < last) {
            at = next;
            let key = |at: i64| {
                let mut key = group.clone();
                key.push(Value::Timestamp(at));
                key
            };
            if groups.contains_key(&key(at)) || (local_bins && groups.contains_key(&key(at + 1))) {
                continue;
            }
            added += 1;
            ensure!(
                added <= EMPTY_WINDOWS_LIMIT,
                "Too many empty windows to show: choose wider windows, or leave them out"
            );
            groups.insert(key(at), fresh());
        }
    }
    Ok(())
}

fn compute(
    workspace: &Path,
    revision: &Revision,
    columns: &DatasetColumns,
    stage: &AggregateStage,
) -> Result<Rows> {
    let started = Instant::now();
    let spec = &stage.specification;
    if let Some(rule) = &spec.events {
        let mut rows = events::compute(workspace, revision, columns, stage, rule)?;
        durations_from_millis(columns, stage, &mut rows)?;
        return Ok(rows);
    }
    let selected = view_columns_with_schema(revision, columns, &stage.input).selected;
    let mut projection = Vec::new();
    let mut include = |name: &String| -> Result<usize> {
        ensure!(
            selected.contains(name),
            "Column {name:?} is unavailable in the input table"
        );
        if let Some(index) = projection.iter().position(|field| field == name) {
            return Ok(index);
        }
        let index = projection.len();
        projection.push(name.clone());
        Ok(index)
    };
    let keys = spec
        .group_by
        .iter()
        .map(&mut include)
        .collect::<Result<Vec<_>>>()?;
    let time = spec
        .time
        .as_ref()
        .map(|bin| include(&bin.field))
        .transpose()?;
    let calendar = spec
        .calendar
        .as_ref()
        .map(|calendar| include(&calendar.field))
        .transpose()?;
    let coverage_time = spec
        .completeness
        .as_ref()
        .map(|screen| include(&screen.interval.field))
        .transpose()?;
    let values = spec
        .values
        .iter()
        .map(&mut include)
        .collect::<Result<Vec<_>>>()?;
    // Time-weighted statistics need each reading's instant.
    let timed = spec.statistics.iter().any(|statistic| statistic.is_timed());
    let reading_time = timed.then(|| {
        let name = if revision.has_local_time() {
            "timestamp_utc"
        } else {
            "timestamp"
        };
        projection
            .iter()
            .position(|field| field == name)
            .unwrap_or_else(|| {
                projection.push(name.to_owned());
                projection.len() - 1
            })
    });

    // Monitoring identity is an input to screening even when hidden from the table.
    let monitor = coverage_time.map(|_| {
        if let Some(index) = projection.iter().position(|name| name == IDENTIFIER) {
            index
        } else {
            let index = projection.len();
            projection.push(IDENTIFIER.to_owned());
            index
        }
    });

    // Screen in the statistics' clock, but count distinct physical readings.
    // The two occurrences of a repeated local timestamp are distinct readings.
    let local_screen = revision.has_local_time()
        && spec.completeness.as_ref().is_some_and(|screen| {
            stage.input.time_basis == TimeBasis::SourceLocal && screen.interval.field == "timestamp"
        });
    let absolute_time = if local_screen {
        match projection.iter().position(|name| name == "timestamp_utc") {
            Some(index) => Some(index),
            None => {
                let index = projection.len();
                projection.push("timestamp_utc".into());
                Some(index)
            }
        }
    } else {
        coverage_time
    };
    // Source-local time bins keep the two passes of the hour a clock goes
    // back apart, from the readings' UTC times.
    let local_bins = revision.has_local_time()
        && stage.input.time_basis == TimeBasis::SourceLocal
        && spec
            .time
            .as_ref()
            .is_some_and(|bin| bin.field == "timestamp");
    let bin_utc = local_bins.then(|| {
        projection
            .iter()
            .position(|name| name == "timestamp_utc")
            .unwrap_or_else(|| {
                projection.push("timestamp_utc".into());
                projection.len() - 1
            })
    });
    let mut input = stage.input.clone();
    input.fields = Some(projection);
    // Sorting earlier stages is unnecessary for these order-independent reducers.
    input.sort = None;
    let index = ViewIndex::new(workspace, revision, &input)?;
    let screening = if let Some(((monitor, column), specification)) =
        monitor.zip(coverage_time).zip(spec.completeness.as_ref())
    {
        Some((
            monitor,
            column,
            specification,
            completeness::screen(
                workspace,
                revision,
                &index,
                specification,
                completeness::ScreenColumns {
                    monitor,
                    time: column,
                    absolute_time: absolute_time.expect("completeness time projection"),
                    measurements: &values,
                    local: local_screen,
                },
            )?,
        ))
    } else {
        None
    };
    let track_median = spec
        .statistics
        .iter()
        .any(|statistic| matches!(statistic, Statistic::Median | Statistic::Q1 | Statistic::Q3));
    let track_std = spec.statistics.iter().any(|statistic| {
        matches!(
            statistic,
            Statistic::Std | Statistic::Se | Statistic::CiLow | Statistic::CiHigh
        )
    });
    let new_measure = || Measures {
        extra: (track_median || track_std || timed).then(|| {
            Box::new(ExtraMeasures {
                samples: track_median.then(Vec::new),
                variance: track_std.then(Variance::default),
                timed: timed.then(|| Timed::new(spec.threshold)),
            })
        }),
        ..Measures::default()
    };
    let fresh = || (0..values.len()).map(|_| new_measure()).collect::<Vec<_>>();
    if !input.is_aggregated()
        && !timed
        && input.column_edits.is_empty()
        && spec.group_by.is_empty()
        && spec.time.is_none()
        && spec.calendar.is_none()
        && spec.completeness.is_none()
    {
        let all_numeric = spec.values.iter().all(|field| {
            super::field_kind(columns, field).is_ok_and(|kind| kind == FieldKind::Number)
        });
        if all_numeric {
            if let Some(rows) = raw_numeric_summary(
                workspace,
                revision,
                &index,
                &spec.values,
                fresh(),
                &spec.statistics,
                spec.confidence,
            )? {
                log_timing(started, &index, &rows);
                return Ok(rows);
            }
        }
    }
    let mut groups = BTreeMap::<Vec<Value>, Vec<Measures>>::new();
    // Calendar summaries are ordered by their temporal keys before other
    // grouping columns, regardless of where those columns appear in the table.
    let group_columns_before_calendar = if calendar.is_some() { keys.len() } else { 0 };
    if keys.is_empty() && time.is_none() && calendar.is_none() && screening.is_none() {
        groups.insert(Vec::new(), fresh());
    }
    // Batches are read, screened and grouped on all cores, then merged in
    // table order, so the statistics do not depend on the number of cores.
    // Time-weighted statistics read rows, which know their source.
    let columnar = if timed {
        Err(anyhow::Error::new(columnar::UnsupportedProjection))
    } else {
        index.map_column_batches(
            workspace,
            revision,
            |source, columns, len| {
                let zone = source.filter(|_| local_screen).map(Source::time_zone);
                let included = screening
                    .as_ref()
                    .map(|(monitor, time, spec, screened)| {
                        screened.batch(&columns[*monitor], &columns[*time], &spec.interval, zone)
                    })
                    .transpose()?;
                let grouping = grouped::Grouping {
                    keys: &keys,
                    time: time.zip(spec.time.as_ref()),
                    local_bins: bin_utc.map(|utc| {
                        let zone = source.map_or(
                            SourceTimeZone::Fixed(chrono::FixedOffset::east_opt(0).expect("UTC")),
                            Source::time_zone,
                        );
                        (utc, zone)
                    }),
                    calendar: calendar.zip(spec.calendar.as_ref()),
                    values: &values,
                    statistics: &spec.statistics,
                };
                grouped::partial(
                    &columns,
                    &index.field_kinds,
                    len,
                    grouping,
                    included.as_deref(),
                )
            },
            |batch| grouped::merge(&mut groups, &fresh, batch, &spec.statistics),
        )
    };
    if let Err(error) = columnar {
        if !error.is::<columnar::UnsupportedProjection>() {
            return Err(error);
        }
        groups.clear();
        if keys.is_empty() && time.is_none() && calendar.is_none() && screening.is_none() {
            groups.insert(Vec::new(), fresh());
        }
        // Traverse shard selections in source order and reuse the projected batches.
        index.for_each_batch(workspace, revision, |source, rows| {
            let source_id = source
                .and_then(|source| {
                    revision
                        .sources
                        .iter()
                        .position(|other| std::ptr::eq(other, source))
                })
                .map_or(0, |index| index as u32);
            let zone = source.filter(|_| local_screen).map(Source::time_zone);
            let bin_zone = source.filter(|_| local_bins).map(Source::time_zone);
            let mut memo = None;
            for (offset, row) in rows.into_iter().enumerate() {
                if offset % 1024 == 0 {
                    check_cancelled()?;
                }
                // Which measurements count in this reading's window.
                let counted = match &screening {
                    Some((monitor, column, spec, screened)) => {
                        match screened
                            .key(&row[*monitor], &row[*column], &spec.interval, zone)?
                            .and_then(|key| screened.allows(key))
                        {
                            Some(mask) => Some(mask),
                            None => continue,
                        }
                    }
                    None => None,
                };
                let window = if let Some((column, bin)) = time.zip(spec.time.as_ref()) {
                    match row[column] {
                        Value::Duration(millis) => Some(Value::Duration(bin.span_start(millis)?)),
                        Value::Timestamp(timestamp) => {
                            Some(Value::Timestamp(match bin_utc.zip(bin_zone) {
                                Some((utc, zone)) => {
                                    let utc = match row[utc] {
                                        Value::Timestamp(utc) => Some(utc),
                                        _ => None,
                                    };
                                    local_window_key(bin, timestamp, zone, utc, &mut memo)?
                                }
                                None if local_bins => bin.start(timestamp)?.saturating_mul(2),
                                None => bin.start(timestamp)?,
                            }))
                        }
                        _ => continue,
                    }
                } else {
                    None
                };
                let mut key: Vec<_> = keys.iter().map(|&column| row[column].clone()).collect();
                key.extend(window);
                if let Some((column, calendar)) = calendar.zip(spec.calendar.as_ref()) {
                    let Value::Timestamp(timestamp) = row[column] else {
                        continue;
                    };
                    let datetime = chrono::DateTime::from_timestamp_millis(timestamp)
                        .context("Timestamp is outside the supported calendar range")?;
                    key.extend(
                        calendar
                            .components
                            .iter()
                            .map(|component| Value::Record(component.value(datetime))),
                    );
                }
                key.rotate_left(group_columns_before_calendar);
                let measurements = groups.entry(key).or_insert_with(fresh);
                for (offset, (measurement, &column)) in
                    measurements.iter_mut().zip(&values).enumerate()
                {
                    if counted.is_none_or(|mask| mask[offset]) {
                        match reading_time.map(|slot| &row[slot]) {
                            Some(Value::Timestamp(at)) => {
                                measurement.add_timed(&row[column], *at, source_id)
                            }
                            _ => measurement.add(&row[column]),
                        }
                    }
                }
            }
            Ok(())
        })?;
    }
    if spec.empty_windows && calendar.is_none() {
        if let Some(bin) = &spec.time {
            fill_empty_windows(&mut groups, keys.len(), bin, local_bins, &fresh)?;
        }
    }
    // The completeness statistic compares each row's readings with those
    // its monitor was expected to have in its window.
    let expectation = spec
        .statistics
        .contains(&Statistic::Completeness)
        .then(|| {
            monitor_groups(revision, columns, &stage.input, &spec.group_by)?;
            Ok::<_, anyhow::Error>(completeness::Expectation::new(revision, &spec.values))
        })
        .transpose()?;
    let monitor_key = spec.group_by.iter().position(|field| field == IDENTIFIER);
    let mut rows = Vec::with_capacity(groups.len());
    for (offset, (mut key, mut measurements)) in groups.into_iter().enumerate() {
        if offset % 1024 == 0 {
            check_cancelled()?;
        }
        // Restore the displayed column order before attaching the statistics.
        key.rotate_right(group_columns_before_calendar);
        if local_bins {
            if let Some(Value::Timestamp(window)) = key.get_mut(keys.len()) {
                *window = bin_start(*window);
            }
        }
        let monitor = monitor_key.and_then(|index| match &key[index] {
            Value::Text(id) => Some(id.clone()),
            _ => None,
        });
        let window = spec
            .time
            .as_ref()
            .and_then(|bin| match key.get(keys.len()) {
                Some(Value::Timestamp(start)) => Some((*start, bin.width_ms())),
                _ => None,
            });
        for (measurement, measure) in measurements.iter_mut().enumerate() {
            // A measurement screened out of every window in this row is
            // blank, its count too, rather than counting zero readings.
            if screening.is_some() && measure.count == 0 {
                key.extend(spec.statistics.iter().map(|_| Value::Missing));
                continue;
            }
            for &statistic in &spec.statistics {
                let value = match (statistic, &expectation, &monitor) {
                    (Statistic::Completeness, Some(expectation), Some(monitor)) => expectation
                        .readings(monitor, measurement, window, local_bins)
                        .filter(|expected| *expected > 0.0)
                        .map_or(Value::Missing, |expected| {
                            Value::Number((measure.count as f64 * 100.0 / expected).min(100.0))
                        }),
                    (Statistic::Completeness, ..) => Value::Missing,
                    _ => measure.result_at(statistic, spec.confidence),
                };
                key.push(value);
            }
        }
        rows.push(key);
    }
    durations_from_millis(columns, stage, &mut rows)?;
    log_timing(started, &index, &rows);
    Ok(rows)
}

/// Statistics of durations are summarised in milliseconds: make them
/// durations again.
fn durations_from_millis(
    columns: &DatasetColumns,
    stage: &AggregateStage,
    rows: &mut Rows,
) -> Result<()> {
    let kinds: Vec<_> = schema(columns, stage)?
        .into_iter()
        .map(|(_, kind)| kind)
        .collect();
    for row in rows {
        for (value, kind) in row.iter_mut().zip(&kinds) {
            if let (FieldKind::Duration, Value::Number(millis)) = (kind, &*value) {
                *value =
                    crate::duration::from_units(*millis, 1).map_or(Value::Missing, Value::Duration);
            }
        }
    }
    Ok(())
}

/// The completeness statistic needs each row to be one monitor's readings:
/// grouped by identifier, and otherwise only by columns each source holds one
/// value of, such as folder tags, and that the table does not edit.
fn monitor_groups(
    revision: &Revision,
    columns: &DatasetColumns,
    input: &crate::table_view::TableSettings,
    group_by: &[String],
) -> Result<()> {
    for name in group_by.iter().filter(|name| *name != IDENTIFIER) {
        let per_source = !input.column_edits.iter().any(|edit| edit.target() == name)
            && revision.sources.iter().all(|source| {
                source.shards.first().is_none_or(|shard| {
                    matches!(
                        crate::dataset::resolve_field(columns, source, shard, name),
                        crate::dataset::ShardField::Constant(_)
                    )
                })
            });
        ensure!(
            per_source,
            "The completeness statistic needs a row for each monitor: {name:?} varies within \
             a source, so group by identifier and source columns only"
        );
    }
    Ok(())
}

fn log_timing(started: Instant, index: &ViewIndex, rows: &Rows) {
    if std::env::var_os("SENSOR_WORKBENCH_PROFILE_TABLE").is_some() {
        eprintln!(
            "Table aggregation: {:.3}s ({} input rows, {} output rows, {} input columns)",
            started.elapsed().as_secs_f64(),
            index.row_count(),
            rows.len(),
            index.fields().len()
        );
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::{
        dataset::Condition,
        ingest,
        model::Config,
        table_view::{
            Aggregation, OwnedFilter, Sort, Statistic, TableEdit, TableHistory, TableLayout,
            TimeUnit,
        },
    };

    fn newest() -> Arc<Rows> {
        Arc::clone(&RECENT.lock().unwrap()[0].rows)
    }

    #[test]
    fn table_plot_and_later_edits_reuse_an_aggregation() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let pm = "particle-monitor_PM2.5";
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: Vec::new(),
                values: vec![pm.into()],
                statistics: vec![Statistic::Mean, Statistic::Count],
                time: Some(TimeBin {
                    field: "timestamp".into(),
                    amount: 1,
                    unit: TimeUnit::Hour,
                }),
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?;
        let settings = history.settings()?;
        let table = ViewIndex::new(&workspace, &revision, &settings)?;
        let rows = newest();
        assert!(!rows.is_empty());
        // Nothing follows the aggregation, so the table shares its rows.
        assert!(Arc::ptr_eq(table.aggregate_rows.as_ref().unwrap(), &rows));

        // A plot reads fewer columns and no sort from the same aggregation.
        let mut plot = settings.clone();
        plot.fields = Some(vec![WINDOW_START.into(), format!("{pm}_mean")]);
        plot.sort = None;
        let plotted = ViewIndex::new(&workspace, &revision, &plot)?;
        assert_eq!(plotted.row_count(), table.row_count());
        assert!(Arc::ptr_eq(&newest(), &rows));

        // Filters and sorting after the aggregation reuse it too.
        history.push(TableEdit::AddFilter {
            filter: OwnedFilter {
                field: format!("{pm}_count"),
                condition: Condition::Gt(Value::Record(1)),
            },
        })?;
        history.push(TableEdit::Sort {
            by: Some(Sort {
                field: format!("{pm}_mean"),
                descending: true,
            }),
        })?;
        let filtered = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        assert!(filtered.row_count() <= table.row_count());
        assert!(Arc::ptr_eq(&newest(), &rows));

        // Another dataset starts afresh.
        forget_cached();
        ViewIndex::new(&workspace, &revision, &settings)?;
        assert!(!Arc::ptr_eq(&newest(), &rows));
        Ok(())
    }
}

#[cfg(test)]
mod time_weight_tests {
    use super::*;

    const MIN: i64 = 60_000;

    fn weights(readings: &[(u32, i64, f64)]) -> Vec<(f64, f64)> {
        let mut readings = readings.to_vec();
        time_weights(&mut readings)
    }

    #[test]
    fn readings_stand_for_the_time_until_the_next() {
        // Every 10 minutes, then a burst every minute, then a 2-hour gap.
        let readings: Vec<_> = [0, 10, 20, 21, 22, 23, 143, 153]
            .iter()
            .map(|&m| (1, m * MIN, m as f64))
            .collect();
        let found: Vec<f64> = weights(&readings)
            .iter()
            .map(|(w, _)| w / MIN as f64)
            .collect();
        // The usual interval is the median, 10 minutes: the reading before
        // the gap and the last stand for 10.
        assert_eq!(found, [10.0, 10.0, 1.0, 1.0, 1.0, 10.0, 10.0, 10.0]);
    }

    #[test]
    fn single_readings_take_the_others_usual_interval() {
        let readings = [(1, 0, 1.0), (1, 5 * MIN, 2.0), (2, 7 * MIN, 3.0)];
        let found: Vec<f64> = weights(&readings)
            .iter()
            .map(|(w, _)| w / MIN as f64)
            .collect();
        assert_eq!(found, [5.0, 5.0, 5.0]);
        // With no interval known at all, readings count equally.
        assert_eq!(
            weights(&[(1, 0, 4.0), (2, 0, 6.0)]),
            [(1.0, 4.0), (1.0, 6.0)]
        );
    }

    #[test]
    fn time_weighted_statistics() {
        let mut measures = Measures {
            extra: Some(Box::new(ExtraMeasures {
                samples: None,
                variance: None,
                timed: Some(Timed::new(Some(15.0))),
            })),
            ..Measures::default()
        };
        // 10 for an hour at one reading a minute, then 30 once, an hour on.
        for minute in 0..60 {
            measures.add_timed(&Value::Number(10.0), minute * MIN, 7);
        }
        measures.add_timed(&Value::Number(30.0), 60 * MIN, 7);
        // 61 readings: the plain mean is barely above 10; each stands for a
        // minute, so the time-weighted mean is the same here.
        let Value::Number(twmean) = measures.result(Statistic::TwMean) else {
            panic!()
        };
        assert!((twmean - (600.0 + 30.0) / 61.0).abs() < 1e-12);
        assert_eq!(
            measures.result(Statistic::TimeAbove),
            Value::Number(MIN as f64)
        );
        let Value::Number(share) = measures.result(Statistic::PctAbove) else {
            panic!()
        };
        assert!((share - 100.0 / 61.0).abs() < 1e-12);
    }
}

#[cfg(test)]
mod interval_tests {
    use super::*;

    fn measures(values: &[f64]) -> Measures {
        let mut measures = Measures {
            extra: Some(Box::new(ExtraMeasures {
                samples: None,
                variance: Some(Variance::default()),
                timed: None,
            })),
            ..Measures::default()
        };
        for &value in values {
            measures.add_number(value);
        }
        measures
    }

    #[test]
    fn standard_errors_and_confidence_intervals_of_the_mean() {
        let number = |value: Value| match value {
            Value::Number(number) => number,
            other => panic!("{other:?}"),
        };
        // Mean 3, sample standard deviation √2.5, t(0.975, 4) = 2.776445.
        let mut five = measures(&[1.0, 2.0, 3.0, 4.0, 5.0]);
        let se = 2.5_f64.sqrt() / 5_f64.sqrt();
        assert!((number(five.result_at(Statistic::Se, 95)) - se).abs() < 1e-12);
        let half = 2.776_445_105 * se;
        assert!((number(five.result_at(Statistic::CiLow, 95)) - (3.0 - half)).abs() < 1e-8);
        assert!((number(five.result_at(Statistic::CiHigh, 95)) - (3.0 + half)).abs() < 1e-8);
        // A lower level gives a narrower interval: t(0.95, 4) = 2.131847.
        let half = 2.131_846_786 * se;
        assert!((number(five.result_at(Statistic::CiHigh, 90)) - (3.0 + half)).abs() < 1e-8);
        // One reading has no spread to measure.
        let mut one = measures(&[7.0]);
        for statistic in [
            Statistic::Std,
            Statistic::Se,
            Statistic::CiLow,
            Statistic::CiHigh,
        ] {
            assert_eq!(one.result_at(statistic, 95), Value::Missing);
        }
    }

    #[test]
    fn quartiles_interpolate_as_numpy_does() {
        // np.percentile(values, [25, 50, 75]) with the default "linear" method.
        for (values, expected) in [
            (vec![4.0, 1.0, 3.0, 2.0], [1.75, 2.5, 3.25]),
            (vec![5.0, 1.0, 4.0, 2.0, 3.0], [2.0, 3.0, 4.0]),
            (vec![3.0, 1.0, 2.0], [1.5, 2.0, 2.5]),
            (vec![10.0, 0.0, 7.0, 2.0, 2.0, 9.0], [2.0, 4.5, 8.5]),
            (vec![7.0], [7.0, 7.0, 7.0]),
        ] {
            let mut measures = Measures {
                extra: Some(Box::new(ExtraMeasures {
                    samples: Some(Vec::new()),
                    variance: None,
                    timed: None,
                })),
                ..Measures::default()
            };
            for &value in &values {
                measures.add_number(value);
            }
            let got = [Statistic::Q1, Statistic::Median, Statistic::Q3]
                .map(|statistic| measures.result(statistic));
            assert_eq!(got, expected.map(Value::Number), "{values:?}");
        }
        assert_eq!(Measures::default().result(Statistic::Q3), Value::Missing);
    }
}
