//! Compile edited views into row selections and expressions over the imported shards.
use super::matching;
use super::*;
use crate::linked::shared::Kept;
use crate::linked::{Brought, LinkCounts, Matcher, Times, UNMATCHED};
use crate::table_view::{ColumnCast, ColumnEdit, ColumnKind, OwnedFilter};
use anyhow::bail;
use expression::{Expression, Summary};
use polars::prelude::{DataType, IntoColumn};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Instant,
};
use window::WindowRule;

pub(super) fn column_kind(kind: ColumnKind) -> FieldKind {
    match kind {
        ColumnKind::Text => FieldKind::Text,
        ColumnKind::Number => FieldKind::Number,
        ColumnKind::Boolean => FieldKind::Boolean,
        ColumnKind::Duration => FieldKind::Duration,
        ColumnKind::Datetime => FieldKind::Timestamp,
    }
}

pub(super) fn edited_kind(
    columns: &DatasetColumns,
    settings: &TableSettings,
    name: &str,
) -> Result<FieldKind> {
    kind_after(columns, settings, settings.column_edits.len(), name)
}

/// The kind of column `name` after the first `steps` column edits.
fn kind_after(
    columns: &DatasetColumns,
    settings: &TableSettings,
    steps: usize,
    name: &str,
) -> Result<FieldKind> {
    for (index, edit) in settings.column_edits[..steps].iter().enumerate().rev() {
        match edit {
            ColumnEdit::Add { name: target, kind } | ColumnEdit::Calculate { target, kind, .. }
                if target == name =>
            {
                return Ok(column_kind(*kind));
            }
            ColumnEdit::Cast { target, to } if target == name => return Ok(to.kind()),
            ColumnEdit::Window {
                target,
                column,
                operation,
                ..
            } if target == name => {
                let input = kind_after(columns, settings, index, column)?;
                return window::output_kind(*operation, input);
            }
            ColumnEdit::Match {
                target,
                column,
                mode,
                ..
            } if target == name => {
                let input = kind_after(columns, settings, index, column)?;
                return match_kind(*mode, input);
            }
            ColumnEdit::Join { table, .. } => {
                if let Some(joined) = table.columns.iter().find(|joined| joined.name == name) {
                    return Ok(column_kind(joined.kind));
                }
            }
            ColumnEdit::Link { link } => {
                if let Some(column) = link.columns.iter().find(|column| column.name == name) {
                    return Ok(column_kind(column.kind));
                }
            }
            _ => {}
        }
    }
    match &settings.aggregate {
        Some(stage) => aggregation::field_kind(columns, stage, name),
        None => field_kind(columns, name),
    }
}

struct Predicate {
    index: usize,
    kind: FieldKind,
    condition: Condition,
    regex: Option<regex::Regex>,
    source_time: bool,
}

impl Predicate {
    fn new(index: usize, kind: FieldKind, field: &str, condition: &Condition) -> Result<Self> {
        let source_time =
            matches!(field, "start" | "end") && matches!(condition.base(), Condition::Range { .. });
        condition.validate(
            field,
            if source_time {
                FieldKind::Timestamp
            } else {
                kind
            },
        )?;
        let regex = match condition.base() {
            Condition::Regex(pattern) => Some(regex::Regex::new(pattern)?),
            _ => None,
        };
        Ok(Self {
            index,
            kind,
            condition: condition.clone(),
            regex,
            source_time,
        })
    }

    /// Whether the row matches. Datetimes are compared as shown on the
    /// table's clock, the clock the condition was written on.
    fn matches_on(&self, row: &[Value], clock: Option<&Clock>) -> bool {
        match (clock, &row[self.index]) {
            (Some(clock), Value::Timestamp(_)) => self.condition.matches(
                &clock.shown_at(self.index, row[self.index].clone()),
                self.regex.as_ref(),
            ),
            _ => self.matches(row),
        }
    }

    fn matches(&self, row: &[Value]) -> bool {
        let value = &row[self.index];
        if let (true, Value::Text(text)) = (self.source_time, value) {
            let value =
                crate::model::parse_time(text, None, 0).map_or(Value::Missing, Value::Timestamp);
            return self.condition.matches(&value, self.regex.as_ref());
        }
        self.condition.matches(value, self.regex.as_ref())
    }
}

enum Step {
    Filters(Vec<Predicate>),
    Map {
        target: usize,
        kind: FieldKind,
        groups: Vec<Vec<Predicate>>,
        when_true: Value,
        otherwise: Option<Value>,
    },
    Cast {
        target: usize,
        to: ColumnCast,
    },
    Calculate {
        target: usize,
        expression: Expression,
    },
    Lookup {
        target: usize,
        key: usize,
        kind: FieldKind,
        table: Arc<Lookup>,
        /// Which of the table's columns this target takes.
        column: usize,
    },
    Link {
        /// The columns brought in: their slots and types.
        targets: Vec<(usize, FieldKind)>,
        /// The columns matched by, in the order of the link's pairs.
        inputs: Vec<(usize, FieldKind)>,
        link: Box<crate::linked::DatasetLink>,
    },
    Match {
        target: usize,
        column: usize,
        time: usize,
        /// Readings only from sources with the row's value of this column.
        same: Option<usize>,
        /// Readings only from sources whose column has this value.
        from: Option<(usize, Value)>,
        mode: crate::table_view::MatchMode,
        tolerance_ms: i64,
        kind: FieldKind,
    },
    Window {
        target: usize,
        column: usize,
        time: usize,
        /// The columns that split rows into timelines after an aggregation;
        /// before one, each source is a timeline.
        groups: Vec<usize>,
        rule: WindowRule,
        kind: FieldKind,
    },
}

struct Plan {
    input: Vec<String>,
    width: usize,
    steps: Vec<Step>,
    fields: Vec<usize>,
    sort: Option<(usize, bool)>,
}

