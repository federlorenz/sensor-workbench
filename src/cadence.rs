use crate::{
    model::{Source, TIME},
    records,
};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::{collections::BTreeMap, path::Path};

#[derive(Default)]
pub(crate) struct Spacing {
    last: Option<i64>,
    gaps: BTreeMap<i64, u64>,
    first_gap: Option<(i64, u64)>,
    irregular: bool,
}

impl Spacing {
    pub(crate) fn observe(&mut self, time: i64) {
        if self.irregular {
            return;
        }
        if let Some(previous) = self.last.replace(time) {
            let gap = time.saturating_sub(previous);
            // Track the first positive interval separately for regular sources.
            // All other gaps still count toward the same bounded histogram.
            if gap < 0 {
                self.irregular = true;
            } else if gap > 0 {
                let first = self.first_gap.get_or_insert((gap, 0));
                if gap == first.0 {
                    first.1 += 1;
                } else if self.gaps.len() >= 255 && !self.gaps.contains_key(&gap) {
                    self.irregular = true;
                } else {
                    *self.gaps.entry(gap).or_default() += 1;
                }
            }
        }
    }

    pub(crate) fn interval(mut self) -> Option<i64> {
        let (gap, count) = self.first_gap?;
        self.gaps.insert(gap, count);
        let count: u64 = self.gaps.values().sum();
        if self.irregular || count < 4 {
            return None;
        }
        let mut cumulative = 0;
        let (&median, _) = self.gaps.iter().find(|(_, n)| {
            cumulative += **n;
            cumulative > count / 2
        })?;
        let tolerance = (median / 10).max(1);
        let matching: u64 = self
            .gaps
            .range(median.saturating_sub(tolerance)..=median.saturating_add(tolerance))
            .map(|(_, n)| n)
            .sum();
        (matching >= count - count / 5).then_some(median)
    }
}

/// Infer from unfiltered measurements. Cached unknown intervals avoid reopening
/// older projects' shards for the same field on every plot refresh.
pub(crate) fn load<'a>(
    db: &Connection,
    workspace: &Path,
    source: &Source,
    fields: impl IntoIterator<Item = &'a str>,
    check: impl Fn() -> Result<()>,
) -> Result<BTreeMap<String, i64>> {
    let mut key = blake3::Hasher::new();
    key.update(b"field-cadence-v1");
    for shard in &source.shards {
        key.update(shard.file.as_bytes());
        key.update(b"\0");
    }
    let key = key.finalize().to_hex().to_string();
    let mut result = BTreeMap::new();
    let mut pending = BTreeMap::<&str, Spacing>::new();
    let mut lookup = db
        .prepare_cached("SELECT interval_ms FROM field_cadence WHERE source = ?1 AND field = ?2")?;
    for name in fields {
        match lookup
            .query_row(params![key, name], |row| row.get::<_, Option<i64>>(0))
            .optional()?
        {
            Some(Some(interval)) => {
                result.insert(name.to_owned(), interval);
            }
            Some(None) => {}
            None => {
                pending.entry(name).or_default();
            }
        }
    }
    if pending.is_empty() {
        return Ok(result);
    }
    for shard in &source.shards {
        check()?;
        let names: Vec<_> = pending
            .keys()
            .copied()
            .filter(|name| {
                shard
                    .columns
                    .as_ref()
                    .is_none_or(|columns| columns.iter().any(|column| column == name))
            })
            .collect();
        if names.is_empty() {
            continue;
        }
        let columns = std::iter::once(TIME)
            .chain(names.iter().copied())
            .map(str::to_owned)
            .collect();
        let frame = records::read_shard(workspace, shard, None, Some(columns))?;
        let times = frame.column(TIME)?.i64()?;
        for name in names {
            check()?;
            let spacing = pending.get_mut(name).unwrap();
            for (time, value) in times.into_iter().zip(frame.column(name)?.f64()?) {
                if let (Some(time), Some(_)) = (time, value.filter(|value| value.is_finite())) {
                    spacing.observe(time);
                }
            }
        }
    }
    check()?;
    let transaction = db.unchecked_transaction()?;
    {
        let mut insert = transaction.prepare_cached(
            "INSERT OR IGNORE INTO field_cadence (source, field, interval_ms) VALUES (?1, ?2, ?3)",
        )?;
        for (name, spacing) in pending {
            let interval = spacing.interval();
            insert.execute(params![key, name, interval])?;
            if let Some(interval) = interval {
                result.insert(name.to_owned(), interval);
            }
        }
    }
    transaction.commit()?;
    Ok(result)
}
