use super::*;
use crate::table_view::CalendarGrouping;
use polars::prelude::{ChunkAgg, DataType, Int64Chunked, IntoColumn};

/// One group's readings of one value column within a batch.
pub(super) enum Partial {
    /// The finite values in table order, for the ordered accumulators.
    Values(Vec<f64>),
    /// Count and extrema, which merge exactly in any order.
    Extrema {
        count: i64,
        min: Option<f64>,
        max: Option<f64>,
    },
}

/// A batch's groups, each with a partial for every value column.
pub(super) type BatchGroups = Vec<(Vec<Value>, Vec<Partial>)>;

/// Group a batch and add it to `groups`.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn add(
    groups: &mut BTreeMap<Vec<Value>, Vec<Measures>>,
    fresh: &impl Fn() -> Vec<Measures>,
    columns: &[Column],
    kinds: &[FieldKind],
    len: usize,
    keys: &[usize],
    time: Option<(usize, &TimeBin)>,
    calendar: Option<(usize, &CalendarGrouping)>,
    values: &[usize],
    statistics: &[Statistic],
    included: Option<&[Option<&[bool]>]>,
) -> Result<()> {
    let grouping = Grouping {
        keys,
        time,
        local_bins: None,
        calendar,
        values,
        statistics,
    };
    let batch = partial(columns, kinds, len, grouping, included)?;
    merge(groups, fresh, batch, statistics)
}

/// Add a batch's groups to the running totals. Batches merge in table order,
/// and each group's values in their order within the batch, so sums are the
/// same however the batches were read.
pub(super) fn merge(
    groups: &mut BTreeMap<Vec<Value>, Vec<Measures>>,
    fresh: &impl Fn() -> Vec<Measures>,
    batch: BatchGroups,
    statistics: &[Statistic],
) -> Result<()> {
    for (ordinal, (key, partials)) in batch.into_iter().enumerate() {
        if ordinal % 1024 == 0 {
            check_cancelled()?;
        }
        let measures = groups.entry(key).or_insert_with(fresh);
        for (partial, measure) in partials.into_iter().zip(measures) {
            match partial {
                Partial::Values(values) => {
                    for value in values {
                        measure.add_number(value);
                    }
                }
                Partial::Extrema { count, min, max } => {
                    apply_extrema(measure, statistics, count, min, max)?;
                }
            }
        }
    }
    Ok(())
}