impl Plan {
    fn new(
        columns: &DatasetColumns,
        settings: &TableSettings,
        displayed: &[String],
    ) -> Result<Self> {
        let mut known = BTreeMap::<String, FieldKind>::new();
        let mut required = BTreeSet::new();
        // Column expressions are parsed with an indexed resolver below. Record raw columns on
        // demand there, so hidden columns that are unrelated to any edit stay on disk.
        use std::cell::RefCell;
        #[derive(Default)]
        struct Slots {
            raw: Vec<String>,
            indices: BTreeMap<String, usize>,
        }
        if let Some(stage) = &settings.aggregate {
            known.extend(aggregation::schema(columns, stage)?);
        } else {
            let raw_candidates = columns
                .schema
                .fields
                .iter()
                .map(|field| field.name.as_str())
                .chain([
                    "timestamp",
                    "timestamp_utc",
                    "source",
                    "source_record",
                    "length",
                    crate::model::ELAPSED,
                    IDENTIFIER,
                ]);
            for name in raw_candidates {
                if let Ok(kind) = field_kind(columns, name) {
                    known.insert(name.into(), kind);
                }
            }
        }
        for name in displayed {
            required.insert(name.clone());
        }
        if let Some(sort) = &settings.sort {
            required.insert(sort.field.clone());
        }

        // Derived slots grow from the end of the raw column list. Raw slots are assigned on
        // demand; assigning their indices uses the full raw schema, while projection reads
        // only the columns used by the resulting plan.
        let raw_names: Vec<_> = known.keys().cloned().collect();
        let raw_count = raw_names.len();
        let raw_index: BTreeMap<_, _> = raw_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        let used = RefCell::new(required);
        let mut slots = Slots {
            raw: raw_names,
            indices: raw_index,
        };
        let mut steps = Vec::new();
        for stage in 0..=settings.column_edits.len() {
            let resolve = |name: &str| -> Result<(usize, FieldKind)> {
                let kind = *known
                    .get(name)
                    .with_context(|| format!("Unknown column {name:?} at this history step"))?;
                used.borrow_mut().insert(name.into());
                Ok((slots.indices[name], kind))
            };
            let filters = settings
                .filters
                .iter()
                .enumerate()
                .filter(|(index, _)| settings.filter_stage(*index) == stage)
                .map(|(_, OwnedFilter { field, condition })| {
                    let (index, kind) = resolve(field)?;
                    Predicate::new(index, kind, field, condition)
                })
                .collect::<Result<Vec<_>>>()?;
            if !filters.is_empty() {
                steps.push(Step::Filters(filters));
            }
            let Some(edit) = settings.column_edits.get(stage) else {
                break;
            };
            let name = edit.target();
            let written = match edit {
                // These write the columns they bring in, not those they
                // match by.
                ColumnEdit::Join { .. } | ColumnEdit::Link { .. } => edit.added_columns(),
                _ => vec![name],
            };
            for name in written {
                ensure!(
                    name.trim() == name && !name.is_empty(),
                    "Enter a nonempty column name"
                );
                ensure!(
                    !crate::model::is_reserved_metadata_name(name),
                    "Column {name:?} is reserved"
                );
            }
            match edit {
                ColumnEdit::Map {
                    rules,
                    when_true,
                    otherwise,
                    ..
                } => {
                    let (target, kind) = resolve(name)?;
                    ensure!(!rules.is_empty(), "Add at least one mapping condition");
                    for value in std::iter::once(when_true).chain(otherwise) {
                        ensure!(
                            *value == Value::Missing || kind.accepts(value),
                            "Mapping value has the wrong type for {name:?}"
                        );
                    }
                    let mut groups = vec![Vec::new()];
                    for rule in rules {
                        if rule.or && !groups.last().unwrap().is_empty() {
                            groups.push(Vec::new());
                        }
                        let (index, kind) = resolve(&rule.field)?;
                        groups.last_mut().unwrap().push(Predicate::new(
                            index,
                            kind,
                            &rule.field,
                            &rule.condition,
                        )?);
                    }
                    steps.push(Step::Map {
                        target,
                        kind,
                        groups,
                        when_true: when_true.clone(),
                        otherwise: otherwise.clone(),
                    });
                }
                ColumnEdit::Add { kind, .. } => {
                    ensure!(!known.contains_key(name), "Column {name:?} already exists");
                    slots.indices.insert(name.into(), slots.indices.len());
                    known.insert(name.into(), column_kind(*kind));
                }
                ColumnEdit::Cast { to, .. } => {
                    let (target, kind) = resolve(name)?;
                    ensure!(
                        ColumnCast::for_source(kind).contains(to),
                        "Column {name:?} cannot be cast to {}",
                        to.label()
                    );
                    known.insert(name.into(), to.kind());
                    steps.push(Step::Cast { target, to: *to });
                }
                ColumnEdit::Calculate {
                    expression, kind, ..
                } => {
                    let expression = Expression::parse(expression, resolve)?;
                    let mut inferred = expression.expr.kind()?;
                    if inferred == FieldKind::Record {
                        inferred = FieldKind::Number;
                    }
                    let kind = column_kind(*kind);
                    // A saved step may predate elapsed being a duration.
                    ensure!(
                        !(kind == FieldKind::Number && inferred == FieldKind::Duration),
                        "This calculation now gives a duration, because it uses one, such as \
                         elapsed. For a number, divide by a unit: elapsed / hours(1) gives hours, \
                         elapsed / minutes(1) minutes"
                    );
                    ensure!(
                        inferred == kind,
                        "The expression result must match the output type"
                    );
                    if let Some(previous) = known.get(name) {
                        ensure!(
                            *previous == kind,
                            "Calculated values must preserve the existing column type"
                        );
                    } else {
                        slots.indices.insert(name.into(), slots.indices.len());
                        known.insert(name.into(), kind);
                    }
                    steps.push(Step::Calculate {
                        target: slots.indices[name],
                        expression,
                    });
                }
                ColumnEdit::Match {
                    column,
                    mode,
                    tolerance_ms,
                    time,
                    same,
                    from,
                    ..
                } => {
                    ensure!(
                        settings.aggregate.is_none(),
                        "Match readings before an aggregation, on each reading; aggregate \
                         afterwards to compare windows"
                    );
                    ensure!(!known.contains_key(name), "Column {name:?} already exists");
                    let (column, input) = resolve(column)?;
                    let kind = match_kind(*mode, input)?;
                    let (time_slot, time_kind) = resolve(time)?;
                    ensure!(
                        time_kind == FieldKind::Timestamp,
                        "Match by a datetime column; {time:?} is not one"
                    );
                    ensure!(
                        *tolerance_ms > 0,
                        "Enter how far from each row's time a reading may be"
                    );
                    let same = same
                        .as_deref()
                        .map(|same| resolve(same).map(|(slot, _)| slot))
                        .transpose()?;
                    let from = from
                        .as_ref()
                        .map(|from| -> Result<(usize, Value)> {
                            let (slot, kind) = resolve(&from.column)?;
                            let value = match kind {
                                FieldKind::Text => Value::Text(from.value.trim().to_owned()),
                                kind => {
                                    parse_table_literal(kind, &from.value).with_context(|| {
                                        format!(
                                            "Read {:?} as a value of {}",
                                            from.value, from.column
                                        )
                                    })?
                                }
                            };
                            Ok((slot, value))
                        })
                        .transpose()?;
                    slots.indices.insert(name.into(), slots.indices.len());
                    known.insert(name.into(), kind);
                    steps.push(Step::Match {
                        target: slots.indices[name],
                        column,
                        time: time_slot,
                        same,
                        from,
                        mode: *mode,
                        tolerance_ms: *tolerance_ms,
                        kind,
                    });
                }
                ColumnEdit::Link { link } => {
                    link.check()?;
                    let inputs = link
                        .inputs()
                        .iter()
                        .map(|name| resolve(name))
                        .collect::<Result<Vec<_>>>()?;
                    let mut targets = Vec::new();
                    for column in &link.columns {
                        let name = column.name.as_str();
                        ensure!(
                            !known.contains_key(name),
                            "The view already has a column {name:?}; bring the linked one in \
                             under another name"
                        );
                        let kind = column_kind(column.kind);
                        slots.indices.insert(name.into(), slots.indices.len());
                        known.insert(name.into(), kind);
                        targets.push((slots.indices[name], kind));
                    }
                    steps.push(Step::Link {
                        targets,
                        inputs,
                        link: link.clone(),
                    });
                }
                ColumnEdit::Join { key, table } => {
                    let (key, key_kind) = resolve(key)?;
                    let lookup = Arc::new(Lookup::new(table, key_kind)?);
                    for (column, joined) in table.columns.iter().enumerate() {
                        let name = joined.name.as_str();
                        ensure!(
                            !known.contains_key(name),
                            "The table's column {name:?} is already in the view; leave it out \
                             or rename it in the file"
                        );
                        let kind = column_kind(joined.kind);
                        slots.indices.insert(name.into(), slots.indices.len());
                        known.insert(name.into(), kind);
                        steps.push(Step::Lookup {
                            target: slots.indices[name],
                            key,
                            kind,
                            table: Arc::clone(&lookup),
                            column,
                        });
                    }
                }
                ColumnEdit::Window {
                    column,
                    operation,
                    time,
                    span_ms,
                    centred,
                    readings,
                    ..
                } => {
                    ensure!(!known.contains_key(name), "Column {name:?} already exists");
                    let (column, input) = resolve(column)?;
                    let (time_slot, time_kind) = resolve(time)?;
                    ensure!(
                        time_kind == FieldKind::Timestamp,
                        "Put rows in time order by a datetime column; {time:?} is not one"
                    );
                    let kind = window::output_kind(*operation, input)?;
                    ensure!(*span_ms >= 0, "Lengths of time cannot be negative");
                    ensure!(
                        !operation.is_running() || *span_ms > 0,
                        "Enter how long the window is"
                    );
                    ensure!(
                        *readings > 0,
                        "Enter how many readings back or ahead, one or more"
                    );
                    let groups = match &settings.aggregate {
                        Some(stage) => stage
                            .specification
                            .group_by
                            .iter()
                            .map(|group| resolve(group).map(|(slot, _)| slot))
                            .collect::<Result<_>>()?,
                        None => Vec::new(),
                    };
                    slots.indices.insert(name.into(), slots.indices.len());
                    known.insert(name.into(), kind);
                    steps.push(Step::Window {
                        target: slots.indices[name],
                        column,
                        time: time_slot,
                        groups,
                        rule: WindowRule {
                            operation: *operation,
                            span_ms: *span_ms,
                            centred: *centred,
                            readings: *readings,
                        },
                        kind,
                    });
                }
            }
        }
        let lookup = |name: &str| {
            slots
                .indices
                .get(name)
                .copied()
                .with_context(|| format!("Unknown column {name:?}"))
        };
        let fields = displayed
            .iter()
            .map(|name| lookup(name))
            .collect::<Result<Vec<_>>>()?;
        let sort = settings
            .sort
            .as_ref()
            .map(|sort| Ok::<_, anyhow::Error>((lookup(&sort.field)?, sort.descending)))
            .transpose()?;
        // Compact raw slots before execution and remap the plan in one pass.
        let keep = used.into_inner();
        let mut remap = vec![usize::MAX; slots.indices.len()];
        let mut input = Vec::new();
        for (index, name) in slots.raw.drain(..).enumerate() {
            if keep.contains(&name) {
                remap[index] = input.len();
                input.push(name);
            }
        }
        let mut width = input.len();
        for slot in remap.iter_mut().take(slots.indices.len()).skip(raw_count) {
            *slot = width;
            width += 1;
        }
        for step in &mut steps {
            match step {
                Step::Filters(filters) => {
                    for predicate in filters {
                        predicate.index = remap[predicate.index];
                    }
                }
                Step::Map { target, groups, .. } => {
                    *target = remap[*target];
                    for predicate in groups.iter_mut().flatten() {
                        predicate.index = remap[predicate.index];
                    }
                }
                Step::Cast { target, .. } => *target = remap[*target],
                Step::Calculate { target, expression } => {
                    *target = remap[*target];
                    expression.expr.remap(&remap);
                    for (_, expr) in &mut expression.reductions {
                        expr.remap(&remap);
                    }
                }
                Step::Window {
                    target,
                    column,
                    time,
                    groups,
                    ..
                } => {
                    for slot in [target, column, time].into_iter().chain(groups) {
                        *slot = remap[*slot];
                    }
                }
                Step::Link {
                    targets, inputs, ..
                } => {
                    for (slot, _) in targets.iter_mut().chain(inputs) {
                        *slot = remap[*slot];
                    }
                }
                Step::Lookup { target, key, .. } => {
                    *target = remap[*target];
                    *key = remap[*key];
                }
                Step::Match {
                    target,
                    column,
                    time,
                    same,
                    from,
                    ..
                } => {
                    for slot in [target, column, time]
                        .into_iter()
                        .chain(same.as_mut())
                        .chain(from.as_mut().map(|(slot, _)| slot))
                    {
                        *slot = remap[*slot];
                    }
                }
            }
        }
        Ok(Self {
            input,
            width,
            steps,
            fields: fields.into_iter().map(|index| remap[index]).collect(),
            sort: sort.map(|(index, descending)| (remap[index], descending)),
        })
    }
}

