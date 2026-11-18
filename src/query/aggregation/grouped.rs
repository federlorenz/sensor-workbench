use super::*;
use crate::table_view::CalendarGrouping;
use polars::prelude::{ChunkAgg, DataType, Int64Chunked, IntoColumn};

pub(super) fn add(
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
    included: Option<&[bool]>,
) -> Result<()> {
    let mut selected = Vec::new();
    let mut windows = Vec::new();
    let mut parts: Vec<Vec<i64>> = calendar.map_or_else(Vec::new, |(_, spec)| {
        vec![Vec::new(); spec.components.len()]
    });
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
            if included.is_some_and(|mask| !mask[index]) {
                continue;
            }
            let window = if let Some((timestamps, bin)) = time {
                let Some(timestamp) = timestamps.get(index) else {
                    continue;
                };
                Some(bin.start(timestamp)?)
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
            return Ok(());
        }
    } else if len == 0 {
        return Ok(());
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
        group_kinds.push(FieldKind::Timestamp);
    }
    for part in parts {
        group_keys.push(Int64Chunked::from_vec("".into(), part).into_column());
        group_kinds.push(FieldKind::Record);
    }
    if calendar.is_some() {
        group_keys.rotate_left(keys.len());
        group_kinds.rotate_left(keys.len());
    }
    let numerical: Vec<_> = values
        .iter()
        .map(|&index| Ok(project(index)?.cast(&DataType::Float64)?.f64()?.clone()))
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
        let measurements = groups.entry(group_key(0)?).or_insert_with(fresh);
        for (column, measure) in numerical.iter().zip(measurements) {
            if extrema_only {
                reduce_extrema(column.clone(), measure, statistics)?;
            } else {
                for value in column
                    .into_iter()
                    .flatten()
                    .filter(|value| value.is_finite())
                {
                    measure.add_number(value);
                }
            }
        }
        return Ok(());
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
        let measures = groups.entry(group_key(first)?).or_insert_with(fresh);
        for (column, measure) in numerical.iter().zip(measures) {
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
                reduce_extrema(selected, measure, statistics)?;
                continue;
            }
            let mut update = |index| {
                if let Some(number) = column.get(index).filter(|n| n.is_finite()) {
                    measure.add_number(number);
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
        }
    }
    Ok(())
}

// Count and extrema merge exactly across shards. The other statistics use the
// shared ordered accumulator to keep saved results reproducible.
fn reduce_extrema(
    chunk: Float64Chunked,
    measure: &mut Measures,
    stats: &[Statistic],
) -> Result<()> {
    use polars::prelude::ChunkFilter;
    let finite = chunk.filter(&chunk.is_finite())?;
    let count = (finite.len() - finite.null_count()) as i64;
    if count == 0 {
        return Ok(());
    }
    if stats.contains(&Statistic::Min) {
        let min = finite.min().context("Missing minimum for nonempty group")?;
        measure.min = if measure.count == 0 {
            min
        } else {
            measure.min.min(min)
        };
    }
    if stats.contains(&Statistic::Max) {
        let max = finite.max().context("Missing maximum for nonempty group")?;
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
