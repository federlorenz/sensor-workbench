use super::*;
use crate::table_view::{AggregateStage, Statistic, TimeBin, WINDOW_START};

mod completeness;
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
    if spec.time.is_some() && name == WINDOW_START {
        return Ok(FieldKind::Timestamp);
    }
    if spec.calendar_fields().any(|field| field == name) {
        return Ok(FieldKind::Record);
    }
    spec.statistic_fields()
        .find_map(|(field, stat)| (field == name).then(|| stat.field_kind()))
        .with_context(|| format!("Unknown aggregate column {name:?}"))
}

pub(super) fn schema(
    columns: &DatasetColumns,
    stage: &AggregateStage,
) -> Result<Vec<(String, FieldKind)>> {
    let spec = &stage.specification;
    for field in &spec.values {
        let kind = edited::edited_kind(columns, &stage.input, field)?;
        ensure!(
            matches!(kind, FieldKind::Number | FieldKind::Record),
            "Aggregation value column {field:?} must be numeric"
        );
    }
    let time_fields = spec
        .time
        .iter()
        .map(|bin| &bin.field)
        .chain(spec.calendar.iter().map(|calendar| &calendar.field))
        .chain(
            spec.completeness
                .iter()
                .map(|screen| &screen.interval.field),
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
    if spec.time.is_some() {
        fields.push((WINDOW_START.to_owned(), FieldKind::Timestamp));
    }
    fields.extend(
        spec.calendar_fields()
            .map(|name| (name.to_owned(), FieldKind::Record)),
    );
    fields.extend(
        spec.statistic_fields()
            .map(|(name, stat)| (name, stat.field_kind())),
    );
    Ok(fields)
}

fn numeric(value: &Value) -> Option<f64> {
    match value {
        Value::Number(value) if value.is_finite() => Some(*value),
        Value::Record(value) => Some(*value as f64),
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
    let even = samples.len() % 2 == 0;
    let (lower, middle, _) = samples.select_nth_unstable_by(samples.len() / 2, f64::total_cmp);
    if even {
        let lower_middle = lower.iter().copied().max_by(f64::total_cmp).unwrap();
        lower_middle.midpoint(*middle)
    } else {
        *middle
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

    fn result(&mut self, statistic: Statistic) -> Value {
        let value = match statistic {
            Statistic::Count => return Value::Record(self.count),
            Statistic::Sum => self.sum,
            _ if self.count == 0 => return Value::Missing,
            Statistic::Mean => self.sum / self.count as f64,
            Statistic::Min => self.min,
            Statistic::Max => self.max,
            Statistic::Median => median(self.extra.as_mut().unwrap().samples.as_mut().unwrap()),
            Statistic::Std if self.count < 2 => return Value::Missing,
            Statistic::Std => {
                let variance = self.extra.as_ref().unwrap().variance.as_ref().unwrap();
                (variance.squared_deviations / (self.count - 1) as f64).sqrt()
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
                .map(|&statistic| measure.result(statistic)),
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
    if let Ok(mut recent) = RECENT.lock() {
        if let Some(position) = recent.iter().position(matches) {
            let cached = recent.remove(position);
            let rows = Arc::clone(&cached.rows);
            recent.insert(0, cached);
            return Ok(rows);
        }
    }
    // Cancelled or failed aggregations return early and are not kept.
    let rows = Arc::new(compute(workspace, revision, columns, stage)?);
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

fn compute(
    workspace: &Path,
    revision: &Revision,
    columns: &DatasetColumns,
    stage: &AggregateStage,
) -> Result<Rows> {
    let started = Instant::now();
    let spec = &stage.specification;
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
                monitor,
                column,
                absolute_time.expect("completeness time projection"),
                &values,
                local_screen,
            )?,
        ))
    } else {
        None
    };
    let track_median = spec.statistics.contains(&Statistic::Median);
    let track_std = spec.statistics.contains(&Statistic::Std);
    let new_measure = || Measures {
        extra: (track_median || track_std).then(|| {
            Box::new(ExtraMeasures {
                samples: track_median.then(Vec::new),
                variance: track_std.then(Variance::default),
            })
        }),
        ..Measures::default()
    };
    let fresh = || (0..values.len()).map(|_| new_measure()).collect::<Vec<_>>();
    if !input.is_aggregated()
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
    let columnar = index.map_column_batches(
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
            grouped::partial(
                &columns,
                &index.field_kinds,
                len,
                &keys,
                time.zip(spec.time.as_ref()),
                calendar.zip(spec.calendar.as_ref()),
                &values,
                &spec.statistics,
                included.as_deref(),
            )
        },
        |batch| grouped::merge(&mut groups, &fresh, batch, &spec.statistics),
    );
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
            let zone = source.filter(|_| local_screen).map(Source::time_zone);
            for (offset, row) in rows.into_iter().enumerate() {
                if offset % 1024 == 0 {
                    check_cancelled()?;
                }
                if let Some((monitor, column, spec, screened)) = &screening {
                    if !screened
                        .key(&row[*monitor], &row[*column], &spec.interval, zone)?
                        .is_some_and(|key| screened.allows(key))
                    {
                        continue;
                    }
                }
                let window = if let Some((column, bin)) = time.zip(spec.time.as_ref()) {
                    let Value::Timestamp(timestamp) = row[column] else {
                        continue;
                    };
                    Some(Value::Timestamp(bin.start(timestamp)?))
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
                for (measurement, &column) in measurements.iter_mut().zip(&values) {
                    measurement.add(&row[column]);
                }
            }
            Ok(())
        })?;
    }
    let mut rows = Vec::with_capacity(groups.len());
    for (offset, (mut key, mut measurements)) in groups.into_iter().enumerate() {
        if offset % 1024 == 0 {
            check_cancelled()?;
        }
        // Restore the displayed column order before attaching the statistics.
        key.rotate_right(group_columns_before_calendar);
        for measure in &mut measurements {
            key.extend(
                spec.statistics
                    .iter()
                    .map(|&statistic| measure.result(statistic)),
            );
        }
        rows.push(key);
    }
    log_timing(started, &index, &rows);
    Ok(rows)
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