pub(super) fn validate(
    columns: &DatasetColumns,
    settings: &TableSettings,
    fields: &[String],
) -> Result<()> {
    Plan::new(columns, settings, fields)?;
    Ok(())
}

/// Apply the edits after an aggregation using the same type checks and transforms
/// as edits on imported shards.
pub(super) struct AggregateEdits {
    plan: Plan,
    slots: Vec<usize>,
    passthrough: bool,
}

impl AggregateEdits {
    pub fn new(
        columns: &DatasetColumns,
        settings: &TableSettings,
        output: &[String],
    ) -> Result<Self> {
        let plan = Plan::new(columns, settings, output)?;
        let fields: Vec<_> = settings
            .aggregate
            .as_ref()
            .context("Missing aggregation")?
            .specification
            .output_names()
            .collect();
        let passthrough = plan.steps.is_empty() && plan.sort.is_none() && fields == output;
        let slots = plan
            .input
            .iter()
            .map(|name| {
                fields
                    .iter()
                    .position(|field| field == name)
                    .with_context(|| format!("Unknown aggregate field {name:?}"))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            plan,
            slots,
            passthrough,
        })
    }

    /// Apply the edits after an aggregation. Rows are shared with the
    /// aggregation cache, so they pass through unchanged when there is
    /// nothing to do, and otherwise only the needed values are copied.
    pub fn apply(
        self,
        rows: Arc<Rows>,
        workspace: &Path,
        settings: &TableSettings,
    ) -> Result<(Arc<Rows>, Vec<LinkCounts>)> {
        let mut links = Vec::new();
        if self.passthrough {
            return Ok((rows, links));
        }
        let Plan {
            width,
            steps,
            fields,
            sort,
            ..
        } = self.plan;
        let mut output = Vec::with_capacity(rows.len());
        for (index, row) in rows.iter().enumerate() {
            if index % 1024 == 0 {
                check_cancelled()?;
            }
            let mut slots = vec![Value::Missing; width];
            for (target, &source) in self.slots.iter().enumerate() {
                slots[target] = row[source].clone();
            }
            output.push(slots);
        }
        for step in steps {
            check_cancelled()?;
            let transform = match step {
                Step::Filters(filters) => {
                    let mut kept = Vec::new();
                    for (index, row) in output.into_iter().enumerate() {
                        if index % 1024 == 0 {
                            check_cancelled()?;
                        }
                        if filters.iter().all(|predicate| predicate.matches(&row)) {
                            kept.push(row);
                        }
                    }
                    output = kept;
                    continue;
                }
                Step::Map {
                    target,
                    kind,
                    groups,
                    when_true,
                    otherwise,
                } => Transform::Map {
                    target,
                    kind,
                    groups,
                    when_true,
                    otherwise,
                },
                Step::Cast { target, to } => Transform::Cast { target, to },
                Step::Lookup {
                    target,
                    key,
                    kind,
                    table,
                    column,
                } => Transform::Lookup {
                    target,
                    key,
                    kind,
                    table,
                    column,
                },
                Step::Match { .. } => bail!("Match readings before an aggregation"),
                Step::Link {
                    targets,
                    inputs,
                    link,
                } => {
                    let kinds: Vec<_> = inputs.iter().map(|&(_, kind)| kind).collect();
                    let times = Times::Shown(settings.time_basis);
                    let mut matcher = Matcher::new(
                        workspace,
                        &link,
                        &kinds,
                        times,
                        settings.time_basis,
                        settings.rows_kept(),
                    )?;
                    let mut found = Vec::with_capacity(output.len());
                    // Where each row's matches end.
                    let mut ends = Vec::with_capacity(output.len());
                    let mut values = Vec::new();
                    for row in &output {
                        values.clear();
                        values.extend(inputs.iter().map(|&(slot, _)| row[slot].clone()));
                        matcher.find(&values, &mut found)?;
                        ends.push(found.len());
                    }
                    let (brought, counts) = matcher.finish()?;
                    links.push(counts);
                    let mut made = Vec::with_capacity(found.len());
                    let mut start = 0;
                    for (row, end) in output.into_iter().zip(ends) {
                        for &at in &found[start..end] {
                            let mut row = row.clone();
                            for (&(slot, _), column) in targets.iter().zip(&brought.columns) {
                                row[slot] =
                                    column.get(at as usize).cloned().unwrap_or(Value::Missing);
                            }
                            made.push(row);
                        }
                        start = end;
                    }
                    output = made;
                    continue;
                }
                Step::Calculate { target, expression } => {
                    let kinds = expression.slot_kinds();
                    let columns_for = |batch: &[Vec<Value>]| {
                        let mut slots =
                            vec![columnar::constant(&Value::Missing, batch.len()); width];
                        for (&slot, &kind) in &kinds {
                            slots[slot] = columnar::from_values(
                                batch.iter().map(|row| row[slot].clone()),
                                kind,
                            );
                        }
                        slots
                    };
                    let mut summaries: Vec<_> = expression
                        .reductions
                        .iter()
                        .map(|(op, _)| Summary::new(*op))
                        .collect();
                    if !summaries.is_empty() {
                        for batch in output.chunks(4096) {
                            check_cancelled()?;
                            let columns = columns_for(batch);
                            for ((_, expr), summary) in
                                expression.reductions.iter().zip(&mut summaries)
                            {
                                summary.update_column(&expr.eval_columns(
                                    &columns,
                                    &[],
                                    batch.len(),
                                    None,
                                )?)?;
                            }
                        }
                    }
                    let scalars: Vec<_> = summaries.into_iter().map(Summary::finish).collect();
                    for batch in output.chunks_mut(4096) {
                        check_cancelled()?;
                        let column = expression.expr.eval_columns(
                            &columns_for(batch),
                            &scalars,
                            batch.len(),
                            // Datetimes are already as shown.
                            None,
                        )?;
                        let kind = expression.expr.kind()?;
                        for (index, row) in batch.iter_mut().enumerate() {
                            row[target] = match columnar::value(&column, index, kind)? {
                                Value::Record(integer) => Value::Number(integer as f64),
                                value => value,
                            };
                        }
                    }
                    continue;
                }
                Step::Window {
                    target,
                    column,
                    time,
                    groups,
                    rule,
                    kind,
                } => {
                    let mut timelines = BTreeMap::<Vec<Value>, Vec<usize>>::new();
                    for (index, row) in output.iter().enumerate() {
                        let group = groups.iter().map(|&slot| row[slot].clone()).collect();
                        timelines.entry(group).or_default().push(index);
                    }
                    for rows in timelines.values() {
                        check_cancelled()?;
                        let times: Vec<_> = rows
                            .iter()
                            .map(|&row| instant(&output[row][time]))
                            .collect();
                        let readings: Vec<_> = rows
                            .iter()
                            .map(|&row| window::reading(rule.operation, &output[row][column]))
                            .collect();
                        let results = window::compute(&rule, &times, &readings);
                        for (&row, result) in rows.iter().zip(results) {
                            output[row][target] = window::value(result, kind);
                        }
                    }
                    continue;
                }
            };
            for chunk in output.chunks_mut(1024) {
                check_cancelled()?;
                for row in chunk {
                    // Rows after an aggregation mix sources: datetimes stay on the clock shown.
                    transform.apply(row, None);
                }
            }
        }
        if let Some((key, descending)) = sort {
            check_cancelled()?;
            output.sort_by(|a, b| compare_view_keys(&a[key], &b[key], descending));
        }
        let mut projected = Vec::with_capacity(output.len());
        for (index, row) in output.into_iter().enumerate() {
            if index % 1024 == 0 {
                check_cancelled()?;
            }
            projected.push(fields.iter().map(|&slot| row[slot].clone()).collect());
        }
        Ok((Arc::new(projected), links))
    }
}

enum Transform {
    Map {
        target: usize,
        kind: FieldKind,
        groups: Vec<Vec<Predicate>>,
        when_true: Value,
        otherwise: Option<Value>,
    },
    Cast {
        target: usize,
        to: ColumnCast,
    },
    Calculate {
        target: usize,
        expression: expression::Expr,
        scalars: Vec<Value>,
    },
    Lookup {
        target: usize,
        key: usize,
        kind: FieldKind,
        table: Arc<Lookup>,
        column: usize,
    },
    /// Values worked out along each source's timeline when the table was
    /// prepared, by shard and row.
    Window {
        target: usize,
        kind: FieldKind,
        values: HashMap<ShardKey, Arc<Vec<f64>>>,
    },
    /// Values brought in from another dataset, whose match for each row was
    /// found when the table was prepared.
    Linked {
        target: usize,
        kind: FieldKind,
        /// Which of the columns brought in.
        column: usize,
        brought: Arc<Brought>,
        /// Each row's match, by shard and row.
        found: FoundRows,
    },
}

/// What a transform worked out for a shard's rows beforehand.
enum Found {
    Nothing,
    Window(Arc<Vec<f64>>),
    Linked(FoundRows, ShardKey),
}

impl Found {
    /// The value `transform` gives the shard's row `physical`.
    fn value(&self, transform: &Transform, physical: usize, clock: Option<&Clock>) -> Value {
        match (self, transform) {
            (Self::Window(values), Transform::Window { kind, .. }) => values
                .get(physical)
                .map_or(Value::Missing, |&value| window::value(value, *kind)),
            (
                Self::Linked(found, shard),
                Transform::Linked {
                    column, brought, ..
                },
            ) => {
                let value = found
                    .get(shard)
                    .and_then(|rows| brought.columns[*column].get(*rows.get(physical)? as usize));
                match (value, clock) {
                    // Clock times brought in are read on this source's clock.
                    (Some(value), Some(clock)) if brought.shown => clock.instant(value),
                    (Some(value), _) => value.clone(),
                    (None, _) => Value::Missing,
                }
            }
            _ => Value::Missing,
        }
    }
}

