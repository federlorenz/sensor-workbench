use crate::{model::*, records};
use anyhow::{ensure, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const FIELDS: [&str; 7] = [
    "filterid",
    "pre_weight [mg]",
    "pre_weightsd [mg]",
    "post_weight [mg]",
    "post_weightsd [mg]",
    "blank weight [mg]",
    "sampled volume [m3]",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FilterSummary {
    pub filter_id: String,
    pub measurements: [Option<f64>; 6],
}

use serde::{Deserialize, Serialize};

fn sources(revision: &Revision) -> impl Iterator<Item = (&str, &Source)> {
    revision
        .sources
        .iter()
        .filter(|source| source.schema.id.eq_ignore_ascii_case("upas"))
        .filter_map(|source| source.tags.get(IDENTIFIER).map(|id| (id.as_str(), source)))
}

pub fn available(revision: &Revision) -> bool {
    sources(revision).next().is_some()
}

pub fn export(doc: &Document, revision: &Revision, path: &Path) -> Result<usize> {
    ensure!(
        doc.revision == revision.id,
        "The document and dataset revision differ"
    );
    let mut sources: Vec<_> = sources(revision).collect();
    ensure!(!sources.is_empty(), "No UPAS sources in this dataset");
    sources.sort_by_key(|(id, _)| *id);
    ensure!(
        sources.windows(2).all(|pair| pair[0].0 != pair[1].0),
        "UPAS sources have duplicate identifiers"
    );
    let metadata: BTreeSet<_> = sources
        .iter()
        .flat_map(|(_, source)| source.tags.keys().map(String::as_str))
        .filter(|tag| {
            ![IDENTIFIER, "start", "end", "length", "source"].contains(tag) && !FIELDS.contains(tag)
        })
        .collect();
    let saved = doc.upas_filters()?;
    atomic_write_with(path, |file| {
        let mut csv = csv::Writer::from_writer(file);
        csv.write_record(
            [IDENTIFIER, "start", "end", "length", "source"]
                .into_iter()
                .chain(metadata.iter().copied())
                .chain(FIELDS),
        )?;
        for &(id, source) in &sources {
            records::check_cancelled()?;
            let (start, end, volume) = upas_filter_values(doc, source)?;
            let mut row = vec![
                id.into(),
                start.map(time_label).unwrap_or_default(),
                end.map(time_label).unwrap_or_default(),
                start
                    .zip(end)
                    .map(|(a, b)| {
                        let seconds = (b - a) / 1000;
                        format!(
                            "{} days {:02}:{:02}:{:02}",
                            seconds / 86_400,
                            seconds / 3600 % 24,
                            seconds / 60 % 60,
                            seconds % 60
                        )
                    })
                    .unwrap_or_default(),
                source.path.clone(),
            ];
            row.extend(
                metadata
                    .iter()
                    .map(|&tag| source.tags.get(tag).cloned().unwrap_or_default()),
            );
            let fallback = FilterSummary {
                filter_id: String::new(),
                measurements: [None, None, None, None, None, volume],
            };
            let entry = saved.get(id).unwrap_or(&fallback);
            row.push(entry.filter_id.clone());
            row.extend(
                entry
                    .measurements
                    .iter()
                    .map(|value| value.map(|x| x.to_string()).unwrap_or_default()),
            );
            csv.write_record(row)?;
        }
        csv.flush()?;
        records::check_cancelled()
    })?;
    Ok(sources.len())
}

pub fn load(revision: &Revision, path: &Path) -> Result<BTreeMap<String, FilterSummary>> {
    let mut known = BTreeSet::new();
    for (id, _) in sources(revision) {
        ensure!(known.insert(id), "UPAS sources have duplicate identifiers");
    }
    ensure!(!known.is_empty(), "No UPAS sources in this dataset");
    let mut csv = csv::Reader::from_path(path)?;
    let headers = csv.headers()?.clone();
    let indices = std::iter::once(IDENTIFIER)
        .chain(FIELDS)
        .map(|name| {
            let mut matches = headers
                .iter()
                .enumerate()
                .filter(|(_, header)| *header == name);
            let (index, _) = matches
                .next()
                .with_context(|| format!("Missing CSV column {name}"))?;
            ensure!(matches.next().is_none(), "Duplicate CSV column {name}");
            Ok(index)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut updates = BTreeMap::new();
    for row in csv.records() {
        records::check_cancelled()?;
        let row = row?;
        let id = row[indices[0]].trim();
        ensure!(known.contains(id), "Unknown UPAS identifier {id:?}");
        let mut measurements = [None; 6];
        for ((slot, index), field) in measurements.iter_mut().zip(&indices[2..]).zip(&FIELDS[1..]) {
            let value = row[*index].trim();
            if !value.is_empty() {
                let number: f64 = value
                    .parse()
                    .with_context(|| format!("Invalid {field} for {id}"))?;
                ensure!(number.is_finite(), "Invalid {field} for {id}");
                *slot = Some(number);
            }
        }
        let filter_id = row[indices[1]].to_owned();
        ensure!(
            updates
                .insert(
                    id.to_owned(),
                    FilterSummary {
                        filter_id,
                        measurements
                    }
                )
                .is_none(),
            "Repeated UPAS identifier {id}"
        );
    }
    ensure!(!updates.is_empty(), "The CSV contains no UPAS filter rows");
    Ok(updates)
}

fn upas_filter_values(
    doc: &Document,
    source: &Source,
) -> Result<(Option<i64>, Option<i64>, Option<f64>)> {
    let pm_field = source
        .schema
        .fields
        .iter()
        // The logger's PM2_5MC column, whatever the schema names it (the
        // bundled UPAS schemas call it PM2_5).
        .find(|field| {
            (field.source == "PM2_5MC" || field.name == "PM2_5MC") && field.kind == Kind::Number
        });
    let volumes: Vec<_> = [
        "SampledVolumeOffset",
        "SampledVolume",
        "SampledVolumeFactory",
    ]
    .into_iter()
    .filter(|name| {
        source
            .schema
            .fields
            .iter()
            .any(|field| field.name == *name && field.kind == Kind::Number)
    })
    .collect();
    let projection: Vec<_> = std::iter::once(TIME)
        .chain(pm_field.iter().map(|field| field.name.as_str()))
        .chain(volumes.iter().copied())
        .map(str::to_owned)
        .collect();
    let (mut start, mut end) = (None::<i64>, None::<i64>);
    let mut last = vec![None::<(i64, f64)>; volumes.len()];
    for shard in &source.shards {
        let projected = projection
            .iter()
            .filter(|name| {
                name.as_str() == TIME
                    || shard
                        .columns
                        .as_ref()
                        .is_none_or(|columns| columns.contains(name))
            })
            .cloned()
            .collect();
        let frame = records::read_shard(&doc.workspace, shard, None, Some(projected))?;
        let times = frame.column(TIME)?.i64()?;
        let pm = pm_field
            .and_then(|field| frame.column(&field.name).ok())
            .map(|column| column.f64())
            .transpose()?;
        let volume_cols = volumes
            .iter()
            .map(|name| {
                frame
                    .column(name)
                    .ok()
                    .map(|column| column.f64())
                    .transpose()
            })
            .collect::<polars::prelude::PolarsResult<Vec<_>>>()?;
        for (index, time) in times.into_no_null_iter().enumerate() {
            if index % 1024 == 0 {
                records::check_cancelled()?;
            }
            if pm
                .as_ref()
                .map_or_else(|| pm_field.is_none(), |column| column.get(index).is_some())
            {
                start = Some(start.map_or(time, |first| first.min(time)));
                end = Some(end.map_or(time, |last| last.max(time)));
            }
            for (slot, column) in last.iter_mut().zip(&volume_cols) {
                if let Some(value) = column.and_then(|column| column.get(index)) {
                    if slot.is_none_or(|(previous, _)| time >= previous) {
                        *slot = Some((time, value / 1000.0));
                    }
                }
            }
        }
    }
    Ok((
        start,
        end,
        source
            .upas_volume_m3
            .or_else(|| last.into_iter().flatten().next().map(|(_, volume)| volume)),
    ))
}
