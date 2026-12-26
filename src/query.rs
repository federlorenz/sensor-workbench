//! Read-only queries for tables and plots. Queries borrow their dataset and
//! never create a new workspace or write Parquet.

use crate::dataset::{
    field_kind, resolve_field, BoundShardField, Condition, Dataset, Filter, ShardField, Value,
};
use crate::model::{DatasetColumns, Shard, Source};
use crate::records::{active_read_cancellation, check_cancelled, read_shard};
use anyhow::{ensure, Result};
use polars::prelude::{
    BooleanChunked, ChunkCompareEq, ChunkCompareIneq, ChunkFillNullValue, ChunkFull, ChunkFullNull,
    ChunkSort, ChunkTake, Column, DataFrame, Float64Chunked, IdxCa, IdxSize, NamedFrom,
    SortOptions,
};
use rayon::prelude::*;
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::time::Instant;

mod aggregation;
pub use aggregation::completeness::CadenceOrigin;
pub(crate) use aggregation::completeness::Expectation;
pub use aggregation::forget_cached as forget_cached_aggregations;
pub use aggregation::student_t;
mod columnar;
mod edited;
mod expression;
pub(crate) mod link_formula;
pub(crate) use edited::Clock;
mod matching;
mod page_cache;
mod window;
use page_cache::{visit_projection, PageCache};

/// Rows are in dataset order and values are in the requested field order.
pub type Rows = Vec<Vec<Value>>;

#[derive(Clone)]
pub struct Query<'d, 'f> {
    dataset: &'d Dataset,
    filters: Vec<Filter<'f>>,
    time_basis: TimeBasis,
}

impl Dataset {
    pub fn query<'d, 'f>(&'d self, filters: &[Filter<'f>]) -> Result<Query<'d, 'f>> {
        validate_filters(&DatasetColumns::new(self.revision()), filters)?;
        Ok(Query {
            dataset: self,
            filters: filters.to_vec(),
            time_basis: TimeBasis::default(),
        })
    }
}

impl<'d, 'f> Query<'d, 'f> {
    /// Choose the clock for `timestamp`. Local coordinates represent source
    /// wall times, and the explicit `timestamp_utc` field preserves instants.
    pub fn with_time_basis(mut self, basis: TimeBasis) -> Self {
        self.time_basis = basis;
        self
    }

    /// Add AND conditions to this query.
    pub fn subset(&self, filters: &[Filter<'f>]) -> Result<Self> {
        let columns = DatasetColumns::new(self.dataset.revision());
        validate_filters(&columns, filters)?;
        let mut query = self.clone();
        query.filters.extend_from_slice(filters);
        Ok(query)
    }

    /// Distinct values among the matching rows, including missing values.
    pub fn set_variable(&self, field: &str) -> Result<BTreeSet<Value>> {
        let columns = DatasetColumns::new(self.dataset.revision());
        field_kind(&columns, field)?;
        let mut values = BTreeSet::new();
        for source in &self.dataset.revision.sources {
            for shard in &source.shards {
                let selection = select_in_time_basis(
                    self.workspace(),
                    &columns,
                    source,
                    shard,
                    &self.filters,
                    self.time_basis,
                )?;
                if selection.len(shard) == 0 {
                    continue;
                }
                collect_values(
                    ShardRead {
                        workspace: self.workspace(),
                        columns: &columns,
                        source,
                        shard,
                        selection: &selection,
                    },
                    field,
                    self.time_basis,
                    &mut values,
                )?;
            }
        }
        Ok(values)
    }

    /// Index the matching rows for random access, as required by a scrollable table.
    pub fn table(&self, fields: &[&str]) -> Result<TableData<'d, 'f>> {
        let columns = self.validate_fields(fields)?;
        let mut blocks = Vec::new();
        let mut count = 0usize;
        for source in &self.dataset.revision.sources {
            for shard in &source.shards {
                let selection = select_in_time_basis(
                    self.workspace(),
                    &columns,
                    source,
                    shard,
                    &self.filters,
                    self.time_basis,
                )?;
                let len = selection.len(shard);
                if len > 0 {
                    blocks.push(TableBlock {
                        source,
                        shard,
                        selection,
                        start: count,
                    });
                    count += len;
                }
            }
        }
        Ok(TableData {
            query: self.clone(),
            columns,
            fields: fields.iter().map(|field| (*field).to_owned()).collect(),
            blocks,
            count,
        })
    }

    /// Stream projected rows in shard-sized batches for plotting or aggregation.
    pub fn plot(&self, fields: &[&str]) -> Result<PlotData<'d, 'f>> {
        let columns = self.validate_fields(fields)?;
        Ok(PlotData {
            query: self.clone(),
            columns,
            fields: fields.iter().map(|field| (*field).to_owned()).collect(),
        })
    }

    fn validate_fields(&self, fields: &[&str]) -> Result<DatasetColumns> {
        let columns = DatasetColumns::new(self.dataset.revision());
        ensure!(!fields.is_empty(), "Select at least one field");
        for field in fields {
            field_kind(&columns, field)?;
        }
        Ok(columns)
    }

    fn workspace(&self) -> &Path {
        &self.dataset.document.workspace
    }
}

struct TableBlock<'d> {
    source: &'d Source,
    shard: &'d Shard,
    selection: Selection,
    start: usize,
}

pub struct TableData<'d, 'f> {
    query: Query<'d, 'f>,
    columns: DatasetColumns,
    fields: Vec<String>,
    blocks: Vec<TableBlock<'d>>,
    count: usize,
}

impl<'d, 'f> TableData<'d, 'f> {
    pub fn fields(&self) -> &[String] {
        &self.fields
    }

    pub fn row_count(&self) -> usize {
        self.count
    }

    /// Read a range of matching rows, clipping to the end of the result.
    pub fn read(&self, range: Range<usize>) -> Result<Rows> {
        let end = range.end.min(self.count);
        if range.start >= end {
            return Ok(Vec::new());
        }
        let first = self
            .blocks
            .partition_point(|block| block.start <= range.start)
            - 1;
        let mut result = Vec::with_capacity(end - range.start);
        for block in &self.blocks[first..] {
            if block.start >= end {
                break;
            }
            let start = range.start.saturating_sub(block.start);
            let stop = (end - block.start).min(block.selection.len(block.shard));
            check_cancelled()?;
            let projected = Projection::new(
                &self.columns,
                block.source,
                block.shard,
                &self.fields,
                self.query.time_basis,
            );
            result.extend(projected.read(
                self.query.workspace(),
                block.shard,
                &block.selection,
                start..stop,
                None,
            )?);
        }
        Ok(result)
    }

    pub fn subset(&self, filters: &[Filter<'f>]) -> Result<Self> {
        let fields: Vec<_> = self.fields.iter().map(String::as_str).collect();
        self.query.subset(filters)?.table(&fields)
    }

    pub fn set_variable(&self, field: &str) -> Result<BTreeSet<Value>> {
        field_kind(&self.columns, field)?;
        let mut values = BTreeSet::new();
        for block in &self.blocks {
            check_cancelled()?;
            collect_values(
                ShardRead {
                    workspace: self.query.workspace(),
                    columns: &self.columns,
                    source: block.source,
                    shard: block.shard,
                    selection: &block.selection,
                },
                field,
                self.query.time_basis,
                &mut values,
            )?;
        }
        Ok(values)
    }
}

pub struct PlotData<'d, 'f> {
    query: Query<'d, 'f>,
    columns: DatasetColumns,
    fields: Vec<String>,
}

impl<'d, 'f> PlotData<'d, 'f> {
    pub fn fields(&self) -> &[String] {
        &self.fields
    }

    pub fn for_each_batch(&self, mut visit: impl FnMut(Rows) -> Result<()>) -> Result<()> {
        for source in &self.query.dataset.revision.sources {
            for shard in &source.shards {
                let selection = select_in_time_basis(
                    self.query.workspace(),
                    &self.columns,
                    source,
                    shard,
                    &self.query.filters,
                    self.query.time_basis,
                )?;
                let len = selection.len(shard);
                if len > 0 {
                    let projected = Projection::new(
                        &self.columns,
                        source,
                        shard,
                        &self.fields,
                        self.query.time_basis,
                    );
                    visit(projected.read(
                        self.query.workspace(),
                        shard,
                        &selection,
                        0..len,
                        None,
                    )?)?;
                }
            }
        }
        Ok(())
    }