/// A joined table, ready to look rows up: its keys read as the view's key
/// column reads them, and its columns' values by type.
pub(super) struct Lookup {
    rows: BTreeMap<Value, usize>,
    /// By column, then row.
    values: Vec<Vec<Joined>>,
}

/// A value brought in from a table. A datetime written without an offset
/// is a clock time, read on the table's clock; one with an offset is an
/// instant.
#[derive(Clone)]
struct Joined {
    value: Value,
    instant: bool,
}

impl Lookup {
    pub(super) fn new(table: &crate::table_view::JoinTable, key: FieldKind) -> Result<Self> {
        ensure!(
            matches!(
                key,
                FieldKind::Text
                    | FieldKind::Number
                    | FieldKind::Record
                    | FieldKind::Boolean
                    | FieldKind::Timestamp
                    | FieldKind::Duration
            ),
            "This column cannot be matched with a table's key"
        );
        let mut rows = BTreeMap::new();
        for (index, row) in table.rows.iter().enumerate() {
            let written = row.first().map_or("", |key| key.trim());
            let value = match key {
                FieldKind::Text => Value::Text(written.to_owned()),
                // Whole numbers match numbers written either way.
                FieldKind::Number | FieldKind::Record => {
                    let number: f64 = written
                        .parse()
                        .ok()
                        .filter(|n: &f64| n.is_finite())
                        .with_context(|| {
                            format!(
                                "The table's key {written:?} is not a number, but the view's key \
                             column holds numbers"
                            )
                        })?;
                    if key == FieldKind::Record {
                        ensure!(
                            number.fract() == 0.0,
                            "The table's key {written:?} is not a whole number"
                        );
                        Value::Record(number as i64)
                    } else {
                        Value::Number(number)
                    }
                }
                FieldKind::Timestamp => Value::Timestamp(match crate::model::parse_metadata_time(
                    written,
                )
                .with_context(|| format!("Read the table's key {written:?}"))?
                {
                    crate::model::MetadataTime::Wall(time)
                    | crate::model::MetadataTime::Utc(time) => time,
                }),
                kind => parse_table_literal(kind, written)
                    .with_context(|| format!("Read the table's key {written:?}"))?,
            };
            ensure!(
                rows.insert(value, index).is_none(),
                "The table's key {written:?} matches the same rows as another key"
            );
        }
        let values = table
            .columns
            .iter()
            .enumerate()
            .map(|(column, joined)| {
                let kind = column_kind(joined.kind);
                table
                    .rows
                    .iter()
                    .map(|row| {
                        let written = row.get(column + 1).map_or("", |value| value.trim());
                        let context =
                            || format!("Read {written:?} in the table's column {:?}", joined.name);
                        Ok(match kind {
                            _ if written.is_empty() => Joined {
                                value: Value::Missing,
                                instant: false,
                            },
                            FieldKind::Timestamp => {
                                match crate::model::parse_metadata_time(written)
                                    .with_context(context)?
                                {
                                    crate::model::MetadataTime::Wall(time) => Joined {
                                        value: Value::Timestamp(time),
                                        instant: false,
                                    },
                                    crate::model::MetadataTime::Utc(time) => Joined {
                                        value: Value::Timestamp(time),
                                        instant: true,
                                    },
                                }
                            }
                            kind => Joined {
                                value: parse_table_literal(kind, written).with_context(context)?,
                                instant: false,
                            },
                        })
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .collect::<Result<_>>()?;
        Ok(Self { rows, values })
    }

    /// The table's keys, as the view's key column reads them, with their
    /// rows.
    pub(super) fn keys(&self) -> impl Iterator<Item = (&Value, usize)> {
        self.rows.iter().map(|(key, &row)| (key, row))
    }

    /// Whether a value of the view's key column matches a row.
    pub(super) fn matches(&self, key: &Value) -> bool {
        !matches!(key, Value::Missing)
            && match key {
                Value::Text(text) => self.rows.contains_key(&Value::Text(text.trim().to_owned())),
                key => self.rows.contains_key(key),
            }
    }

    /// The value of `column` in the row matching `key`, or a blank.
    fn get(&self, key: &Value, column: usize) -> &Joined {
        const MISSING: Joined = Joined {
            value: Value::Missing,
            instant: false,
        };
        let found = match key {
            Value::Text(text) if text.trim().len() != text.len() => {
                self.rows.get(&Value::Text(text.trim().to_owned()))
            }
            Value::Missing => None,
            key => self.rows.get(key),
        };
        found.map_or(&MISSING, |&row| &self.values[column][row])
    }
}

/// The kind of the values a match step gives from a column of kind `input`.
fn match_kind(mode: crate::table_view::MatchMode, input: FieldKind) -> Result<FieldKind> {
    use crate::table_view::MatchMode;
    Ok(match (mode, input) {
        (_, FieldKind::Number | FieldKind::Record) => FieldKind::Number,
        (_, FieldKind::Duration) => FieldKind::Duration,
        (MatchMode::Nearest, FieldKind::Timestamp | FieldKind::Boolean) => input,
        (MatchMode::Nearest, _) => {
            bail!("Match readings of numbers, durations, datetimes or true/false values")
        }
        (MatchMode::Mean, _) => bail!("A mean of readings needs a column of numbers or durations"),
    })
}

/// A source's shard: its key and the shard's file.
type ShardKey = (String, String);
/// For each shard, the row of a linked dataset that each of its rows takes.
type FoundRows = Arc<HashMap<ShardKey, Vec<u32>>>;

fn shard_key(source: &Source, shard: &crate::model::Shard) -> ShardKey {
    (source.key.clone(), shard.file.clone())
}

/// A datetime as an instant in milliseconds, or None.
fn instant(value: &Value) -> Option<i64> {
    match *value {
        Value::Timestamp(millis) => Some(millis),
        _ => None,
    }
}

impl Transform {
    /// The kind of the values this transform writes.
    fn output_kind(&self) -> FieldKind {
        match self {
            Self::Map { kind, .. } => *kind,
            Self::Cast { to, .. } => to.kind(),
            Self::Calculate { expression, .. } => match expression.kind() {
                Ok(FieldKind::Record) | Err(_) => FieldKind::Number,
                Ok(kind) => kind,
            },
            Self::Window { kind, .. } | Self::Lookup { kind, .. } | Self::Linked { kind, .. } => {
                *kind
            }
        }
    }

    fn target(&self) -> usize {
        match self {
            Self::Map { target, .. }
            | Self::Cast { target, .. }
            | Self::Calculate { target, .. }
            | Self::Window { target, .. }
            | Self::Linked { target, .. }
            | Self::Lookup { target, .. } => *target,
        }
    }

    fn dependencies(&self, needed: &mut BTreeSet<usize>) {
        match self {
            Self::Map {
                target,
                groups,
                otherwise,
                ..
            } => {
                if otherwise.is_none() {
                    needed.insert(*target);
                }
                needed.extend(groups.iter().flatten().map(|predicate| predicate.index));
            }
            Self::Cast { target, .. } => {
                needed.insert(*target);
            }
            Self::Calculate { expression, .. } => expression.slots(needed),
            // Worked out already: it reads nothing more.
            Self::Window { .. } | Self::Linked { .. } => {}
            Self::Lookup { key, .. } => {
                needed.insert(*key);
            }
        }
    }

    fn apply(&self, row: &mut [Value], clock: Option<&Clock>) {
        match self {
            Self::Map {
                target,
                groups,
                when_true,
                otherwise,
                ..
            } => {
                // Datetime values written on the table's clock become instants.
                let instant =
                    |value: &Value| clock.map_or_else(|| value.clone(), |c| c.instant(value));
                if groups.iter().any(|group| {
                    group
                        .iter()
                        .all(|predicate| predicate.matches_on(row, clock))
                }) {
                    row[*target] = instant(when_true);
                } else if let Some(value) = otherwise {
                    row[*target] = instant(value);
                }
            }
            Self::Cast { target, to } => {
                row[*target] = cast_value(to, &row[*target], clock);
            }
            Self::Calculate {
                target,
                expression,
                scalars,
            } => {
                // Datetimes are instants here, so durations are real time.
                row[*target] = match expression.eval(row, scalars, clock) {
                    Value::Record(integer) => Value::Number(integer as f64),
                    value => value,
                };
            }
            // Read by row position instead: see `Evaluation::for_each`.
            Self::Window { .. } | Self::Linked { .. } => {}
            Self::Lookup {
                target,
                key,
                table,
                column,
                ..
            } => {
                // Keys compare as shown, on the table's clock; datetimes
                // brought in are written on it, so they become instants.
                let shown = match (clock, &row[*key]) {
                    (Some(clock), value @ Value::Timestamp(_)) => {
                        clock.shown_at(*key, value.clone())
                    }
                    (_, value) => value.clone(),
                };
                let joined = table.get(&shown, *column);
                row[*target] = match clock {
                    Some(clock) if !joined.instant => clock.instant(&joined.value),
                    _ => joined.value.clone(),
                };
            }
        }
    }
}

/// Source-local time for one source's rows. While a source's rows are
/// evaluated, every datetime is an instant (milliseconds since 1970 UTC):
/// inputs are read in UTC, and calculations, casts and mappings work on
/// instants. Values are shown on the source's clock only when they leave
/// the evaluation, and conditions compare datetimes as shown. The
/// `timestamp_utc` column is always shown and compared in UTC.
#[derive(Clone, Copy)]
pub(crate) struct Clock {
    zone: crate::model::SourceTimeZone,
    /// The slot of `timestamp_utc`, if the evaluation reads it.
    utc_slot: Option<usize>,
}

impl Clock {
    /// The clock of `zone`, for rows whose `utc_slot` holds a
    /// `timestamp_utc`.
    pub(crate) fn new(zone: crate::model::SourceTimeZone, utc_slot: Option<usize>) -> Self {
        Self { zone, utc_slot }
    }

    pub(crate) fn zone(&self) -> crate::model::SourceTimeZone {
        self.zone
    }

    /// A datetime written on this clock, as an instant. A clock time the
    /// source skipped or repeated names no single instant, so it is missing.
    /// (`timestamp_utc` is reserved, so nothing writes to it.)
    fn instant(&self, value: &Value) -> Value {
        match *value {
            Value::Timestamp(wall) => self
                .zone
                .exact_utc_from_wall(wall)
                .map_or(Value::Missing, Value::Timestamp),
            ref value => value.clone(),
        }
    }

    /// A value of `slot` as shown: on this clock, or in UTC for
    /// `timestamp_utc`.
    pub(super) fn shown_at(&self, slot: usize, value: Value) -> Value {
        if self.utc_slot == Some(slot) {
            value
        } else {
            self.shown(value)
        }
    }

    pub(super) fn shown(&self, value: Value) -> Value {
        match value {
            Value::Timestamp(utc) => Value::Timestamp(self.zone.wall_time(utc)),
            value => value,
        }
    }

    fn shown_column(&self, column: &Column) -> Result<Column> {
        Ok(column
            .cast(&DataType::Int64)?
            .i64()?
            .into_iter()
            .map(|utc| Some(self.zone.wall_time(utc?)))
            .collect::<polars::prelude::Int64Chunked>()
            .into_column())
    }
}

/// Cast a value. With a clock (a source-local table), datetimes are
/// instants: text without an offset is read on the source's clock, and a
/// clock time that was skipped or repeated there is missing, since it names
/// no single instant. Without one, text without an offset is UTC.
fn cast_value(to: &ColumnCast, value: &Value, clock: Option<&Clock>) -> Value {
    match (to, value) {
        (ColumnCast::Text, Value::Number(number)) => Value::Text(number.to_string()),
        // Durations and numbers of hours.
        (ColumnCast::Number, Value::Duration(millis)) => {
            Value::Number(crate::duration::hours(*millis))
        }
        (ColumnCast::Datetime, Value::Text(text)) => {
            match crate::model::parse_metadata_time(text) {
                Ok(crate::model::MetadataTime::Wall(wall)) => match clock {
                    Some(clock) => clock
                        .zone
                        .exact_utc_from_wall(wall)
                        .map_or(Value::Missing, Value::Timestamp),
                    None => Value::Timestamp(wall),
                },
                Ok(crate::model::MetadataTime::Utc(time)) => Value::Timestamp(time),
                Err(_) => Value::Missing,
            }
        }
        (ColumnCast::Duration, Value::Number(hours)) => {
            crate::duration::from_units(*hours, crate::duration::HOUR_MS)
                .map_or(Value::Missing, Value::Duration)
        }
        (ColumnCast::Number, Value::Text(text)) => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite())
            .map_or(Value::Missing, Value::Number),
        (ColumnCast::Number, Value::Bool(value)) => Value::Number(f64::from(u8::from(*value))),
        (ColumnCast::Text, Value::Bool(value)) => Value::Text(value.to_string()),
        (ColumnCast::Text, Value::Duration(millis)) => {
            Value::Text(crate::duration::display(*millis))
        }
        (ColumnCast::Duration, Value::Text(text)) => {
            crate::duration::parse(text).map_or(Value::Missing, Value::Duration)
        }
        (ColumnCast::Boolean, Value::Text(text)) => {
            crate::dataset::parse_bool(text).map_or(Value::Missing, Value::Bool)
        }
        (ColumnCast::Boolean, Value::Number(number)) => Value::Bool(*number != 0.0),
        _ => Value::Missing,
    }
}

/// A narrow projection for a single computation (visible cells, a filter, a sort key,
/// or a whole-column statistic). Work backwards to keep only the transforms it needs.
/// What evaluating one source's rows needs besides the rows.
struct SourceContext {
    kinds: Vec<FieldKind>,
    clock: Option<Clock>,
    /// For each transform, what was worked out for this shard beforehand.
    found: Vec<Found>,
}

struct Evaluation<'a> {
    time_basis: TimeBasis,
    fields: Vec<String>,
    slots: Vec<usize>,
    transforms: Vec<&'a Transform>,
    unset_slots: Vec<usize>,
    width: usize,
    output: Vec<usize>,
    /// Whether datetimes leave the evaluation shown on the source's clock
    /// (in source-local tables), or as instants.
    shown: bool,
    /// The slot of `timestamp_utc`, which is never shown on a local clock.
    utc_slot: Option<usize>,
}

impl Evaluation<'_> {
    /// Source-local time for `source`'s rows, if the table shows it.
    fn clock(&self, source: &Source) -> Option<Clock> {
        let zone = source.time_zone();
        (self.time_basis == TimeBasis::SourceLocal && !zone.is_utc()).then_some(Clock {
            zone,
            utc_slot: self.utc_slot,
        })
    }

    /// The input kinds, and source-local time for `source`'s rows if the
    /// table shows it.
    fn context(
        &self,
        columns: &DatasetColumns,
        source: &Source,
        shard: &crate::model::Shard,
    ) -> Result<SourceContext> {
        let key = shard_key(source, shard);
        Ok(SourceContext {
            found: self
                .transforms
                .iter()
                .map(|transform| match transform {
                    Transform::Window { values, .. } => values
                        .get(&key)
                        .map_or(Found::Nothing, |values| Found::Window(Arc::clone(values))),
                    Transform::Linked { found, .. } => {
                        Found::Linked(Arc::clone(found), key.clone())
                    }
                    _ => Found::Nothing,
                })
                .collect(),
            kinds: self.kinds(columns)?,
            clock: self.clock(source),
        })
    }

    /// The fields to read: datetime fields in UTC when the evaluation has a
    /// clock, so that they are instants.
    fn read_fields(&self, context: &SourceContext) -> Vec<String> {
        self.fields
            .iter()
            .zip(&context.kinds)
            .map(|(field, kind)| match (&context.clock, kind) {
                (Some(_), FieldKind::Timestamp) => {
                    format!("{}{field}", crate::dataset::UTC_COMPANION)
                }
                _ => field.clone(),
            })
            .collect()
    }

    /// Show the datetimes leaving the evaluation on the source's clock.
    fn show_row(&self, row: &mut [Value], clock: Option<&Clock>) {
        if let (Some(clock), true) = (clock, self.shown) {
            for &slot in &self.output {
                if let Value::Timestamp(_) = row[slot] {
                    let value = std::mem::replace(&mut row[slot], Value::Missing);
                    row[slot] = clock.shown_at(slot, value);
                }
            }
        }
    }

    /// The kind of `slot`'s values after the first `applied` transforms:
    /// the last of them to write it, or else the input column's kind.
    fn slot_kind(&self, slot: usize, kinds: &[FieldKind], applied: usize) -> FieldKind {
        self.transforms[..applied]
            .iter()
            .rev()
            .find(|transform| transform.target() == slot)
            .map(|transform| transform.output_kind())
            .or_else(|| {
                self.slots
                    .iter()
                    .position(|&input| input == slot)
                    .map(|input| kinds[input])
            })
            .unwrap_or(FieldKind::Record)
    }

    fn kinds(&self, columns: &DatasetColumns) -> Result<Vec<FieldKind>> {
        self.fields
            .iter()
            .map(|field| field_kind(columns, field))
            .collect()
    }

    fn project(
        &self,
        projection: &Projection<'_>,
        frame: &DataFrame,
        selection: &Selection,
        range: Range<usize>,
        start: usize,
        context: &SourceContext,
    ) -> Result<Option<Vec<Column>>> {
        let (kinds, clock) = (&context.kinds[..], context.clock.as_ref());
        let len = range.len();
        let rows = range.clone();
        let Some(inputs) = columnar::project(projection, frame, selection, range, start, kinds)?
        else {
            return Ok(None);
        };
        let missing = columnar::constant(&Value::Missing, len);
        let mut slots = vec![missing; self.width];
        for (&slot, column) in self.slots.iter().zip(inputs) {
            slots[slot] = column;
        }
        for (applied, transform) in self.transforms.iter().enumerate() {
            check_cancelled()?;
            let target = transform.target();
            slots[target] = match transform {
                Transform::Calculate {
                    expression,
                    scalars,
                    ..
                } => {
                    // Datetimes are instants here, so durations are real time.
                    let result = expression.eval_columns(&slots, scalars, len, clock)?;
                    if expression.kind()? == FieldKind::Record {
                        result.cast(&columnar::dtype(FieldKind::Number))?
                    } else {
                        result
                    }
                }
                Transform::Map { kind, .. } | Transform::Lookup { kind, .. } => {
                    let mut needed = BTreeSet::new();
                    transform.dependencies(&mut needed);
                    let mut row = vec![Value::Missing; self.width];
                    let mut values = Vec::with_capacity(len);
                    for index in 0..len {
                        if index % 1024 == 0 {
                            check_cancelled()?;
                        }
                        for &slot in &needed {
                            let kind = self.slot_kind(slot, kinds, applied);
                            row[slot] = columnar::value(&slots[slot], index, kind)?;
                        }
                        transform.apply(&mut row, clock);
                        values.push(std::mem::replace(&mut row[target], Value::Missing));
                    }
                    columnar::from_values(values.into_iter(), *kind)
                }
                Transform::Window { kind, .. } | Transform::Linked { kind, .. } => {
                    let found = &context.found[applied];
                    columnar::from_values(
                        rows.clone()
                            .map(|index| found.value(transform, selection.number(index), clock)),
                        *kind,
                    )
                }
                Transform::Cast { to, .. } => columnar::from_values(
                    (0..len)
                        .map(|index| {
                            let kind = self.slot_kind(target, kinds, applied);
                            let value = columnar::value(&slots[target], index, kind)?;
                            Ok(cast_value(to, &value, clock))
                        })
                        .collect::<Result<Vec<_>>>()?
                        .into_iter(),
                    to.kind(),
                ),
            };
        }
        if let (Some(clock), true) = (clock, self.shown) {
            for &slot in &self.output {
                if clock.utc_slot != Some(slot)
                    && self.slot_kind(slot, kinds, self.transforms.len()) == FieldKind::Timestamp
                {
                    slots[slot] = clock.shown_column(&slots[slot])?;
                }
            }
        }
        Ok(Some(slots))
    }

    fn for_each_columns(
        &self,
        read: ShardRead<'_>,
        range: Range<usize>,
        mut visit: impl FnMut(&[Column], usize) -> Result<()>,
    ) -> Result<()> {
        let ShardRead {
            workspace,
            columns,
            source,
            shard,
            selection,
        } = read;
        let context = self.context(columns, source, shard)?;
        let fields = self.read_fields(&context);
        let projection = Projection::new(columns, source, shard, &fields, self.time_basis);
        visit_projection(
            workspace,
            shard,
            selection,
            range,
            &projection.physical,
            None,
            |frame, range, start| {
                check_cancelled()?;
                let len = range.len();
                let slots = self
                    .project(&projection, frame, selection, range, start, &context)?
                    .ok_or(columnar::UnsupportedProjection)?;
                visit(&slots, len)
            },
        )
    }

    fn for_each(
        &self,
        read: ShardRead<'_>,
        range: Range<usize>,
        cache: Option<&PageCache>,
        mut visit: impl FnMut(usize, &mut [Value]) -> Result<()>,
    ) -> Result<()> {
        let ShardRead {
            workspace,
            columns,
            source,
            shard,
            selection,
        } = read;
        let context = self.context(columns, source, shard)?;
        let fields = self.read_fields(&context);
        let projection = Projection::new(columns, source, shard, &fields, self.time_basis);
        let mut row = vec![Value::Missing; self.width];
        let vector = self
            .transforms
            .iter()
            .any(|t| matches!(t, Transform::Calculate { .. }));
        visit_projection(
            workspace,
            shard,
            selection,
            range,
            &projection.physical,
            cache,
            |frame, range, start| {
                if vector {
                    if let Some(slots) = self.project(
                        &projection,
                        frame,
                        selection,
                        range.clone(),
                        start,
                        &context,
                    )? {
                        let active: Vec<_> = self
                            .output
                            .iter()
                            .map(|&slot| {
                                let kinds = &context.kinds;
                                (slot, self.slot_kind(slot, kinds, self.transforms.len()))
                            })
                            .collect();
                        for (index, offset) in range.enumerate() {
                            if index % 1024 == 0 {
                                check_cancelled()?;
                            }
                            for &(slot, kind) in &active {
                                row[slot] = columnar::value(&slots[slot], index, kind)?;
                            }
                            visit(selection.number(offset), &mut row)?;
                        }
                        return Ok(());
                    }
                }
                let bindings: Vec<_> = projection
                    .bindings
                    .iter()
                    .map(|binding| binding.bind(frame))
                    .collect();
                for (index, offset) in range.enumerate() {
                    if index % 1024 == 0 {
                        check_cancelled()?;
                    }
                    for &slot in &self.unset_slots {
                        row[slot] = Value::Missing;
                    }
                    let number = selection.number(offset);
                    for (&slot, binding) in self.slots.iter().zip(&bindings) {
                        row[slot] = binding.value(selection.offset(offset) - start)?;
                    }
                    for (index, transform) in self.transforms.iter().enumerate() {
                        if let Transform::Window { target, .. } | Transform::Linked { target, .. } =
                            transform
                        {
                            let clock = context.clock.as_ref();
                            row[*target] = context.found[index].value(transform, number, clock);
                        } else {
                            transform.apply(&mut row, context.clock.as_ref());
                        }
                    }
                    self.show_row(&mut row, context.clock.as_ref());
                    visit(number, &mut row)?;
                }
                Ok(())
            },
        )
    }
}

/// A prepared edited table: the table, its blocks, the row order when the
/// edits sort or aggregate, and the row count.
pub(super) type Prepared = (EditedTable, Vec<ViewBlock>, Option<Vec<ViewRow>>, usize);

pub(super) struct EditedTable {
    time_basis: TimeBasis,
    input: Vec<String>,
    width: usize,
    transforms: Vec<Transform>,
    fields: Vec<usize>,
    /// How each link's rows matched, in the order of the steps.
    links: Vec<LinkCounts>,
}

/// The matches of a shard's rows, each row as often as it has some and once
/// if it has none.
#[derive(Default)]
struct LinkedShard {
    /// The number of the row each is of.
    of: Vec<IdxSize>,
    found: Vec<u32>,
    /// Whether any row is there more than once.
    repeats: bool,
}

impl EditedTable {
    /// Number rows anew in all that was worked out for them so far: in each
    /// of these shards, the row now numbered `n` was `of[n]`.
    fn renumber(&mut self, shards: &HashMap<ShardKey, Vec<IdxSize>>) {
        if shards.is_empty() {
            return;
        }
        // The columns of one link share what it found.
        let mut renumbered: Vec<(FoundRows, FoundRows)> = Vec::new();
        for transform in &mut self.transforms {
            match transform {
                Transform::Window { values, .. } => {
                    for (key, of) in shards {
                        if let Some(values) = values.get_mut(key) {
                            let new = of.iter().map(|&row| values[row as usize]).collect();
                            *values = Arc::new(new);
                        }
                    }
                }
                Transform::Linked { found, .. } => {
                    let known = renumbered.iter().find(|(old, _)| Arc::ptr_eq(old, found));
                    let new = match known {
                        Some((_, new)) => Arc::clone(new),
                        None => {
                            let mut new = HashMap::clone(found);
                            for (key, of) in shards {
                                if let Some(rows) = new.get_mut(key) {
                                    *rows = of.iter().map(|&row| rows[row as usize]).collect();
                                }
                            }
                            let new = Arc::new(new);
                            renumbered.push((Arc::clone(found), Arc::clone(&new)));
                            new
                        }
                    };
                    *found = new;
                }
                _ => {}
            }
        }
    }

