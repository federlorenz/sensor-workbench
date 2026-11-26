//! Typed batches shared by calculations, grouped summaries and screening.
use super::*;
use polars::prelude::{
    AnyValue, BooleanChunked, ChunkApply, DataType, Int64Chunked, IntoColumn, NewChunkedArray,
    Scalar, StringChunked,
};

pub(super) fn dtype(kind: FieldKind) -> DataType {
    match kind {
        FieldKind::Number => DataType::Float64,
        FieldKind::Record | FieldKind::Timestamp | FieldKind::Duration => DataType::Int64,
        FieldKind::Text => DataType::String,
        FieldKind::Boolean => DataType::Boolean,
    }
}

pub(super) fn constant(value: &Value, len: usize) -> Column {
    let (kind, scalar) = match value {
        Value::Missing => (DataType::Null, AnyValue::Null),
        Value::Number(n) => (DataType::Float64, AnyValue::Float64(*n)),
        Value::Record(n) | Value::Timestamp(n) | Value::Duration(n) => {
            (DataType::Int64, AnyValue::Int64(*n))
        }
        Value::Bool(b) => (DataType::Boolean, AnyValue::Boolean(*b)),
        Value::Text(text) => (
            DataType::String,
            AnyValue::StringOwned(text.as_str().into()),
        ),
    };
    Column::new_scalar("".into(), Scalar::new(kind, scalar), len)
}

pub(super) fn value(column: &Column, row: usize, kind: FieldKind) -> Result<Value> {
    Ok(match column.get(row)? {
        AnyValue::Null => Value::Missing,
        AnyValue::Float64(n) => Value::Number(n),
        AnyValue::Int64(n) if kind == FieldKind::Timestamp => Value::Timestamp(n),
        AnyValue::Int64(n) if kind == FieldKind::Duration => Value::Duration(n),
        AnyValue::Int64(n) => Value::Record(n),
        AnyValue::Boolean(b) => Value::Bool(b),
        AnyValue::String(s) => Value::Text(s.to_owned()),
        AnyValue::StringOwned(s) => Value::Text(s.to_string()),
        other => anyhow::bail!("Unexpected projected column value {other:?}"),
    })
}

pub(super) fn from_values(values: impl Iterator<Item = Value>, kind: FieldKind) -> Column {
    match kind {
        FieldKind::Number => values
            .map(|value| match value {
                Value::Number(n) => Some(n),
                Value::Record(n) => Some(n as f64),
                _ => None,
            })
            .collect::<Float64Chunked>()
            .into_column(),
        FieldKind::Record | FieldKind::Timestamp | FieldKind::Duration => values
            .map(|value| match value {
                Value::Record(n) | Value::Timestamp(n) | Value::Duration(n) => Some(n),
                _ => None,
            })
            .collect::<Int64Chunked>()
            .into_column(),
        FieldKind::Boolean => values
            .map(|value| match value {
                Value::Bool(b) => Some(b),
                _ => None,
            })
            .collect::<BooleanChunked>()
            .into_column(),
        FieldKind::Text => values
            .map(|value| match value {
                Value::Text(text) => Some(text),
                _ => None,
            })
            .collect::<StringChunked>()
            .into_column(),
    }
}

pub(super) fn finite(numbers: Float64Chunked) -> Result<Column> {
    if numbers.is_finite().all() {
        return Ok(numbers.into_column());
    }
    Ok(numbers
        .into_iter()
        .map(|number| number.filter(|number| number.is_finite()))
        .collect::<Float64Chunked>()
        .into_column())
}

pub(super) fn project(
    projection: &Projection<'_>,
    frame: &DataFrame,
    selection: &Selection,
    range: Range<usize>,
    start: usize,
    kinds: &[FieldKind],
) -> Result<Option<Vec<Column>>> {
    let len = range.len();
    let offsets = match selection {
        Selection::Rows(rows) => Some(IdxCa::from_iter_values(
            "".into(),
            rows[range.clone()]
                .iter()
                .map(|&row| row - start as IdxSize),
        )),
        _ => None,
    };
    let select = |column: &Column| -> Result<Column> {
        Ok(match &offsets {
            Some(offsets) => column.take(offsets)?,
            None => column.slice((range.start - start) as i64, len),
        })
    };
    let mut output = Vec::with_capacity(kinds.len());
    for (binding, &kind) in projection.bindings.iter().zip(kinds) {
        let expected = dtype(kind);
        let column = match binding.bind(frame) {
            BoundShardField::Constant(value) => constant(value, len),
            BoundShardField::Missing => Column::full_null("".into(), len, &expected),
            BoundShardField::Column(_, column) if column.dtype() == &expected => select(column)?,
            BoundShardField::Computed(column) | BoundShardField::Durations(column) => {
                select(&column.cast(&expected)?)?
            }
            BoundShardField::LocalTimestamp(zone, column) if column.dtype() == &DataType::Int64 => {
                select(column)?
                    .i64()?
                    .apply_values(|n| zone.wall_time(n))
                    .into_column()
            }
            _ => return Ok(None),
        };
        if !matches!(column.dtype(), DataType::Null) && column.dtype() != &expected {
            return Ok(None);
        }
        output.push(column.cast(&expected)?);
    }
    Ok(Some(output))
}

#[derive(Debug)]
pub(super) struct UnsupportedProjection;

impl std::fmt::Display for UnsupportedProjection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Physical column type differs from the dataset schema")
    }
}

impl std::error::Error for UnsupportedProjection {}