    pub fn subset(&self, filters: &[Filter<'f>]) -> Result<Self> {
        let fields: Vec<_> = self.fields.iter().map(String::as_str).collect();
        self.query.subset(filters)?.plot(&fields)
    }

    pub fn set_variable(&self, field: &str) -> Result<BTreeSet<Value>> {
        self.query.set_variable(field)
    }
}

/// One shard of a source, read through the dataset's columns and a row
/// selection.
#[derive(Clone, Copy)]
pub(crate) struct ShardRead<'a> {
    pub workspace: &'a Path,
    pub columns: &'a DatasetColumns,
    pub source: &'a Source,
    pub shard: &'a Shard,
    pub selection: &'a Selection,
}

fn collect_values(
    read: ShardRead<'_>,
    field: &str,
    basis: TimeBasis,
    values: &mut BTreeSet<Value>,
) -> Result<()> {
    let ShardRead {
        workspace: path,
        columns,
        source,
        shard,
        selection,
    } = read;
    let binding = resolve_view_field(columns, source, shard, field, basis);
    match binding {
        ShardField::Constant(value) => {
            values.insert(value);
        }
        _ => {
            let frame = read_shard(
                path,
                shard,
                None,
                Some(physical_columns([&binding].into_iter())),
            )?;
            for index in 0..selection.len(shard) {
                if index % 1024 == 0 {
                    check_cancelled()?;
                }
                values.insert(binding.value(&frame, selection.offset(index))?);
            }
        }
    }
    Ok(())
}

fn resolve_view_field<'a>(
    columns: &'a DatasetColumns,
    source: &'a Source,
    shard: &'a Shard,
    field: &str,
    basis: TimeBasis,
) -> ShardField<'a> {
    if let Some(field) = field.strip_prefix(crate::dataset::UTC_COMPANION) {
        return resolve_view_field(columns, source, shard, field, TimeBasis::Utc);
    }
    if basis == TimeBasis::SourceLocal {
        let zone = source.time_zone();
        if field == "timestamp" && !zone.is_utc() {
            return ShardField::LocalTimestamp(zone);
        }
        if matches!(field, "start" | "end") && !source.tags.contains_key(field) {
            if let Some((start, end)) = source.bounds() {
                let utc = if field == "start" { start } else { end };
                return ShardField::Constant(Value::Text(time_label(zone.wall_time(utc))));
            }
        }
        // Datetime metadata on the source's clock, like its readings' times.
        if source.tags.contains_key(field) {
            if let ShardField::Constant(Value::Timestamp(utc)) =
                resolve_field(columns, source, shard, field)
            {
                return ShardField::Constant(Value::Timestamp(zone.wall_time(utc)));
            }
        }
    }
    resolve_field(columns, source, shard, field)
}

struct Projection<'a> {
    bindings: Vec<ShardField<'a>>,
    physical: Vec<String>,
}

impl<'a> Projection<'a> {
    fn new(
        columns: &'a DatasetColumns,
        source: &'a Source,
        shard: &'a Shard,
        fields: &[String],
        basis: TimeBasis,
    ) -> Self {
        let bindings: Vec<_> = fields
            .iter()
            .map(|field| resolve_view_field(columns, source, shard, field, basis))
            .collect();
        let physical = physical_columns(bindings.iter());
        Self { bindings, physical }
    }

    fn read(
        &self,
        path: &Path,
        shard: &Shard,
        selection: &Selection,
        range: Range<usize>,
        cache: Option<&PageCache>,
    ) -> Result<Rows> {
        let mut rows = Vec::with_capacity(range.len());
        visit_projection(
            path,
            shard,
            selection,
            range,
            &self.physical,
            cache,
            |frame, range, start| {
                let bindings: Vec<_> = self
                    .bindings
                    .iter()
                    .map(|binding| binding.bind(frame))
                    .collect();
                for (index, logical) in range.enumerate() {
                    if index % 1024 == 0 {
                        check_cancelled()?;
                    }
                    let row = selection.offset(logical) - start;
                    rows.push(
                        bindings
                            .iter()
                            .map(|binding| binding.value(row))
                            .collect::<Result<_>>()?,
                    );
                }
                Ok(())
            },
        )?;
        Ok(rows)
    }
}

pub(crate) enum Selection {
    None,
    All,
    Rows(Vec<IdxSize>),
    /// Rows some of which a link repeated. What is worked out for a row
    /// beforehand is kept by its number, which tells its copies apart.
    Repeated {
        /// The row of the file that each numbered row reads, in order.
        reads: std::sync::Arc<[IdxSize]>,
        /// The numbered rows selected, in order.
        rows: Vec<IdxSize>,
    },
}

impl Selection {
    fn len(&self, shard: &Shard) -> usize {
        match self {
            Self::None => 0,
            Self::All => shard.rows,
            Self::Rows(rows) | Self::Repeated { rows, .. } => rows.len(),
        }
    }

    /// The row of the file that the selection's row `index` reads. Later
    /// rows never read an earlier one.
    fn offset(&self, index: usize) -> usize {
        match self {
            Self::Repeated { reads, rows } => reads[rows[index] as usize] as usize,
            _ => self.number(index),
        }
    }

    /// What tells the selection's row `index` from the shard's others: its
    /// place in the file, until a link repeats rows.
    fn number(&self, index: usize) -> usize {
        match self {
            Self::All => index,
            Self::Rows(rows) | Self::Repeated { rows, .. } => rows[index] as usize,
            Self::None => unreachable!("a selection without rows has no offsets"),
        }
    }

    /// How many numbers the shard's rows have, selected or not.
    fn numbers(&self, shard: &Shard) -> usize {
        match self {
            Self::Repeated { reads, .. } => reads.len(),
            _ => shard.rows,
        }
    }

    /// How many rows are picked out one by one.
    fn selected(&self) -> usize {
        match self {
            Self::None | Self::All => 0,
            Self::Rows(rows) | Self::Repeated { rows, .. } => rows.len(),
        }
    }

    /// Only those that read a row of the file that `kept` says so of.
    fn kept(self, shard: &Shard, kept: Option<&[bool]>) -> Result<Self> {
        let Some(kept) = kept else {
            return Ok(self);
        };
        let len = self.len(shard);
        let rows: Vec<IdxSize> = (0..len)
            .filter(|&index| kept.get(self.offset(index)) == Some(&true))
            .map(|index| IdxSize::try_from(self.number(index)))
            .collect::<std::result::Result<_, _>>()?;
        Ok(match rows.len() {
            0 => Self::None,
            all if all == len => self,
            _ => self.narrowed(rows),
        })
    }

    /// Only the rows numbered `rows`, in order.
    fn narrowed(&self, rows: Vec<IdxSize>) -> Self {
        match self {
            Self::Repeated { reads, .. } => Self::Repeated {
                reads: reads.clone(),
                rows,
            },
            _ => Self::Rows(rows),
        }
    }

    /// The selection's rows numbered anew, once or more each: the new row
    /// `n` is what was numbered `of[n]`.
    fn repeated(&self, of: &[IdxSize]) -> Result<Self> {
        let reads = match self {
            Self::Repeated { reads, .. } => of.iter().map(|&row| reads[row as usize]).collect(),
            _ => of.into(),
        };
        Ok(Self::Repeated {
            reads,
            rows: (0..IdxSize::try_from(of.len())?).collect(),
        })
    }

    /// The rows of the file for a range of the selection, unless it is all
    /// of them.
    fn offsets(&self, range: Range<usize>) -> Option<Vec<IdxSize>> {
        match self {
            Self::None | Self::All => None,
            Self::Rows(rows) => Some(rows[range].to_vec()),
            Self::Repeated { reads, rows } => {
                let rows = rows[range].iter();
                Some(rows.map(|&row| reads[row as usize]).collect())
            }
        }
    }
}

pub(crate) fn validate_filters(columns: &DatasetColumns, filters: &[Filter<'_>]) -> Result<()> {
    for filter in filters {
        filter.condition.validate(
            filter.field,
            filter_kind(columns, filter.field, &filter.condition)?,
        )?;
    }
    Ok(())
}

fn filter_kind(columns: &DatasetColumns, field: &str, condition: &Condition) -> Result<FieldKind> {
    if matches!(condition.base(), Condition::Range { .. }) && matches!(field, "start" | "end") {
        return Ok(FieldKind::Timestamp);
    }
    field_kind(columns, field)
}

fn range_bound(
    revision: &Revision,
    field: &str,
    input: &str,
    upper: bool,
    time_only: bool,
) -> Result<Option<Value>> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    let value = if view_filter_kind(revision, field)? == FieldKind::Timestamp {
        Value::Timestamp(crate::model::parse_utc_range_bound(
            input, upper, time_only,
        )?)
    } else if view_filter_kind(revision, field)? == FieldKind::Duration {
        Value::Duration(crate::duration::parse(input)?)
    } else {
        parse_view_value(revision, field, input)?
    };
    Ok(Some(value))
}

pub fn view_filter_kind(revision: &Revision, field: &str) -> Result<FieldKind> {
    if matches!(field, "start" | "end") {
        return Ok(FieldKind::Timestamp);
    }
    field_kind(&DatasetColumns::new(revision), field)
}

pub fn view_range_condition(
    revision: &Revision,
    field: &str,
    from: &str,
    to: &str,
    include_missing: bool,
    time_only: bool,
) -> Result<Condition> {
    Ok(Condition::Range {
        min: range_bound(revision, field, from, false, time_only)?,
        max: range_bound(revision, field, to, true, time_only)?,
        include_missing,
        time_only,
    })
}

pub fn view_categories(
    workspace: &Path,
    revision: &Revision,
    field: &str,
) -> Result<BTreeSet<Value>> {
    let columns = DatasetColumns::new(revision);
    ensure!(
        field_kind(&columns, field)? == FieldKind::Text,
        "Choose a text column"
    );
    let mut values = BTreeSet::new();
    for source in &revision.sources {
        for shard in &source.shards {
            check_cancelled()?;
            collect_values(
                ShardRead {
                    workspace,
                    columns: &columns,
                    source,
                    shard,
                    selection: &Selection::All,
                },
                field,
                TimeBasis::Utc,
                &mut values,
            )?;
        }
    }
    Ok(values)
}

fn physical_columns<'a, 'b: 'a>(bindings: impl Iterator<Item = &'a ShardField<'b>>) -> Vec<String> {
    fn collect(binding: &ShardField<'_>, names: &mut BTreeSet<String>) {
        match binding {
            ShardField::Column(name) => {
                names.insert((*name).to_owned());
            }
            ShardField::LocalTimestamp(_) | ShardField::Elapsed(_) => {
                names.insert(crate::model::TIME.to_owned());
            }
            ShardField::Calculated(field) => {
                for input in &field.inputs {
                    collect(input, names);
                }
            }
            ShardField::Constant(_) => {}
        }
    }
    let mut names = BTreeSet::new();
    for binding in bindings {
        collect(binding, &mut names);
    }
    names.into_iter().collect()
}