/// How a batch's rows are grouped and what is computed for each group, by
/// column position in the batch.
#[derive(Clone, Copy)]
pub(super) struct Grouping<'a> {
    pub keys: &'a [usize],
    pub time: Option<(usize, &'a TimeBin)>,
    /// Bins on each source's local clock: the UTC time column and the zone.
    pub local_bins: Option<(usize, SourceTimeZone)>,
    pub calendar: Option<(usize, &'a CalendarGrouping)>,
    pub values: &'a [usize],
    pub statistics: &'a [Statistic],
}

/// Group a batch's readings, without touching the running totals, so that
/// batches can be grouped in parallel.
pub(super) fn partial(
    columns: &[Column],
    kinds: &[FieldKind],
    len: usize,
    grouping: Grouping<'_>,
    included: Option<&[Option<&[bool]>]>,
) -> Result<BatchGroups> {
    let Grouping {
        keys,
        time,
        local_bins,
        calendar,
        values,
        statistics,
    } = grouping;
    let mut output = BatchGroups::new();
    let mut selected = Vec::new();
    let mut windows = Vec::new();
    let mut parts: Vec<Vec<i64>> = calendar.map_or_else(Vec::new, |(_, spec)| {
        vec![Vec::new(); spec.components.len()]
    });
    // Bins of a duration, such as elapsed, count from zero.
    let spans = time.is_some_and(|(index, _)| kinds[index] == FieldKind::Duration);
    let time = time
        .map(|(index, bin)| Ok::<_, anyhow::Error>((columns[index].cast(&DataType::Int64)?, bin)))
        .transpose()?;
    let calendar = calendar
        .map(|(index, spec)| Ok::<_, anyhow::Error>((columns[index].cast(&DataType::Int64)?, spec)))
        .transpose()?;
    let time = time
        .as_ref()
        .map(|(column, bin)| Ok::<_, anyhow::Error>((column.i64()?, *bin)))
        .transpose()?;
    // Source-local bins are keyed by their pass of the clock, from UTC.
    let local_bins = local_bins
        .map(|(index, zone)| Ok::<_, anyhow::Error>((columns[index].cast(&DataType::Int64)?, zone)))
        .transpose()?;
    let local_bins = local_bins
        .as_ref()
        .map(|(column, zone)| Ok::<_, anyhow::Error>((column.i64()?, *zone)))
        .transpose()?;
    let mut memo = None;
    let calendar = calendar
        .as_ref()
        .map(|(column, spec)| Ok::<_, anyhow::Error>((column.i64()?, *spec)))
        .transpose()?;
    let subset = time.is_some() || calendar.is_some() || included.is_some();
    if subset {
        for index in 0..len {
            if index % 4096 == 0 {
                check_cancelled()?;
            }
            if included.is_some_and(|mask| mask[index].is_none()) {
                continue;
            }
            let window = if let Some((timestamps, bin)) = time {
                let Some(timestamp) = timestamps.get(index) else {
                    continue;
                };
                Some(match &local_bins {
                    _ if spans => bin.span_start(timestamp)?,
                    Some((utc, zone)) => {
                        local_window_key(bin, timestamp, *zone, utc.get(index), &mut memo)?
                    }
                    None => bin.start(timestamp)?,
                })
            } else {
                None
            };
            if let Some((timestamps, spec)) = calendar {
                let Some(timestamp) = timestamps.get(index) else {
                    continue;
                };
                let date = chrono::DateTime::from_timestamp_millis(timestamp)
                    .context("Timestamp is outside the supported calendar range")?;
                for (&part, output) in spec.components.iter().zip(&mut parts) {
                    output.push(part.value(date));
                }
            }
            windows.extend(window);
            selected.push(IdxSize::try_from(index)?);
        }
        if selected.is_empty() {
            return Ok(output);
        }
    } else if len == 0 {
        return Ok(output);
    }

    let project = |index: usize| -> Result<Column> {
        let column = &columns[index];
        if subset && selected.len() != len {
            return Ok(column.take_slice(&selected)?);
        }
        Ok(column.clone())
    };
    let mut group_keys: Vec<_> = keys
        .iter()
        .map(|&index| project(index))
        .collect::<Result<_>>()?;
    let mut group_kinds: Vec<_> = keys.iter().map(|&index| kinds[index]).collect();
    if time.is_some() {
        group_keys.push(Int64Chunked::from_vec("".into(), windows).into_column());
        group_kinds.push(if spans {
            FieldKind::Duration
        } else {
            FieldKind::Timestamp
        });
    }
    for part in parts {
        group_keys.push(Int64Chunked::from_vec("".into(), part).into_column());
        group_kinds.push(FieldKind::Record);
    }
    if calendar.is_some() {
        group_keys.rotate_left(keys.len());
        group_kinds.rotate_left(keys.len());
    }
    // With completeness screening, a measurement's readings in a window
    // where it is incomplete are left out, while the others' are kept.
    let numerical: Vec<Float64Chunked> = values
        .iter()
        .enumerate()
        .map(|(measurement, &index)| {
            let column = project(index)?.cast(&DataType::Float64)?.f64()?.clone();
            Ok(match included {
                Some(masks) => column
                    .into_iter()
                    .zip(&selected)
                    .map(|(value, &row)| {
                        value.filter(|_| masks[row as usize].is_some_and(|mask| mask[measurement]))
                    })
                    .collect(),
                None => column,
            })
        })
        .collect::<Result<_>>()?;
    let height = if subset { selected.len() } else { len };
    let extrema_only = statistics.iter().all(|statistic| {
        matches!(
            statistic,
            Statistic::Count | Statistic::Min | Statistic::Max
        )
    });
    let group_key = |first| -> Result<Vec<Value>> {
        group_keys
            .iter()
            .zip(&group_kinds)
            .map(|(column, &kind)| columnar::value(column, first, kind))
            .collect()
    };
    if group_keys
        .iter()
        .all(|key| matches!(key, Column::Scalar(_)))
    {
        let partials = numerical
            .iter()
            .map(|column| {
                if extrema_only {
                    extrema(column.clone(), statistics)
                } else {
                    Ok(Partial::Values(
                        column
                            .into_iter()
                            .flatten()
                            .filter(|value| value.is_finite())
                            .collect(),
                    ))
                }
            })
            .collect::<Result<_>>()?;
        output.push((group_key(0)?, partials));
        return Ok(output);
    }

    // Group typed batches in Polars. Update the shared reducers in input order,
    // preserving exact median and the existing floating-point accumulation.
    let frame = DataFrame::new(vec![group_keys[0].clone()])?;
    let grouped = frame.group_by_with_series(group_keys.clone(), false, true)?;
    for (ordinal, group) in grouped.get_groups().iter().enumerate() {
        if ordinal % 1024 == 0 {
            check_cancelled()?;
        }
        let first = group.first() as usize;
        debug_assert!(first < height);
        let mut partials = Vec::with_capacity(numerical.len());
        for column in &numerical {
            use polars::prelude::GroupsIndicator;
            if extrema_only {
                let selected = match &group {
                    GroupsIndicator::Idx((_, indices)) => {
                        column.take(&IdxCa::new("".into(), indices.as_slice()))?
                    }
                    GroupsIndicator::Slice([start, len]) => {
                        column.slice(*start as i64, *len as usize)
                    }
                };
                partials.push(extrema(selected, statistics)?);
                continue;
            }
            let mut finite = Vec::new();
            let mut update = |index| {
                if let Some(number) = column.get(index).filter(|n| n.is_finite()) {
                    finite.push(number);
                }
            };
            match &group {
                GroupsIndicator::Idx((_, indices)) => {
                    indices.iter().for_each(|&index| update(index as usize));
                }
                GroupsIndicator::Slice([start, len]) => {
                    (*start..*start + *len).for_each(|index| update(index as usize));
                }
            }
            partials.push(Partial::Values(finite));
        }
        output.push((group_key(first)?, partials));
    }
    Ok(output)
}

// Count and extrema merge exactly across shards. The other statistics use the
// shared ordered accumulator to keep saved results reproducible.
fn extrema(chunk: Float64Chunked, stats: &[Statistic]) -> Result<Partial> {
    use polars::prelude::ChunkFilter;
    let finite = chunk.filter(&chunk.is_finite())?;
    let count = (finite.len() - finite.null_count()) as i64;
    let (min, max) = if count == 0 {
        (None, None)
    } else {
        (
            stats
                .contains(&Statistic::Min)
                .then(|| finite.min().context("Missing minimum for nonempty group"))
                .transpose()?,
            stats
                .contains(&Statistic::Max)
                .then(|| finite.max().context("Missing maximum for nonempty group"))
                .transpose()?,
        )
    };
    Ok(Partial::Extrema { count, min, max })
}

fn apply_extrema(
    measure: &mut Measures,
    stats: &[Statistic],
    count: i64,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    if stats.contains(&Statistic::Min) {
        let min = min.context("Missing minimum for nonempty group")?;
        measure.min = if measure.count == 0 {
            min
        } else {
            measure.min.min(min)
        };
    }
    if stats.contains(&Statistic::Max) {
        let max = max.context("Missing maximum for nonempty group")?;
        measure.max = if measure.count == 0 {
            max
        } else {
            measure.max.max(max)
        };
    }
    measure.count += count;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_and_extrema_merge_finite_values_across_batches() -> Result<()> {
        let mut groups = BTreeMap::new();
        let stats = [Statistic::Count, Statistic::Min, Statistic::Max];
        for (keys, numbers) in [
            (
                [Some("first"), Some("empty"), None],
                [Some(4.0), None, Some(2.0)],
            ),
            (
                [Some("first"), Some("empty"), None],
                [Some(-2.0), Some(f64::INFINITY), Some(8.0)],
            ),
        ] {
            let columns = [
                Column::new("group".into(), keys.as_slice()),
                Column::new("value".into(), numbers.as_slice()),
            ];
            add(
                &mut groups,
                &|| vec![Measures::default()],
                &columns,
                &[FieldKind::Text, FieldKind::Number],
                keys.len(),
                &[0],
                None,
                None,
                &[1],
                &stats,
                None,
            )?;
        }

        let output: Vec<_> = groups
            .into_iter()
            .map(|(key, mut measure)| (key, stats.map(|stat| measure[0].result(stat))))
            .collect();
        assert_eq!(
            output,
            vec![
                (
                    vec![Value::Missing],
                    [Value::Record(2), Value::Number(2.0), Value::Number(8.0)]
                ),
                (
                    vec![Value::Text("empty".into())],
                    [Value::Record(0), Value::Missing, Value::Missing]
                ),
                (
                    vec![Value::Text("first".into())],
                    [Value::Record(2), Value::Number(-2.0), Value::Number(4.0)]
                ),
            ]
        );
        Ok(())
    }
}