    fn evaluation(&self, mut needed: BTreeSet<usize>) -> Evaluation<'_> {
        let output = needed.iter().copied().collect();
        let mut transforms = Vec::new();
        for transform in self.transforms.iter().rev() {
            if needed.remove(&transform.target()) {
                transform.dependencies(&mut needed);
                transforms.push(transform);
            }
        }
        transforms.reverse();
        let mut slots = Vec::new();
        let mut fields = Vec::new();
        let mut unset_slots = Vec::new();
        for &slot in &needed {
            if let Some(field) = self.input.get(slot) {
                slots.push(slot);
                fields.push(field.clone());
            } else {
                // A derived slot read before any transform writes it starts missing on each row.
                unset_slots.push(slot);
            }
        }
        Evaluation {
            time_basis: self.time_basis,
            fields,
            slots,
            transforms,
            unset_slots,
            width: self.width,
            output,
            shown: true,
            utc_slot: self.input.iter().position(|field| field == "timestamp_utc"),
        }
    }

    pub fn prepare(
        workspace: &Path,
        revision: &Revision,
        columns: &DatasetColumns,
        settings: &TableSettings,
        fields: &[String],
    ) -> Result<Prepared> {
        let profile = std::env::var_os("SENSOR_WORKBENCH_PROFILE_TABLE").is_some();
        let begin = Instant::now();
        let plan = Plan::new(columns, settings, fields)?;
        let mut table = Self {
            time_basis: settings.time_basis,
            input: plan.input,
            width: plan.width,
            fields: plan.fields,
            transforms: Vec::new(),
            links: Vec::new(),
        };
        let mut steps = plan.steps.into_iter();
        let initial: Vec<_> = borrow_filters(settings)
            .into_iter()
            .enumerate()
            .filter(|(index, _)| settings.filter_stage(*index) == 0)
            .map(|(_, filter)| filter)
            .collect();
        if !initial.is_empty() {
            steps.next();
        }
        let mut blocks: Vec<_> = prepare_shards(
            workspace,
            revision,
            columns,
            &initial,
            None,
            settings.time_basis,
            &Kept::default(),
        )?
        .into_iter()
        .map(|(block, _)| block)
        .collect();
        if profile {
            eprintln!(
                "Table plan and raw filters: {:.3}s ({} shards)",
                begin.elapsed().as_secs_f64(),
                blocks.len()
            );
        }
        for step in steps {
            check_cancelled()?;
            match step {
                Step::Filters(filters) => {
                    let begin = Instant::now();
                    let evaluation = table.evaluation(filters.iter().map(|p| p.index).collect());
                    for block in &mut blocks {
                        let source = &revision.sources[block.source];
                        let shard = &source.shards[block.shard];
                        let count = block.selection.len(shard);
                        let mut matches = Vec::new();
                        for start in (0..count).step_by(16_384) {
                            let range = start..(start + 16_384).min(count);
                            let result = evaluation.for_each_columns(
                                ShardRead {
                                    workspace,
                                    columns,
                                    source,
                                    shard,
                                    selection: &block.selection,
                                },
                                range.clone(),
                                |columns, len| {
                                    let mut mask = None::<BooleanChunked>;
                                    let mut fallback = Vec::new();
                                    for predicate in &filters {
                                        let column = &columns[predicate.index];
                                        if !predicate.source_time {
                                            if let Some(selected) =
                                                column_mask(column, &predicate.condition)?
                                            {
                                                mask = Some(match mask {
                                                    Some(previous) => &previous & &selected,
                                                    None => selected,
                                                });
                                                continue;
                                            }
                                        }
                                        fallback.push(predicate);
                                    }
                                    let mut row = vec![Value::Missing; evaluation.width];
                                    'rows: for index in 0..len {
                                        if index % 1024 == 0 {
                                            check_cancelled()?;
                                        }
                                        if mask
                                            .as_ref()
                                            .is_some_and(|mask| mask.get(index) != Some(true))
                                        {
                                            continue;
                                        }
                                        for predicate in &fallback {
                                            row[predicate.index] = columnar::value(
                                                &columns[predicate.index],
                                                index,
                                                predicate.kind,
                                            )?;
                                            if !predicate.matches(&row) {
                                                continue 'rows;
                                            }
                                        }
                                        matches.push(IdxSize::try_from(
                                            block.selection.number(start + index),
                                        )?);
                                    }
                                    Ok(())
                                },
                            );
                            if let Err(error) = result {
                                if !error.is::<columnar::UnsupportedProjection>() {
                                    return Err(error);
                                }
                                evaluation.for_each(
                                    ShardRead {
                                        workspace,
                                        columns,
                                        source,
                                        shard,
                                        selection: &block.selection,
                                    },
                                    range,
                                    None,
                                    |row, values| {
                                        if filters.iter().all(|predicate| predicate.matches(values))
                                        {
                                            matches.push(IdxSize::try_from(row)?);
                                        }
                                        Ok(())
                                    },
                                )?;
                            }
                        }
                        if matches.len() != count {
                            block.selection = block.selection.narrowed(matches);
                        }
                    }
                    if profile {
                        eprintln!(
                            "Table filters on edited values: {:.3}s",
                            begin.elapsed().as_secs_f64()
                        );
                    }
                }
                Step::Map {
                    target,
                    kind,
                    groups,
                    when_true,
                    otherwise,
                } => {
                    table.transforms.push(Transform::Map {
                        target,
                        kind,
                        groups,
                        when_true,
                        otherwise,
                    });
                }
                Step::Cast { target, to } => table.transforms.push(Transform::Cast { target, to }),
                Step::Lookup {
                    target,
                    key,
                    kind,
                    table: lookup,
                    column,
                } => table.transforms.push(Transform::Lookup {
                    target,
                    key,
                    kind,
                    table: lookup,
                    column,
                }),
                Step::Calculate { target, expression } => {
                    let mut scalars = Vec::new();
                    if !expression.reductions.is_empty() {
                        let begin = Instant::now();
                        let mut needed = BTreeSet::new();
                        let mut summaries: Vec<_> = expression
                            .reductions
                            .iter()
                            .map(|(op, expr)| {
                                expr.slots(&mut needed);
                                Summary::new(*op)
                            })
                            .collect();
                        // Whole-column statistics of datetimes are of instants.
                        let mut evaluation = table.evaluation(needed);
                        evaluation.shown = false;
                        let columnar = (|| -> Result<()> {
                            for block in &blocks {
                                let source = &revision.sources[block.source];
                                let shard = &source.shards[block.shard];
                                let end = block.selection.len(shard);
                                let clock = evaluation.clock(source);
                                for start in (0..end).step_by(16_384) {
                                    evaluation.for_each_columns(
                                        ShardRead {
                                            workspace,
                                            columns,
                                            source,
                                            shard,
                                            selection: &block.selection,
                                        },
                                        start..(start + 16_384).min(end),
                                        |slots, len| {
                                            for ((_, expr), summary) in
                                                expression.reductions.iter().zip(&mut summaries)
                                            {
                                                summary.update_column(&expr.eval_columns(
                                                    slots,
                                                    &[],
                                                    len,
                                                    clock.as_ref(),
                                                )?)?;
                                            }
                                            Ok(())
                                        },
                                    )?;
                                }
                            }
                            Ok(())
                        })();
                        if let Err(error) = columnar {
                            if !error.is::<columnar::UnsupportedProjection>() {
                                return Err(error);
                            }
                            summaries = expression
                                .reductions
                                .iter()
                                .map(|(op, _)| Summary::new(*op))
                                .collect();
                            for block in &blocks {
                                let source = &revision.sources[block.source];
                                let shard = &source.shards[block.shard];
                                let clock = evaluation.clock(source);
                                evaluation.for_each(
                                    ShardRead {
                                        workspace,
                                        columns,
                                        source,
                                        shard,
                                        selection: &block.selection,
                                    },
                                    0..block.selection.len(shard),
                                    None,
                                    |_, row| {
                                        for ((_, expr), summary) in
                                            expression.reductions.iter().zip(&mut summaries)
                                        {
                                            summary.update(expr.eval(row, &[], clock.as_ref()));
                                        }
                                        Ok(())
                                    },
                                )?;
                            }
                        }
                        scalars = summaries.into_iter().map(Summary::finish).collect();
                        if profile {
                            eprintln!(
                                "Table aggregates: {:.3}s ({} input columns)",
                                begin.elapsed().as_secs_f64(),
                                evaluation.fields.len()
                            );
                        }
                    }
                    table.transforms.push(Transform::Calculate {
                        target,
                        expression: expression.expr,
                        scalars,
                    });
                }
                Step::Link {
                    targets,
                    inputs,
                    link,
                } => {
                    let begin = Instant::now();
                    let kinds: Vec<_> = inputs.iter().map(|&(_, kind)| kind).collect();
                    let mut matcher = Matcher::new(
                        workspace,
                        &link,
                        &kinds,
                        Times::Instants,
                        table.time_basis,
                        &settings.kept,
                    )?;
                    let mut evaluation =
                        table.evaluation(inputs.iter().map(|&(slot, _)| slot).collect());
                    evaluation.shown = matcher.shown();
                    let mut matches = Vec::with_capacity(blocks.len());
                    let mut values = Vec::new();
                    for block in &blocks {
                        let source = &revision.sources[block.source];
                        let shard = &source.shards[block.shard];
                        let mut rows = LinkedShard::default();
                        matcher.read_on(evaluation.clock(source).map(|clock| clock.zone()));
                        evaluation.for_each(
                            ShardRead {
                                workspace,
                                columns,
                                source,
                                shard,
                                selection: &block.selection,
                            },
                            0..block.selection.len(shard),
                            None,
                            |number, row| {
                                values.clear();
                                values.extend(inputs.iter().map(|&(slot, _)| row[slot].clone()));
                                let before = rows.found.len();
                                matcher.find(&values, &mut rows.found)?;
                                let of = IdxSize::try_from(number)?;
                                rows.of.resize(rows.found.len(), of);
                                rows.repeats |= rows.found.len() > before + 1;
                                Ok(())
                            },
                        )?;
                        matches.push(rows);
                    }
                    let (brought, counts) = matcher.finish()?;
                    table.links.push(counts);
                    let mut found = HashMap::new();
                    let mut renumbered = HashMap::new();
                    for (block, rows) in blocks.iter_mut().zip(matches) {
                        let source = &revision.sources[block.source];
                        let shard = &source.shards[block.shard];
                        let key = shard_key(source, shard);
                        let matched = if rows.repeats {
                            block.selection = block.selection.repeated(&rows.of)?;
                            renumbered.insert(key.clone(), rows.of);
                            rows.found
                        } else {
                            let mut by_number = vec![UNMATCHED; block.selection.numbers(shard)];
                            for (&number, at) in rows.of.iter().zip(rows.found) {
                                by_number[number as usize] = at;
                            }
                            by_number
                        };
                        found.insert(key, matched);
                    }
                    table.renumber(&renumbered);
                    let (brought, found) = (Arc::new(brought), Arc::new(found));
                    for (column, (target, kind)) in targets.into_iter().enumerate() {
                        table.transforms.push(Transform::Linked {
                            target,
                            kind,
                            column,
                            brought: Arc::clone(&brought),
                            found: Arc::clone(&found),
                        });
                    }
                    if profile {
                        eprintln!("Table link: {:.3}s", begin.elapsed().as_secs_f64());
                    }
                }
                Step::Match {
                    target,
                    column,
                    time,
                    same,
                    from,
                    mode,
                    tolerance_ms,
                    kind,
                } => {
                    let begin = Instant::now();
                    let mut needed: BTreeSet<usize> = [column, time].into();
                    needed.extend(same);
                    needed.extend(from.as_ref().map(|(slot, _)| *slot));
                    // Times as instants, so tolerances are real lengths of time.
                    let mut evaluation = table.evaluation(needed);
                    evaluation.shown = false;
                    let group = |row: &[Value]| {
                        same.map_or(Value::Missing, |slot| match &row[slot] {
                            Value::Text(text) => Value::Text(text.trim().to_owned()),
                            value => value.clone(),
                        })
                    };
                    // Readings come from the whole dataset, whatever the
                    // filters above: rows matched need not be rows shown.
                    let everything = prepare_shards(
                        workspace,
                        revision,
                        columns,
                        &[],
                        None,
                        settings.time_basis,
                        &Kept::default(),
                    )?;
                    let mut readings = BTreeMap::<Value, Vec<(i64, f64, usize)>>::new();
                    for (block, _) in &everything {
                        let source = &revision.sources[block.source];
                        let shard = &source.shards[block.shard];
                        evaluation.for_each(
                            ShardRead {
                                workspace,
                                columns,
                                source,
                                shard,
                                selection: &block.selection,
                            },
                            0..block.selection.len(shard),
                            None,
                            |_, row| {
                                if let Some((slot, value)) = &from {
                                    let found = match &row[*slot] {
                                        Value::Text(text) => Value::Text(text.trim().to_owned()),
                                        found => found.clone(),
                                    };
                                    if found != *value {
                                        return Ok(());
                                    }
                                }
                                let value = window::number(&row[column]);
                                if let (Some(at), true) = (instant(&row[time]), value.is_finite()) {
                                    readings.entry(group(row)).or_default().push((
                                        at,
                                        value,
                                        block.source,
                                    ));
                                }
                                Ok(())
                            },
                        )?;
                    }
                    check_cancelled()?;
                    let readings: BTreeMap<Value, matching::Readings> = readings
                        .into_iter()
                        .map(|(key, found)| (key, matching::Readings::new(found)))
                        .collect();
                    let mut values = HashMap::new();
                    for block in &blocks {
                        let source = &revision.sources[block.source];
                        let shard = &source.shards[block.shard];
                        let mut found = vec![f64::NAN; block.selection.numbers(shard)];
                        evaluation.for_each(
                            ShardRead {
                                workspace,
                                columns,
                                source,
                                shard,
                                selection: &block.selection,
                            },
                            0..block.selection.len(shard),
                            None,
                            |physical, row| {
                                if let (Some(at), Some(readings), Some(slot)) = (
                                    instant(&row[time]),
                                    readings.get(&group(row)),
                                    found.get_mut(physical),
                                ) {
                                    *slot = readings.find(mode, at, tolerance_ms, block.source);
                                }
                                Ok(())
                            },
                        )?;
                        values.insert(shard_key(source, shard), Arc::new(found));
                    }
                    if profile {
                        eprintln!(
                            "Table matched readings: {:.3}s",
                            begin.elapsed().as_secs_f64()
                        );
                    }
                    table.transforms.push(Transform::Window {
                        target,
                        kind,
                        values,
                    });
                }
                Step::Window {
                    target,
                    column,
                    time,
                    rule,
                    kind,
                    ..
                } => {
                    let begin = Instant::now();
                    // Times as instants, so windows are real lengths of time.
                    let mut evaluation = table.evaluation([column, time].into());
                    evaluation.shown = false;
                    let mut by_source = BTreeMap::<usize, Vec<usize>>::new();
                    for (index, block) in blocks.iter().enumerate() {
                        by_source.entry(block.source).or_default().push(index);
                    }
                    let mut values = HashMap::new();
                    for (source, indices) in by_source {
                        let source = &revision.sources[source];
                        let mut times = Vec::new();
                        let mut readings = Vec::new();
                        let mut places = Vec::new();
                        for &index in &indices {
                            let block = &blocks[index];
                            let shard = &source.shards[block.shard];
                            evaluation.for_each(
                                ShardRead {
                                    workspace,
                                    columns,
                                    source,
                                    shard,
                                    selection: &block.selection,
                                },
                                0..block.selection.len(shard),
                                None,
                                |physical, row| {
                                    times.push(instant(&row[time]));
                                    readings.push(window::reading(rule.operation, &row[column]));
                                    places.push((index, physical));
                                    Ok(())
                                },
                            )?;
                        }
                        check_cancelled()?;
                        let results = window::compute(&rule, &times, &readings);
                        let mut shards: BTreeMap<usize, Vec<f64>> = indices
                            .iter()
                            .map(|&index| {
                                let block = &blocks[index];
                                let rows = block.selection.numbers(&source.shards[block.shard]);
                                (index, vec![f64::NAN; rows])
                            })
                            .collect();
                        for ((index, physical), result) in places.into_iter().zip(results) {
                            if let Some(slot) = shards
                                .get_mut(&index)
                                .and_then(|values| values.get_mut(physical))
                            {
                                *slot = result;
                            }
                        }
                        for (index, shard_values) in shards {
                            let shard = &source.shards[blocks[index].shard];
                            values.insert(shard_key(source, shard), Arc::new(shard_values));
                        }
                    }
                    if profile {
                        eprintln!("Table window values: {:.3}s", begin.elapsed().as_secs_f64());
                    }
                    table.transforms.push(Transform::Window {
                        target,
                        kind,
                        values,
                    });
                }
            }
        }
        // Last, so that the steps' values are those of the whole dataset.
        for block in &mut blocks {
            let source = &revision.sources[block.source];
            let shard = &source.shards[block.shard];
            let selection = std::mem::replace(&mut block.selection, Selection::None);
            block.selection = selection.kept(shard, settings.kept.rows(source, shard))?;
        }
        let mut count = 0;
        blocks.retain_mut(|block| {
            let len = block
                .selection
                .len(&revision.sources[block.source].shards[block.shard]);
            block.start = count;
            count += len;
            len != 0
        });
        let order = if let Some((key, descending)) = plan.sort {
            let begin = Instant::now();
            let evaluation = table.evaluation([key].into());
            let mut keys = Vec::with_capacity(count);
            for (index, block) in blocks.iter().enumerate() {
                let source = &revision.sources[block.source];
                let shard = &source.shards[block.shard];
                let mut offset = 0;
                evaluation.for_each(
                    ShardRead {
                        workspace,
                        columns,
                        source,
                        shard,
                        selection: &block.selection,
                    },
                    0..block.selection.len(shard),
                    None,
                    |_, row| {
                        keys.push((
                            std::mem::replace(&mut row[key], Value::Missing),
                            ViewRow {
                                block: index,
                                offset,
                            },
                        ));
                        offset += 1;
                        Ok(())
                    },
                )?;
            }
            Some(sort_view_rows(keys, descending, profile.then_some(begin))?)
        } else {
            None
        };
        Ok((table, blocks, order, count))
    }

    /// How each link's rows matched.
    pub(super) fn links(&self) -> &[LinkCounts] {
        &self.links
    }

    pub fn values(
        &self,
        workspace: &Path,
        revision: &Revision,
        columns: &DatasetColumns,
        blocks: &[ViewBlock],
        column: usize,
    ) -> Result<BTreeSet<Value>> {
        let column = self.fields[column];
        let evaluation = self.evaluation([column].into());
        let mut values = BTreeSet::new();
        for block in blocks {
            let source = &revision.sources[block.source];
            let shard = &source.shards[block.shard];
            evaluation.for_each(
                ShardRead {
                    workspace,
                    columns,
                    source,
                    shard,
                    selection: &block.selection,
                },
                0..block.selection.len(shard),
                None,
                |_, row| {
                    values.insert(std::mem::replace(&mut row[column], Value::Missing));
                    Ok(())
                },
            )?;
        }
        Ok(values)
    }

    pub(super) fn visit_columns(
        &self,
        read: ShardRead<'_>,
        range: Range<usize>,
        mut visit: impl FnMut(Vec<Column>, usize) -> Result<()>,
    ) -> Result<()> {
        let evaluation = self.evaluation(self.fields.iter().copied().collect());
        evaluation.for_each_columns(read, range, |slots, len| {
            visit(
                self.fields
                    .iter()
                    .map(|&slot| slots[slot].clone())
                    .collect(),
                len,
            )
        })
    }

    pub fn read(
        &self,
        read: ShardRead<'_>,
        range: Range<usize>,
        output: Range<usize>,
        cache: Option<&PageCache>,
    ) -> Result<Rows> {
        let fields = &self.fields[output];
        let evaluation = self.evaluation(fields.iter().copied().collect());
        let mut rows = Vec::with_capacity(range.len());
        evaluation.for_each(read, range, cache, |_, row| {
            rows.push(fields.iter().map(|&slot| row[slot].clone()).collect());
            Ok(())
        })?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casts_read_true_false_and_durations_and_write_them_as_text() {
        let text = |text: &str| Value::Text(text.into());
        let cast = |to, value: &Value| cast_value(&to, value, None);
        for (written, read) in [("Yes", true), (" off ", false), ("1", true), ("F", false)] {
            assert_eq!(cast(ColumnCast::Boolean, &text(written)), Value::Bool(read));
        }
        assert_eq!(cast(ColumnCast::Boolean, &text("maybe")), Value::Missing);
        assert_eq!(
            cast(ColumnCast::Boolean, &Value::Number(0.0)),
            Value::Bool(false)
        );
        assert_eq!(
            cast(ColumnCast::Boolean, &Value::Number(2.5)),
            Value::Bool(true)
        );
        assert_eq!(
            cast(ColumnCast::Number, &Value::Bool(true)),
            Value::Number(1.0)
        );
        assert_eq!(cast(ColumnCast::Text, &Value::Bool(false)), text("false"));
        let ninety_minutes = Value::Duration(90 * crate::duration::MINUTE_MS);
        for written in ["1:30:00", "0d 01:30:00", "90m", "1.5h"] {
            assert_eq!(cast(ColumnCast::Duration, &text(written)), ninety_minutes);
        }
        assert_eq!(cast(ColumnCast::Duration, &text("later")), Value::Missing);
        assert_eq!(cast(ColumnCast::Text, &ninety_minutes), text("0d 01:30:00"));
        assert_eq!(
            cast(
                ColumnCast::Duration,
                &cast(ColumnCast::Text, &ninety_minutes)
            ),
            ninety_minutes
        );
    }
}