pub(crate) fn select(
    workspace: &Path,
    columns: &DatasetColumns,
    source: &Source,
    shard: &Shard,
    filters: &[Filter<'_>],
) -> Result<Selection> {
    select_in_time_basis(workspace, columns, source, shard, filters, TimeBasis::Utc)
}

fn select_in_time_basis(
    workspace: &Path,
    columns: &DatasetColumns,
    source: &Source,
    shard: &Shard,
    filters: &[Filter<'_>],
    basis: TimeBasis,
) -> Result<Selection> {
    check_cancelled()?;
    let mut row_filters = Vec::new();
    for filter in filters {
        let datetime_bound = matches!(filter.condition.base(), Condition::Range { .. })
            && matches!(filter.field, "start" | "end");
        let regex = match filter.condition.base() {
            Condition::Regex(pattern) => Some(regex::Regex::new(pattern)?),
            _ => None,
        };
        let binding = resolve_view_field(columns, source, shard, filter.field, basis);
        let matches = move |value: Value| {
            let value = match (datetime_bound, value) {
                (true, Value::Text(text)) => crate::model::parse_time(&text, None, 0)
                    .map_or(Value::Missing, Value::Timestamp),
                (_, value) => value,
            };
            filter.condition.matches(&value, regex.as_ref())
        };
        match binding {
            ShardField::Constant(value) => {
                if !matches(value) {
                    return Ok(Selection::None);
                }
            }
            _ => row_filters.push((binding, &filter.condition, matches)),
        }
    }
    if row_filters.is_empty() {
        return Ok(Selection::All);
    }
    let projection = physical_columns(row_filters.iter().map(|(binding, _, _)| binding));
    let frame = read_shard(workspace, shard, None, Some(projection))?;
    let mut mask = None::<BooleanChunked>;
    let mut fallback = Vec::new();
    for (binding, condition, matches) in &row_filters {
        let bound = binding.bind(&frame);
        if let BoundShardField::Column(_, column) = &bound {
            if let Some(selected) = column_mask(column, condition)? {
                mask = Some(match mask {
                    Some(previous) => &previous & &selected,
                    None => selected,
                });
                continue;
            }
        }
        if let BoundShardField::Computed(column) = &bound {
            if let Some(selected) = column_mask(column, condition)? {
                mask = Some(match mask {
                    Some(previous) => &previous & &selected,
                    None => selected,
                });
                continue;
            }
        }
        fallback.push((bound, matches));
    }
    if fallback.is_empty() {
        if let Some(mask) = mask {
            check_cancelled()?;
            let count: usize = mask
                .downcast_iter()
                .map(|chunk| chunk.values().set_bits())
                .sum();
            if count == frame.height() && count != 0 {
                return Ok(Selection::All);
            }
            if count == 0 {
                return Ok(Selection::None);
            }
            IdxSize::try_from(frame.height())?;
            let mut offsets = Vec::with_capacity(count);
            let mut start = 0;
            for chunk in mask.downcast_iter() {
                check_cancelled()?;
                offsets.extend(
                    chunk
                        .values()
                        .true_idx_iter()
                        .map(|row| (start + row) as IdxSize),
                );
                start += chunk.len();
            }
            return Ok(Selection::Rows(offsets));
        }
    }
    let mut offsets = Vec::new();
    'rows: for row in 0..frame.height() {
        if row % 1024 == 0 {
            check_cancelled()?;
        }
        if mask
            .as_ref()
            .is_some_and(|mask| mask.get(row) != Some(true))
        {
            continue;
        }
        for (binding, matches) in &fallback {
            if !matches(binding.value(row)?) {
                continue 'rows;
            }
        }
        offsets.push(IdxSize::try_from(row)?);
    }
    Ok(if offsets.is_empty() {
        Selection::None
    } else if offsets.len() == frame.height() {
        Selection::All
    } else {
        Selection::Rows(offsets)
    })
}

// Resolve missing values before negating so the mask follows Condition::matches.
fn column_mask(column: &Column, condition: &Condition) -> Result<Option<BooleanChunked>> {
    use Condition::*;
    if let Negated(inner) = condition {
        return Ok(column_mask(column, inner)?.map(|mask| !mask));
    }
    let (mask, missing) = match condition {
        IsMissing => return Ok(Some(column.is_null())),
        IsPresent => return Ok(Some(column.is_not_null())),
        Eq(Value::Text(value)) | Ne(Value::Text(value)) if column.str().is_ok() => {
            let values = column.str()?;
            let mask = if matches!(condition, Eq(_)) {
                values.equal(value.as_str())
            } else {
                values.not_equal(value.as_str())
            };
            (mask, false)
        }
        _ => {
            let Ok(values) = column.f64() else {
                return Ok(None);
            };
            match condition {
                Eq(Value::Number(value)) => (values.equal(*value), false),
                Ne(Value::Number(value)) => (values.not_equal(*value), false),
                Lt(Value::Number(value)) => (values.lt(*value), false),
                Le(Value::Number(value)) => (values.lt_eq(*value), false),
                Gt(Value::Number(value)) => (values.gt(*value), false),
                Ge(Value::Number(value)) => (values.gt_eq(*value), false),
                Range {
                    min,
                    max,
                    include_missing,
                    time_only: false,
                } => {
                    let mask = match (min, max) {
                        (Some(Value::Number(lower)), Some(Value::Number(upper))) => {
                            &values.gt_eq(*lower) & &values.lt_eq(*upper)
                        }
                        (None, Some(Value::Number(upper))) => values.lt_eq(*upper),
                        (Some(Value::Number(lower)), None) => {
                            // A lower bound alone would include NaN in Polars' total order.
                            &values.gt_eq(*lower) & &!values.is_nan()
                        }
                        (None, None) => {
                            return Ok(Some(if *include_missing {
                                BooleanChunked::full("selected".into(), true, values.len())
                            } else {
                                values.is_not_null()
                            }));
                        }
                        _ => return Ok(None),
                    };
                    return Ok(Some(mask.fill_null_with_values(*include_missing)?));
                }
                _ => return Ok(None),
            }
        }
    };
    Ok(Some(mask.fill_null_with_values(missing)?))
}

pub(crate) fn take_rows(frame: &DataFrame, offsets: Vec<IdxSize>) -> Result<DataFrame> {
    Ok(frame.take(&IdxCa::new("row".into(), offsets))?)
}

use crate::dataset::FieldKind;
use crate::model::{time_label, Revision, SourceTimeZone, IDENTIFIER};
use crate::table_view::{ColumnEdit, ColumnKind, TableLayout, TableSettings, TimeBasis};
use anyhow::Context;

pub struct ViewColumns {
    pub available: Vec<String>,
    pub defaults: Vec<String>,
    pub selected: Vec<String>,
}

pub fn view_fields(revision: &Revision, layout: TableLayout) -> Vec<String> {
    view_columns(
        revision,
        &TableSettings {
            layout,
            ..TableSettings::default()
        },
    )
    .defaults
}

pub fn view_columns(revision: &Revision, settings: &TableSettings) -> ViewColumns {
    view_columns_with_schema(revision, &DatasetColumns::new(revision), settings)
}

fn append_derived_fields(available: &mut Vec<String>, settings: &TableSettings) {
    for edit in &settings.column_edits {
        for added in edit.added_columns() {
            if !available.iter().any(|name| name == added) {
                available.push(added.into());
            }
        }
    }
}

pub fn table_field_kind(
    revision: &Revision,
    settings: &TableSettings,
    field: &str,
) -> Result<FieldKind> {
    edited::edited_kind(&DatasetColumns::new(revision), settings, field)
}

/// Column types in the order requested by the table controls.
/// How a table's keys match the values of a view's key column.
#[derive(Debug, PartialEq, Eq)]
pub struct JoinMatches {
    /// The table's rows whose key is in the view, of all its rows.
    pub matched: usize,
    pub rows: usize,
    /// The distinct values of the view's key column that have no row in the
    /// table, of all of them that are set.
    pub unmatched_values: usize,
    pub values: usize,
    /// A few of the table's keys found nowhere in the view, and of the
    /// view's values without a row, to show what differs.
    pub table_examples: Vec<String>,
    pub view_examples: Vec<String>,
}

/// How the keys of `table` match column `key` of the table `settings`
/// make, before a join step is added.
pub fn join_matches(
    workspace: &Path,
    revision: &Revision,
    settings: &TableSettings,
    key: &str,
    table: &crate::table_view::JoinTable,
) -> Result<JoinMatches> {
    const EXAMPLES: usize = 5;
    let kind = table_field_kind(revision, settings, key)?;
    let lookup = edited::Lookup::new(table, kind)?;
    let mut narrow = settings.clone();
    narrow.fields = Some(vec![key.to_owned()]);
    let index = ViewIndex::new(workspace, revision, &narrow)?;
    let values: BTreeSet<Value> = index
        .set_variable(workspace, revision, key)?
        .into_iter()
        .filter(|value| !matches!(value, Value::Missing))
        .map(|value| match value {
            Value::Text(text) => Value::Text(text.trim().to_owned()),
            value => value,
        })
        .collect();
    let unmatched: Vec<&Value> = values
        .iter()
        .filter(|value| !lookup.matches(value))
        .collect();
    let mut table_examples = Vec::new();
    let mut matched = 0;
    for (key, row) in lookup.keys() {
        if values.contains(key) {
            matched += 1;
        } else if table_examples.len() < EXAMPLES {
            table_examples.push(table.rows[row][0].clone());
        }
    }
    Ok(JoinMatches {
        matched,
        rows: table.rows.len(),
        unmatched_values: unmatched.len(),
        values: values.len(),
        table_examples,
        view_examples: unmatched
            .iter()
            .take(EXAMPLES)
            .map(|value| display_view_cell(key, (*value).clone()))
            .collect(),
    })
}

/// The kind of values a window step gives from a column of kind `input`,
/// or why it cannot work along one.
pub fn window_output_kind(
    operation: crate::table_view::WindowOperation,
    input: FieldKind,
) -> Result<FieldKind> {
    window::output_kind(operation, input)
}

pub fn table_field_kinds(
    revision: &Revision,
    settings: &TableSettings,
    fields: &[String],
) -> Result<Vec<FieldKind>> {
    let columns = DatasetColumns::new(revision);
    fields
        .iter()
        .map(|field| edited::edited_kind(&columns, settings, field))
        .collect()
}

/// Casts available for each displayed column, in table order.
pub fn table_cast_options(
    revision: &Revision,
    settings: &TableSettings,
    fields: &[String],
) -> Vec<(String, &'static [crate::table_view::ColumnCast])> {
    let columns = DatasetColumns::new(revision);
    fields
        .iter()
        .filter(|field| !crate::model::is_reserved_metadata_name(field))
        .filter_map(|field| {
            let kind = edited::edited_kind(&columns, settings, field).ok()?;
            let casts = crate::table_view::ColumnCast::for_source(kind);
            (!casts.is_empty()).then(|| (field.clone(), casts))
        })
        .collect()
}

pub fn table_filter_kind(
    revision: &Revision,
    settings: &TableSettings,
    field: &str,
) -> Result<FieldKind> {
    if matches!(field, "start" | "end") {
        return Ok(FieldKind::Timestamp);
    }
    table_field_kind(revision, settings, field)
}

/// A restricted column expression over named inputs, evaluated one row at a
/// time, such as one source's metadata. It uses the same syntax and rules as
/// table calculations. Whole-column statistics such as `mean()` summarise
/// one source's readings; see [`source_summaries`].
pub struct RowCalculation {
    expression: expression::Expression,
    inputs: Vec<String>,
}

impl RowCalculation {
    /// Parse `text`, asking `kind_of` for the kind of each column it names.
    pub fn parse(text: &str, kind_of: impl Fn(&str) -> Result<FieldKind>) -> Result<Self> {
        let inputs = std::cell::RefCell::new(Vec::<String>::new());
        let expression = expression::Expression::parse(text, |name| {
            let kind = kind_of(name)?;
            let mut inputs = inputs.borrow_mut();
            let slot = match inputs.iter().position(|input| input == name) {
                Some(slot) => slot,
                None => {
                    inputs.push(name.to_owned());
                    inputs.len() - 1
                }
            };
            Ok((slot, kind))
        })?;
        // A schema's calculations have no table to show times.
        if let Some(function) = expression.reads_clock() {
            anyhow::bail!(
                "{function} of a datetime depends on the time a table shows: use it in a view's \
                 calculated column instead"
            );
        }
        Ok(Self {
            expression,
            inputs: inputs.into_inner(),
        })
    }

    pub fn kind(&self) -> Result<FieldKind> {
        self.expression.expr.kind()
    }

    /// Whether it uses whole-column statistics such as `mean()`.
    pub fn has_summaries(&self) -> bool {
        !self.expression.reductions.is_empty()
    }

    /// The inputs used outside whole-column statistics.
    pub fn outer_inputs(&self) -> Vec<&str> {
        self.expression
            .outer_slots()
            .into_iter()
            .map(|slot| self.inputs[slot].as_str())
            .collect()
    }

    /// Evaluate with one value per input and the value of each statistic.
    pub fn eval_with(&self, values: &[Value], summaries: &[Value]) -> Value {
        self.expression.expr.eval(values, summaries, None)
    }

    /// The columns the expression reads, in the order `eval` takes them.
    pub fn inputs(&self) -> &[String] {
        &self.inputs
    }

    /// Evaluate with one value per input. Missing inputs, and results that
    /// are not finite (such as a division by zero), give a missing value.
    pub fn eval(&self, values: &[Value]) -> Value {
        self.expression.expr.eval(values, &[], None)
    }

    /// Evaluate a whole column at once, with one column per input.
    pub(crate) fn eval_columns(&self, inputs: &[Column], len: usize) -> Result<Column> {
        self.expression.expr.eval_columns(inputs, &[], len, None)
    }
}

/// The whole-column statistics of a source's calculated column
/// `schema.calculated_columns[position]`, each over all of the source's
/// readings. Blank readings are left out, as in table calculations.
pub(crate) fn source_summaries(
    workspace: &Path,
    source: &Source,
    schema: &crate::model::Schema,
    position: usize,
    calculation: &RowCalculation,
) -> Result<Vec<Value>> {
    use polars::prelude::DataType;
    let mut summaries: Vec<_> = calculation
        .expression
        .reductions
        .iter()
        .map(|(operation, _)| expression::Summary::new(*operation))
        .collect();
    for shard in &source.shards {
        check_cancelled()?;
        let inputs: Vec<_> = calculation
            .inputs()
            .iter()
            .map(|input| crate::dataset::calculation_input(source, schema, shard, input, position))
            .collect();
        let mut physical = physical_columns(inputs.iter());
        if physical.is_empty() {
            // Statistics of metadata alone still count the readings.
            physical.push(crate::model::TIME.to_owned());
        }
        let frame = read_shard(workspace, shard, None, Some(physical))?;
        let len = frame.height();
        let columns = inputs
            .iter()
            .map(|input| {
                Ok(match input.bind(&frame) {
                    BoundShardField::Constant(value) => columnar::constant(value, len),
                    BoundShardField::Column(_, column) => column.clone(),
                    BoundShardField::Computed(column) | BoundShardField::Durations(column) => {
                        column
                    }
                    BoundShardField::LocalTimestamp(..) | BoundShardField::Missing => {
                        Column::full_null("".into(), len, &DataType::Float64)
                    }
                })
            })
            .collect::<Result<Vec<_>>>()?;
        for ((_, expr), summary) in calculation.expression.reductions.iter().zip(&mut summaries) {
            summary.update_column(&expr.eval_columns(&columns, &[], len, None)?)?;
        }
    }
    Ok(summaries
        .into_iter()
        .map(expression::Summary::finish)
        .collect())
}

/// Compute a per-reading calculated column over every row of `frame`.
pub(crate) fn compute_calculated(
    field: &crate::dataset::CalculatedField<'_>,
    frame: &DataFrame,
) -> Result<Column> {
    use polars::prelude::DataType;
    let len = frame.height();
    let inputs = field
        .inputs
        .iter()
        .map(|input| {
            Ok(match input.bind(frame) {
                BoundShardField::Constant(value) => columnar::constant(value, len),
                BoundShardField::Column(_, column) => column.clone(),
                BoundShardField::Computed(column) | BoundShardField::Durations(column) => column,
                BoundShardField::LocalTimestamp(..) | BoundShardField::Missing => {
                    Column::full_null("".into(), len, &DataType::Float64)
                }
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let column = field.calculation.eval_columns(&inputs, len)?;
    Ok(column.cast(&DataType::Float64)?)
}

pub fn table_calculation_kind(
    revision: &Revision,
    settings: &TableSettings,
    input: &str,
) -> Result<ColumnKind> {
    let columns = DatasetColumns::new(revision);
    let expression = expression::Expression::parse(input, |name| {
        Ok((0, edited::edited_kind(&columns, settings, name)?))
    })?;
    match expression.expr.kind()? {
        FieldKind::Number | FieldKind::Record => Ok(ColumnKind::Number),
        FieldKind::Boolean => Ok(ColumnKind::Boolean),
        FieldKind::Duration => Ok(ColumnKind::Duration),
        FieldKind::Timestamp => Ok(ColumnKind::Datetime),
        FieldKind::Text => Ok(ColumnKind::Text),
    }
}

/// A calculation tried on a view before it is added as a step: what it
/// gives, its value in the view's first rows, and how many rows it leaves
/// missing.
#[derive(Debug)]
pub struct CalculationPreview {
    pub kind: ColumnKind,
    /// The view's first datetime column, else its first column, shown
    /// beside the values to place them; never the calculated column itself.
    pub context: Option<String>,
    /// The first rows' context value, if any, and calculated value, as the
    /// table shows them.
    pub rows: Vec<(Option<String>, String)>,
    /// The rows in the view, and how many of them the calculation leaves
    /// missing.
    pub total: usize,
    pub missing: usize,
}

/// Try the calculation `expression` into `target` on the view `settings`
/// make, as its next step would, without adding it: its kind, its values in
/// the first `rows` rows and the missing values among all rows.
pub fn preview_calculation(
    workspace: &Path,
    revision: &Revision,
    settings: &TableSettings,
    target: &str,
    expression: &str,
    rows: usize,
) -> Result<CalculationPreview> {
    let kind = table_calculation_kind(revision, settings, expression)?;
    let edit = crate::table_view::TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: target.to_owned(),
            expression: expression.to_owned(),
            kind,
        },
    };
    let after = settings.after(&edit)?;
    let index = ViewIndex::new(workspace, revision, &after)?;
    let fields = index.fields();
    let column = fields
        .iter()
        .position(|field| field == target)
        .context("The calculated column is not in the view")?;
    // The rows are placed by the view's first datetime column, else by its
    // first column, unless that is the calculated one.
    let columns = DatasetColumns::new(revision);
    let place = fields
        .iter()
        .position(|field| {
            field != target
                && matches!(
                    edited::edited_kind(&columns, &after, field),
                    Ok(FieldKind::Timestamp)
                )
        })
        .or((column != 0).then_some(0));
    let context = place.map(|place| fields[place].clone());
    let shown = index.read(workspace, revision, 0..rows)?;
    let rows = shown
        .into_iter()
        .map(|row| {
            let value = display_view_cell(target, row[column].clone());
            let place = place.map(|place| display_view_cell(&fields[place], row[place].clone()));
            (place, value)
        })
        .collect();
    // Counted in blocks, so a large view is not read into memory at once.
    let total = index.row_count();
    let mut missing = 0;
    for start in (0..total).step_by(65_536) {
        check_cancelled()?;
        let block = index.read_columns(
            workspace,
            revision,
            start..(start + 65_536).min(total),
            column..column + 1,
        )?;
        missing += block
            .iter()
            .filter(|row| matches!(row[0], Value::Missing))
            .count();
    }
    Ok(CalculationPreview {
        kind,
        context,
        rows,
        total,
        missing,
    })
}

pub fn parse_table_literal(kind: FieldKind, input: &str) -> Result<Value> {
    Ok(match kind {
        FieldKind::Text => Value::Text(input.to_owned()),
        FieldKind::Boolean => Value::Bool(
            input
                .trim()
                .to_ascii_lowercase()
                .parse()
                .context("Enter true or false")?,
        ),
        FieldKind::Timestamp => Value::Timestamp(
            crate::model::parse_time(input.trim(), None, 0)
                .context("Enter a date or UTC date and time")?,
        ),
        FieldKind::Number => {
            let number: f64 = input.trim().parse().context("Enter a number")?;
            ensure!(number.is_finite(), "Enter a finite number");
            Value::Number(number)
        }
        FieldKind::Record => Value::Record(input.trim().parse().context("Enter a whole number")?),
        FieldKind::Duration => Value::Duration(crate::duration::parse(input)?),
    })
}

pub fn table_range_condition(
    revision: &Revision,
    settings: &TableSettings,
    field: &str,
    from: &str,
    to: &str,
    include_missing: bool,
    time_only: bool,
) -> Result<Condition> {
    let kind = table_filter_kind(revision, settings, field)?;
    let local = settings.time_basis == TimeBasis::SourceLocal && field != "timestamp_utc";
    let bound = |value: &str, upper| -> Result<Option<Value>> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        if kind == FieldKind::Timestamp {
            if local && revision.has_local_time() {
                ensure!(
                    chrono::DateTime::parse_from_rfc3339(value).is_err(),
                    "Enter a date and time without a UTC offset for a source-local filter"
                );
            }
            let parsed =
                crate::model::parse_utc_range_bound(value, upper, time_only).map_err(|error| {
                    if local {
                        anyhow::anyhow!(
                            "Enter a date (YYYY-MM-DD), a date and time, or HH:MM for time of day"
                        )
                    } else {
                        error
                    }
                })?;
            Ok(Some(Value::Timestamp(parsed)))
        } else {
            parse_table_literal(kind, value).map(Some)
        }
    };
    Ok(Condition::Range {
        min: bound(from, false)?,
        max: bound(to, true)?,
        include_missing,
        time_only,
    })
}

fn view_columns_with_schema(
    revision: &Revision,
    columns: &DatasetColumns,
    settings: &TableSettings,
) -> ViewColumns {
    if let Some(stage) = &settings.aggregate {
        let mut available: Vec<_> = stage.specification.output_names().collect();
        append_derived_fields(&mut available, settings);
        return ViewColumns {
            selected: settings.fields.clone().unwrap_or_else(|| available.clone()),
            defaults: available.clone(),
            available,
        };
    }
    let fields = &columns.schema.fields;
    if settings.layout == TableLayout::Legacy {
        let has_local_time = revision.has_local_time();
        let clock = if settings.time_basis == TimeBasis::SourceLocal && has_local_time {
            "timestamp"
        } else {
            "timestamp_utc"
        };
        let mut available: Vec<_> = [clock, "source"]
            .into_iter()
            .chain(fields.iter().map(|field| field.name.as_str()))
            .chain([IDENTIFIER])
            .map(str::to_owned)
            .collect();
        append_derived_fields(&mut available, settings);
        let defaults = available.clone();
        if has_local_time {
            let alternate = if clock == "timestamp" {
                "timestamp_utc"
            } else {
                "timestamp"
            };
            available.push(alternate.into());
        }
        return ViewColumns {
            selected: settings.fields.clone().unwrap_or_else(|| defaults.clone()),
            defaults,
            available,
        };
    }

    let essentials = [
        IDENTIFIER,
        "timestamp",
        crate::model::ELAPSED,
        "start",
        "end",
        "length",
    ];
    let simplified = settings.layout == TableLayout::Simplified;
    let schema_metadata = if simplified {
        revision.schema_metadata_names()
    } else {
        BTreeSet::new()
    };
    let metadata: BTreeSet<_> = if simplified {
        // Older saved revisions may lack markers on their synthesized metadata fields.
        revision
            .sources
            .iter()
            .flat_map(|source| source.tags.keys())
            .collect()
    } else {
        BTreeSet::new()
    };
    let mut available: Vec<_> = essentials.into_iter().map(str::to_owned).collect();
    for field in fields {
        let name = field.name.as_str();
        if essentials.contains(&name)
            || matches!(name, "source" | "timestamp_utc")
            || schema_metadata.contains(name)
        {
            continue;
        }
        if !simplified || field.simplified_view || metadata.contains(&field.name) {
            available.push(field.name.clone());
        }
    }
    append_derived_fields(&mut available, settings);
    // The dataset's hidden columns stay available to choose.
    let defaults: Vec<_> = available
        .iter()
        .filter(|name| !columns.hidden.contains(*name))
        .cloned()
        .collect();
    if revision.has_local_time() {
        available.push("timestamp_utc".into());
    }
    let eligible: BTreeSet<_> = available.iter().map(String::as_str).collect();
    let selected = settings
        .fields
        .as_ref()
        .map(|fields| {
            fields
                .iter()
                .filter(|name| !simplified || eligible.contains(name.as_str()))
                .cloned()
                .collect::<Vec<_>>()
        })
        .filter(|fields| !fields.is_empty())
        .unwrap_or_else(|| defaults.clone());
    ViewColumns {
        defaults,
        available,
        selected,
    }
}

pub fn parse_view_value(revision: &Revision, field: &str, input: &str) -> Result<Value> {
    parse_table_literal(field_kind(&DatasetColumns::new(revision), field)?, input)
}

pub fn validate_view(revision: &Revision, settings: &TableSettings) -> Result<()> {
    let columns = DatasetColumns::new(revision);
    if settings.aggregate.is_some() || !settings.column_edits.is_empty() {
        let fields = view_columns_with_schema(revision, &columns, settings).selected;
        return edited::validate(&columns, settings, &fields);
    }
    for field in settings
        .fields
        .iter()
        .flatten()
        .chain(settings.sort.iter().map(|sort| &sort.field))
    {
        field_kind(&columns, field)?;
    }
    validate_filters(&columns, &borrow_filters(settings))
}

fn borrow_filters(settings: &TableSettings) -> Vec<Filter<'_>> {
    settings
        .filters
        .iter()
        .map(|filter| Filter {
            field: &filter.field,
            condition: filter.condition.clone(),
        })
        .collect()
}

struct ViewBlock {
    source: usize,
    shard: usize,
    selection: Selection,
    start: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ViewRow {
    block: usize,
    offset: usize,
}

enum ViewOrder {
    Locations(Vec<ViewRow>),
    Ranks(IdxCa),
}

enum ShardKeys {
    Values(Vec<Value>),
    Numbers(Float64Chunked),
}

fn compare_view_keys(a: &Value, b: &Value, descending: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (a, b) {
        (Value::Missing, Value::Missing) => Equal,
        (Value::Missing, _) => Greater,
        (_, Value::Missing) => Less,
        _ if descending => b.cmp(a),
        _ => a.cmp(b),
    }
}

fn sort_view_rows(
    mut keys: Vec<(Value, ViewRow)>,
    descending: bool,
    started: Option<Instant>,
) -> Result<Vec<ViewRow>> {
    check_cancelled()?;
    let ranking = started.map(|started| {
        eprintln!(
            "Table sort keys and row selection: {:.3}s",
            started.elapsed().as_secs_f64()
        );
        Instant::now()
    });
    keys.par_sort_unstable_by(|(a, left), (b, right)| {
        compare_view_keys(a, b, descending).then_with(|| left.cmp(right))
    });
    check_cancelled()?;
    let order = keys.into_iter().map(|(_, row)| row).collect();
    if let Some(ranking) = ranking {
        eprintln!(
            "Table sort ranking: {:.3}s",
            ranking.elapsed().as_secs_f64()
        );
    }
    Ok(order)
}

fn read_key_column(workspace: &Path, shard: &Shard, binding: &ShardField<'_>) -> Result<DataFrame> {
    match binding {
        ShardField::Constant(_) => Ok(DataFrame::empty()),
        _ => read_shard(
            workspace,
            shard,
            None,
            Some(physical_columns([binding].into_iter())),
        ),
    }
}

fn selected_numbers(
    binding: &BoundShardField<'_>,
    selection: &Selection,
    len: usize,
) -> Result<Option<Float64Chunked>> {
    use BoundShardField::*;
    Ok(match binding {
        Constant(Value::Number(value)) => Some(Float64Chunked::full("value".into(), *value, len)),
        Constant(Value::Missing) | Missing => Some(Float64Chunked::full_null("value".into(), len)),
        Column(_, column) => selected_column_numbers(column, selection)?,
        Computed(column) => selected_column_numbers(column, selection)?,
        _ => None,
    })
}

fn selected_column_numbers(
    column: &Column,
    selection: &Selection,
) -> Result<Option<Float64Chunked>> {
    Ok(match column.f64() {
        Ok(column) => Some(match selection.offsets(0..selection.selected()) {
            Some(offsets) => column.take(&IdxCa::from_vec("row".into(), offsets))?,
            None => column.clone(),
        }),
        Err(_) => None,
    })
}

/// Resolve row selections and optionally decode sort keys, retaining dataset order.
fn prepare_shards(
    workspace: &Path,
    revision: &Revision,
    columns: &DatasetColumns,
    filters: &[Filter<'_>],
    sort: Option<&crate::table_view::Sort>,
    basis: TimeBasis,
    kept: &crate::linked::shared::Kept,
) -> Result<Vec<(ViewBlock, ShardKeys)>> {
    let shards = revision
        .sources
        .iter()
        .enumerate()
        .flat_map(|(source, entry)| {
            entry
                .shards
                .iter()
                .enumerate()
                .map(move |(shard, _)| (source, shard))
        });
    let numeric = sort.is_some_and(|sort| {
        field_kind(columns, &sort.field).is_ok_and(|kind| kind == FieldKind::Number)
    }) && revision
        .sources
        .iter()
        .flat_map(|source| &source.shards)
        .try_fold(0usize, |total, shard| total.checked_add(shard.rows))
        .is_some_and(|rows| IdxSize::try_from(rows).is_ok());
    let prepare = |(source_index, shard_index): (usize, usize)| {
        let source = &revision.sources[source_index];
        let shard = &source.shards[shard_index];
        let selection = select_in_time_basis(workspace, columns, source, shard, filters, basis)?
            .kept(shard, kept.rows(source, shard))?;
        let len = selection.len(shard);
        if len == 0 {
            return Ok(None);
        }
        let mut keys = ShardKeys::Values(Vec::new());
        if let Some(sort) = sort {
            let binding = resolve_view_field(columns, source, shard, &sort.field, basis);
            let frame = read_key_column(workspace, shard, &binding)?;
            let binding = binding.bind(&frame);
            let numbers = if numeric {
                selected_numbers(&binding, &selection, len)?
            } else {
                None
            };
            keys = if let Some(numbers) = numbers {
                ShardKeys::Numbers(numbers)
            } else {
                let mut values = Vec::with_capacity(len);
                for offset in 0..len {
                    if offset % 1024 == 0 {
                        check_cancelled()?;
                    }
                    values.push(binding.value(selection.offset(offset))?);
                }
                ShardKeys::Values(values)
            };
        }
        Ok(Some((
            ViewBlock {
                source: source_index,
                shard: shard_index,
                selection,
                start: 0,
            },
            keys,
        )))
    };
    if filters.is_empty() && sort.is_none() {
        return shards.map(prepare).filter_map(Result::transpose).collect();
    }
    let cancellation = active_read_cancellation();
    // Use indexed collection so equal keys retain the original shard and row order.
    let results: Vec<_> = shards
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|shard| {
            if let Some(token) = &cancellation {
                token.run(|| prepare(shard))
            } else {
                prepare(shard)
            }
        })
        .collect();
    results.into_iter().filter_map(Result::transpose).collect()
}

/// Reusable index for a configured table. Filtering keeps row selections and
/// sorting adds a permutation of row locations. Display values remain on disk.
pub struct ViewIndex {
    revision: String,
    columns: DatasetColumns,
    fields: Vec<String>,
    field_kinds: Vec<FieldKind>,
    blocks: Vec<ViewBlock>,
    order: Option<ViewOrder>,
    page_cache: PageCache,
    count: usize,
    edited: Option<edited::EditedTable>,
    aggregate_rows: Option<std::sync::Arc<Rows>>,
    time_basis: TimeBasis,
    /// How the links after an aggregation matched.
    links: Vec<crate::linked::LinkCounts>,
    /// The linked datasets it was made from.
    linked: Vec<crate::linked::Stamp>,
}

/// Roughly how much memory rows of values take: every cell's fixed size,
/// and text sampled from up to 1,000 evenly spread rows.
pub fn rows_memory_bytes(rows: &Rows) -> usize {
    let cells: usize = rows.iter().map(Vec::len).sum();
    let step = (rows.len() / 1000).max(1);
    let sampled: Vec<&Vec<Value>> = rows.iter().step_by(step).collect();
    let text: usize = sampled
        .iter()
        .flat_map(|row| row.iter())
        .map(|value| value.memory_bytes() - std::mem::size_of::<Value>())
        .sum();
    let text = text * rows.len() / sampled.len().max(1);
    cells * std::mem::size_of::<Value>() + rows.len() * std::mem::size_of::<Vec<Value>>() + text
}

impl ViewIndex {
    /// Whether each row of the whole table is among its own, for one whose
    /// steps are filters alone.
    pub(crate) fn rows_selected(&self, revision: &Revision) -> Vec<bool> {
        let mut starts = Vec::new();
        let mut rows = 0;
        for source in &revision.sources {
            let mut of_source = Vec::new();
            for shard in &source.shards {
                of_source.push(rows);
                rows += shard.rows;
            }
            starts.push(of_source);
        }
        let mut selected = vec![false; rows];
        for block in &self.blocks {
            let shard = &revision.sources[block.source].shards[block.shard];
            let start = starts[block.source][block.shard];
            for index in 0..block.selection.len(shard) {
                selected[start + block.selection.offset(index)] = true;
            }
        }
        selected
    }

    /// Roughly how much memory the index keeps: its row selections and sort
    /// order, aggregated rows, and cached sorted pages. Kept to decide how
    /// many background views to keep, so an estimate within some tens of
    /// percent is enough.
    pub fn memory_bytes(&self) -> usize {
        let selections: usize = self
            .blocks
            .iter()
            .map(|block| {
                std::mem::size_of::<ViewBlock>()
                    + match &block.selection {
                        Selection::Rows(rows) => rows.len() * std::mem::size_of::<IdxSize>(),
                        Selection::Repeated { reads, rows } => {
                            (reads.len() + rows.len()) * std::mem::size_of::<IdxSize>()
                        }
                        Selection::None | Selection::All => 0,
                    }
            })
            .sum();
        let order = match &self.order {
            Some(ViewOrder::Locations(rows)) => rows.len() * std::mem::size_of::<ViewRow>(),
            Some(ViewOrder::Ranks(ranks)) => ranks.len() * std::mem::size_of::<IdxSize>(),
            None => 0,
        };
        let aggregated = self.aggregate_rows.as_deref().map_or(0, rows_memory_bytes);
        selections + order + aggregated + self.page_cache.bytes()
    }

    pub fn new(workspace: &Path, revision: &Revision, settings: &TableSettings) -> Result<Self> {
        let (mut index, linked) =
            crate::linked::tracked(|| Self::prepare(workspace, revision, settings))?;
        index.linked = linked;
        Ok(index)
    }

    /// How the rows of each link to another dataset matched, for the links
    /// since the last aggregation, in the order of the steps.
    pub fn links(&self) -> &[crate::linked::LinkCounts] {
        self.edited
            .as_ref()
            .map_or(&self.links, |edited| edited.links())
    }

    /// Whether the linked datasets are as they were when it was made.
    pub fn is_current(&self) -> bool {
        self.linked.iter().all(crate::linked::Stamp::is_current)
    }

    fn prepare(workspace: &Path, revision: &Revision, settings: &TableSettings) -> Result<Self> {
        if settings.aggregate.is_none() && settings.column_edits.is_empty() {
            validate_view(revision, settings)?;
        }
        let columns = DatasetColumns::new(revision);
        let filters = borrow_filters(settings);
        let fields = view_columns_with_schema(revision, &columns, settings).selected;
        let field_kinds = fields
            .iter()
            .map(|field| edited::edited_kind(&columns, settings, field))
            .collect::<Result<_>>()?;
        let mut index = Self {
            revision: revision.id.clone(),
            columns,
            fields,
            field_kinds,
            blocks: Vec::new(),
            order: None,
            page_cache: PageCache::default(),
            count: 0,
            edited: None,
            aggregate_rows: None,
            time_basis: settings.time_basis,
            links: Vec::new(),
            linked: Vec::new(),
        };
        if let Some(stage) = &settings.aggregate {
            let plan = edited::AggregateEdits::new(&index.columns, settings, &index.fields)?;
            let rows = aggregation::execute(workspace, revision, &index.columns, stage)?;
            let (rows, links) = plan.apply(rows, workspace, settings)?;
            index.links = links;
            index.count = rows.len();
            index.aggregate_rows = Some(rows);
            return Ok(index);
        }
        if !settings.column_edits.is_empty() {
            let (edited, blocks, order, count) = edited::EditedTable::prepare(
                workspace,
                revision,
                &index.columns,
                settings,
                &index.fields,
            )?;
            index.count = count;
            index.blocks = blocks;
            index.order = order.map(ViewOrder::Locations);
            index.edited = Some(edited);
            return Ok(index);
        }
        let started = (settings.sort.is_some()
            && std::env::var_os("SENSOR_WORKBENCH_PROFILE_TABLE").is_some())
        .then(Instant::now);
        let prepared = prepare_shards(
            workspace,
            revision,
            &index.columns,
            &filters,
            settings.sort.as_ref(),
            settings.time_basis,
            &settings.kept,
        )?;
        let numeric = settings.sort.is_some()
            && prepared
                .iter()
                .all(|(_, keys)| matches!(keys, ShardKeys::Numbers(_)));
        let mut numbers = numeric.then(|| Float64Chunked::full_null("key".into(), 0));
        let mut keys = Vec::new();
        if !numeric && settings.sort.is_some() {
            keys.reserve(
                prepared
                    .iter()
                    .map(|(block, _)| {
                        block
                            .selection
                            .len(&revision.sources[block.source].shards[block.shard])
                    })
                    .sum(),
            );
        }
        for (mut block, shard_keys) in prepared {
            let shard = &revision.sources[block.source].shards[block.shard];
            block.start = index.count;
            index.count += block.selection.len(shard);
            let position = index.blocks.len();
            match shard_keys {
                ShardKeys::Numbers(shard_keys) if numeric => {
                    numbers
                        .as_mut()
                        .context("Missing numeric sort column")?
                        .append_owned(shard_keys)?;
                }
                ShardKeys::Numbers(shard_keys) => {
                    keys.extend(shard_keys.into_iter().enumerate().map(|(offset, key)| {
                        (
                            key.map_or(Value::Missing, Value::Number),
                            ViewRow {
                                block: position,
                                offset,
                            },
                        )
                    }))
                }
                ShardKeys::Values(shard_keys) => {
                    keys.extend(shard_keys.into_iter().enumerate().map(|(offset, key)| {
                        (
                            key,
                            ViewRow {
                                block: position,
                                offset,
                            },
                        )
                    }))
                }
            }
            index.blocks.push(block);
        }
        if let Some(sort) = &settings.sort {
            check_cancelled()?;
            index.order = Some(if let Some(numbers) = numbers {
                let ranks = numbers.arg_sort(SortOptions {
                    descending: sort.descending,
                    nulls_last: true,
                    maintain_order: true,
                    ..Default::default()
                });
                check_cancelled()?;
                ViewOrder::Ranks(ranks)
            } else {
                ViewOrder::Locations(sort_view_rows(keys, sort.descending, started)?)
            });
        }
        Ok(index)
    }

    pub fn fields(&self) -> &[String] {
        &self.fields
    }
    /// Datatypes in the same order as `fields()`, including table edits.
    pub fn field_kinds(&self) -> &[FieldKind] {
        &self.field_kinds
    }

    pub fn row_count(&self) -> usize {
        self.count
    }

    /// Distinct values among the rows that make up this table.
    pub fn set_variable(
        &self,
        workspace: &Path,
        revision: &Revision,
        field: &str,
    ) -> Result<BTreeSet<Value>> {
        ensure!(
            self.revision == revision.id,
            "The table and dataset revision differ"
        );
        let column = self
            .fields
            .iter()
            .position(|name| name == field)
            .context("Unknown table column")?;
        if let Some(rows) = &self.aggregate_rows {
            let mut values = BTreeSet::new();
            for chunk in rows.chunks(4096) {
                check_cancelled()?;
                values.extend(chunk.iter().map(|row| row[column].clone()));
            }
            return Ok(values);
        }
        if let Some(edited) = &self.edited {
            return edited.values(workspace, revision, &self.columns, &self.blocks, column);
        }
        let mut values = BTreeSet::new();
        for block in &self.blocks {
            check_cancelled()?;
            let source = &revision.sources[block.source];
            collect_values(
                ShardRead {
                    workspace,
                    columns: &self.columns,
                    source,
                    shard: &source.shards[block.shard],
                    selection: &block.selection,
                },
                field,
                self.time_basis,
                &mut values,
            )?;
        }
        Ok(values)
    }

    pub fn read(&self, workspace: &Path, revision: &Revision, range: Range<usize>) -> Result<Rows> {
        self.read_columns(workspace, revision, range, 0..self.fields.len())
    }

    /// Read only the given columns in the current view's row and column order.
    pub fn read_columns(
        &self,
        workspace: &Path,
        revision: &Revision,
        range: Range<usize>,
        columns: Range<usize>,
    ) -> Result<Rows> {
        ensure!(
            columns.start <= columns.end && columns.end <= self.fields.len(),
            "Invalid table column range"
        );
        ensure!(
            self.revision == revision.id,
            "The table and dataset revision differ"
        );
        let end = range.end.min(self.count);
        if range.start >= end {
            return Ok(Vec::new());
        }
        if let Some(rows) = &self.aggregate_rows {
            return Ok(rows[range.start..end]
                .iter()
                .map(|row| row[columns.clone()].to_vec())
                .collect());
        }
        if let Some(order) = &self.order {
            let mut positions = std::collections::BTreeMap::<usize, Vec<(usize, usize)>>::new();
            for (output, row) in (range.start..end).enumerate() {
                let location = match order {
                    ViewOrder::Locations(locations) => locations[row],
                    ViewOrder::Ranks(ranks) => {
                        let rank = ranks.get(row).context("Numeric sort rank is missing")? as usize;
                        let block = self.blocks.partition_point(|block| block.start <= rank) - 1;
                        ViewRow {
                            block,
                            offset: rank - self.blocks[block].start,
                        }
                    }
                };
                positions
                    .entry(location.block)
                    .or_default()
                    .push((location.offset, output));
            }
            let mut rows = vec![Vec::new(); end - range.start];
            let cancellation = active_read_cancellation();
            let read = |(block, mut offsets): (usize, Vec<(usize, usize)>)| {
                let work = || -> Result<_> {
                    offsets.sort_unstable();
                    let block = &self.blocks[block];
                    let source = &revision.sources[block.source];
                    let shard = &source.shards[block.shard];
                    let selected = block.selection.narrowed(
                        offsets
                            .iter()
                            .map(|(offset, _)| IdxSize::try_from(block.selection.number(*offset)))
                            .collect::<std::result::Result<_, _>>()?,
                    );
                    let values = self.read_block(
                        workspace,
                        source,
                        shard,
                        &selected,
                        0..offsets.len(),
                        columns.clone(),
                    )?;
                    Ok((offsets, values))
                };
                if let Some(token) = &cancellation {
                    token.run(work)
                } else {
                    work()
                }
            };
            let mut positions = positions.into_iter();
            loop {
                // Bound concurrent decompression even on machines with many cores.
                let batch: Vec<_> = positions.by_ref().take(4).collect();
                if batch.is_empty() {
                    break;
                }
                let results = batch
                    .into_par_iter()
                    .map(read)
                    .collect::<Result<Vec<_>>>()?;
                for (offsets, values) in results {
                    for ((_, output), row) in offsets.into_iter().zip(values) {
                        rows[output] = row;
                    }
                }
            }
            return Ok(rows);
        }
        let first = self
            .blocks
            .partition_point(|block| block.start <= range.start)
            - 1;
        let mut rows = Vec::with_capacity(end - range.start);
        for block in &self.blocks[first..] {
            if block.start >= end {
                break;
            }
            let source = &revision.sources[block.source];
            let shard = &source.shards[block.shard];
            let start = range.start.saturating_sub(block.start);
            let stop = (end - block.start).min(block.selection.len(shard));
            rows.extend(self.read_block(
                workspace,
                source,
                shard,
                &block.selection,
                start..stop,
                columns.clone(),
            )?);
        }
        Ok(rows)
    }

    // Consumers of an unsorted projection can process shards in storage order.
    pub(crate) fn for_each_batch(
        &self,
        workspace: &Path,
        revision: &Revision,
        mut visit: impl FnMut(Option<&Source>, Rows) -> Result<()>,
    ) -> Result<()> {
        debug_assert!(self.order.is_none());
        const BATCH: usize = 16_384;
        if let Some(rows) = &self.aggregate_rows {
            for chunk in rows.chunks(BATCH) {
                check_cancelled()?;
                visit(None, chunk.to_vec())?;
            }
        } else {
            for block in &self.blocks {
                let source = &revision.sources[block.source];
                let shard = &source.shards[block.shard];
                let end = block.selection.len(shard);
                for start in (0..end).step_by(BATCH) {
                    check_cancelled()?;
                    let rows = self.read_block(
                        workspace,
                        source,
                        shard,
                        &block.selection,
                        start..start.saturating_add(BATCH).min(end),
                        0..self.fields.len(),
                    )?;
                    visit(Some(source), rows)?;
                }
            }
        }
        Ok(())
    }

    fn for_each_column_batch(
        &self,
        workspace: &Path,
        revision: &Revision,
        mut visit: impl FnMut(Option<&Source>, Vec<Column>, usize) -> Result<()>,
    ) -> Result<()> {
        const BATCH: usize = 16_384;
        debug_assert!(self.order.is_none());
        if let Some(rows) = &self.aggregate_rows {
            for batch in rows.chunks(BATCH) {
                check_cancelled()?;
                let columns = self
                    .field_kinds
                    .iter()
                    .enumerate()
                    .map(|(index, &kind)| {
                        columnar::from_values(batch.iter().map(|row| row[index].clone()), kind)
                    })
                    .collect();
                visit(None, columns, batch.len())?;
            }
            return Ok(());
        }
        for block in &self.blocks {
            self.block_column_batches(workspace, revision, block, &mut visit)?;
        }
        Ok(())
    }

    /// Visit one block's rows as typed column batches.
    fn block_column_batches(
        &self,
        workspace: &Path,
        revision: &Revision,
        block: &ViewBlock,
        mut visit: impl FnMut(Option<&Source>, Vec<Column>, usize) -> Result<()>,
    ) -> Result<()> {
        const BATCH: usize = 16_384;
        let source = &revision.sources[block.source];
        let shard = &source.shards[block.shard];
        let end = block.selection.len(shard);
        let projection =
            Projection::new(&self.columns, source, shard, &self.fields, self.time_basis);
        for start in (0..end).step_by(BATCH) {
            check_cancelled()?;
            let range = start..(start + BATCH).min(end);
            if let Some(edited) = &self.edited {
                edited.visit_columns(
                    ShardRead {
                        workspace,
                        columns: &self.columns,
                        source,
                        shard,
                        selection: &block.selection,
                    },
                    range,
                    |columns, len| visit(Some(source), columns, len),
                )?;
            } else {
                visit_projection(
                    workspace,
                    shard,
                    &block.selection,
                    range,
                    &projection.physical,
                    None,
                    |frame, range, start| {
                        let len = range.len();
                        let columns = columnar::project(
                            &projection,
                            frame,
                            &block.selection,
                            range,
                            start,
                            &self.field_kinds,
                        )?
                        .ok_or(columnar::UnsupportedProjection)?;
                        visit(Some(source), columns, len)
                    },
                )?;
            }
        }
        Ok(())
    }

    /// Read and `map` column batches on all cores, then `consume` the results
    /// one at a time in table order, as [`Self::for_each_column_batch`] visits
    /// them. Order-sensitive work, such as floating-point sums, belongs in
    /// `consume` so results do not depend on the number of cores. A few
    /// shards per core are read at a time, which bounds the memory held.
    fn map_column_batches<T: Send>(
        &self,
        workspace: &Path,
        revision: &Revision,
        map: impl Fn(Option<&Source>, Vec<Column>, usize) -> Result<T> + Sync,
        mut consume: impl FnMut(T) -> Result<()>,
    ) -> Result<()>
    where
        Self: Sync,
    {
        debug_assert!(self.order.is_none());
        if self.aggregate_rows.is_some() {
            return self.for_each_column_batch(workspace, revision, |source, columns, len| {
                consume(map(source, columns, len)?)
            });
        }
        let cancellation = active_read_cancellation();
        let round = rayon::current_num_threads().max(1) * 4;
        for blocks in self.blocks.chunks(round) {
            check_cancelled()?;
            let mapped: Vec<Result<Vec<T>>> = blocks
                .par_iter()
                .map(|block| {
                    let read = || {
                        let mut results = Vec::new();
                        self.block_column_batches(
                            workspace,
                            revision,
                            block,
                            |source, columns, len| {
                                results.push(map(source, columns, len)?);
                                Ok(())
                            },
                        )?;
                        Ok(results)
                    };
                    match &cancellation {
                        Some(token) => token.run(read),
                        None => read(),
                    }
                })
                .collect();
            for results in mapped {
                for result in results? {
                    consume(result)?;
                }
            }
        }
        Ok(())
    }

    fn read_block(
        &self,
        workspace: &Path,
        source: &Source,
        shard: &Shard,
        selection: &Selection,
        range: Range<usize>,
        columns: Range<usize>,
    ) -> Result<Rows> {
        let cache = self.order.as_ref().map(|_| &self.page_cache);
        if let Some(edited) = &self.edited {
            edited.read(
                ShardRead {
                    workspace,
                    columns: &self.columns,
                    source,
                    shard,
                    selection,
                },
                range,
                columns,
                cache,
            )
        } else {
            Projection::new(
                &self.columns,
                source,
                shard,
                &self.fields[columns],
                self.time_basis,
            )
            .read(workspace, shard, selection, range, cache)
        }
    }

    pub fn export_csv(&self, workspace: &Path, revision: &Revision, path: &Path) -> Result<()> {
        crate::model::atomic_write_with(path, |file| {
            let mut writer = csv::Writer::from_writer(file);
            writer.write_record(&self.fields)?;
            for start in (0..self.count).step_by(4096) {
                check_cancelled()?;
                for row in self.read(workspace, revision, start..start.saturating_add(4096))? {
                    writer.write_record(row.into_iter().map(export_view_value))?;
                }
            }
            writer.flush()?;
            Ok(())
        })
    }
}

impl ViewIndex {
    /// The table as a Parquet file, with each column's type: numbers as
    /// floats, whole numbers as integers, text, true/false, datetimes as
    /// millisecond datetimes on the table's clock (without a time zone),
    /// and durations as millisecond durations. Written in row groups of
    /// 65,536 rows, so a large table is never held whole.
    pub fn export_parquet(&self, workspace: &Path, revision: &Revision, path: &Path) -> Result<()> {
        const GROUP: usize = 65_536;
        use polars::prelude::DataType;
        let types: Vec<DataType> = self
            .field_kinds
            .iter()
            .map(|kind| match kind {
                FieldKind::Timestamp => {
                    DataType::Datetime(polars::prelude::TimeUnit::Milliseconds, None)
                }
                FieldKind::Duration => DataType::Duration(polars::prelude::TimeUnit::Milliseconds),
                kind => columnar::dtype(*kind),
            })
            .collect();
        let frame = |rows: Rows| -> Result<DataFrame> {
            let columns = self
                .fields
                .iter()
                .zip(&self.field_kinds)
                .zip(&types)
                .enumerate()
                .map(|(index, ((name, kind), dtype))| {
                    let column =
                        columnar::from_values(rows.iter().map(|row| row[index].clone()), *kind);
                    Ok(column.cast(dtype)?.with_name(name.as_str().into()))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(DataFrame::new(columns)?)
        };
        crate::model::atomic_write_with(path, |file| {
            let first = frame(self.read(workspace, revision, 0..self.count.min(GROUP))?)?;
            let mut writer = polars::prelude::ParquetWriter::new(file)
                .with_row_group_size(Some(GROUP))
                .batched(first.schema())?;
            writer.write_batch(&first)?;
            for start in (GROUP..self.count).step_by(GROUP) {
                check_cancelled()?;
                let rows = self.read(workspace, revision, start..start.saturating_add(GROUP))?;
                writer.write_batch(&frame(rows)?)?;
            }
            writer.finish()?;
            Ok(())
        })
    }
}

/// A table cell as shown. Every column shows its values the same way, by
/// type; durations such as length and elapsed as `1d 02:15:00`.
pub fn display_view_cell(_field: &str, value: Value) -> String {
    display_view_value(value)
}

/// A cell as a CSV export writes it: as shown, except durations as `26:15:00`,
/// which pandas `to_timedelta` and spreadsheets read back.
pub fn export_view_value(value: Value) -> String {
    match value {
        Value::Duration(millis) => crate::duration::csv(millis),
        value => display_view_value(value),
    }
}

pub fn display_view_value(value: Value) -> String {
    match value {
        Value::Missing => String::new(),
        Value::Text(text) => text,
        Value::Timestamp(time) => time_label(time),
        Value::Record(record) => record.to_string(),
        Value::Number(number) => number.to_string(),
        Value::Bool(value) => value.to_string(),
        Value::Duration(millis) => crate::duration::display(millis),
    }
}

#[cfg(test)]
mod column_engine_tests {
    use super::*;

    #[test]
    fn columnar_masks_match_row_predicates_on_nulls_and_float_edges() -> Result<()> {
        use Condition::*;
        let values = [
            None,
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(f64::NEG_INFINITY),
            Some(-0.0),
            Some(0.0),
            Some(2.0),
        ];
        let numbers = Column::new("key".into(), values.as_slice());
        let zero = Value::Number(0.0);
        let conditions = [
            IsMissing,
            IsPresent,
            Eq(zero.clone()),
            Ne(zero.clone()),
            Lt(zero.clone()),
            Le(zero.clone()),
            Gt(zero.clone()),
            Ge(zero.clone()),
            Range {
                min: None,
                max: Some(zero.clone()),
                include_missing: true,
                time_only: false,
            },
            Range {
                min: Some(zero),
                max: None,
                include_missing: false,
                time_only: false,
            },
            Range {
                min: None,
                max: None,
                include_missing: true,
                time_only: false,
            },
        ];
        for condition in conditions {
            for predicate in [condition.clone(), Negated(Box::new(condition))] {
                let expected = values
                    .map(|v| predicate.matches(&v.map_or(Value::Missing, Value::Number), None));
                let actual = column_mask(&numbers, &predicate)?.unwrap();
                assert_eq!(
                    actual.into_no_null_iter().collect::<Vec<_>>(),
                    expected,
                    "{predicate:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn polars_numeric_ranks_match_the_stable_row_sort() {
        let values = [
            None,
            Some(0.),
            Some(f64::NAN),
            Some(-0.),
            Some(1.),
            None,
            Some(f64::NEG_INFINITY),
            Some(1.),
            Some(f64::NAN),
        ];
        let keys = Column::new("key".into(), values.as_slice());
        for descending in [false, true] {
            let mut expected: Vec<_> = (0..values.len()).collect();
            expected.sort_by(|&left, &right| {
                compare_view_keys(
                    &values[left].map_or(Value::Missing, Value::Number),
                    &values[right].map_or(Value::Missing, Value::Number),
                    descending,
                )
            });
            let ranks = keys.arg_sort(SortOptions {
                descending,
                nulls_last: true,
                maintain_order: true,
                ..Default::default()
            });
            assert_eq!(
                ranks
                    .into_no_null_iter()
                    .map(|row| row as usize)
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
}
