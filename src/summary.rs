//! A dataset at a glance: how many sources and readings, the time they
//! cover, the monitors and schemas they came from, what they measured and
//! how much room the dataset takes on disk. Shown on **Sources → Summary**,
//! printed by `sensor-workbench summary`, and copied as text for a
//! paper's methods section.
use crate::model::{time_label, DatasetColumns, Revision, SENSOR};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DatasetSummary {
    pub sources: usize,
    pub readings: usize,
    /// The first and last reading of any source, in UTC milliseconds.
    pub span: Option<(i64, i64)>,
    /// The sources' logging time without gaps, added up.
    pub logged_ms: i64,
    /// Rows without a time, as in tables imported without a timestamp
    /// column; they count among `readings` but not in the span or logging
    /// time.
    pub untimed: usize,
    /// By monitor or sensor name, as the Sources table shows it.
    pub monitors: Vec<Group>,
    /// By schema ID and version, such as `particle-monitor v1`.
    pub schemas: Vec<Group>,
    pub time_zones: Vec<Group>,
    /// The columns read or calculated per reading, in dataset order.
    pub measurements: Vec<Measurement>,
}

/// Sources sharing one value, such as a monitor name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub sources: usize,
    pub readings: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measurement {
    /// The dataset column, such as `particle-monitor_PM2.5`.
    pub name: String,
    /// Its unit, empty when the schema gives none.
    pub unit: String,
    /// Whether it holds numbers rather than text.
    pub numeric: bool,
    /// Calculated per reading by the schema rather than read from files.
    pub calculated: bool,
    /// The sources that have it.
    pub sources: usize,
    /// The most common interval between its readings, in milliseconds,
    /// among the sources that have it, when it was worked out at scan.
    pub interval_ms: Option<i64>,
}

/// How much room the dataset's readings take on disk, as stored: Parquet
/// files in its working folder or embedded in its dataset file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiskUsage {
    pub bytes: u64,
    /// The data files holding them.
    pub files: usize,
}

impl DatasetSummary {
    pub fn new(revision: &Revision) -> Self {
        let mut summary = Self {
            sources: revision.sources.len(),
            ..Self::default()
        };
        let mut monitors = BTreeMap::<String, Group>::new();
        let mut schemas = BTreeMap::<(String, u32), Group>::new();
        let mut zones = BTreeMap::<String, Group>::new();
        for source in &revision.sources {
            let readings: usize = source.shards.iter().map(|shard| shard.rows).sum();
            summary.readings += readings;
            summary.logged_ms += source.length().unwrap_or(0);
            summary.untimed += source
                .shards
                .iter()
                .filter(|shard| shard.min.is_none())
                .map(|shard| shard.rows)
                .sum::<usize>();
            if let Some((start, end)) = source.bounds() {
                summary.span = Some(match summary.span {
                    Some((first, last)) => (first.min(start), last.max(end)),
                    None => (start, end),
                });
            }
            let monitor = source.tags.get(SENSOR).unwrap_or(&source.schema.id).clone();
            let schema = &source.schema;
            let zone = source.time_zone_label();
            add(&mut monitors, monitor.clone(), monitor, readings);
            add(
                &mut schemas,
                (schema.id.clone(), schema.version),
                format!("{} v{}", schema.id, schema.version),
                readings,
            );
            add(&mut zones, zone.clone(), zone, readings);
        }
        summary.monitors = monitors.into_values().collect();
        summary.schemas = schemas.into_values().collect();
        summary.time_zones = zones.into_values().collect();
        if revision.sources.is_empty() {
            return summary;
        }
        let columns = DatasetColumns::new(revision);
        for field in &columns.schema.fields {
            let mut sources = 0;
            let mut calculated = false;
            let mut intervals = BTreeMap::<i64, usize>::new();
            for source in &revision.sources {
                if let Some(original) = columns.original_field(source, &field.name) {
                    sources += 1;
                    if let Some(interval) = source
                        .field_cadence_ms
                        .as_ref()
                        .and_then(|cadence| cadence.get(original))
                        .filter(|&&interval| interval > 0)
                    {
                        *intervals.entry(*interval).or_default() += 1;
                    }
                } else if columns.calculated_field(source, &field.name).is_some() {
                    sources += 1;
                    calculated = true;
                }
            }
            if sources == 0 {
                // A metadata column, not a measurement.
                continue;
            }
            // The most common interval; the shorter one when tied.
            let interval_ms = intervals
                .iter()
                .max_by_key(|&(&interval, &count)| (count, std::cmp::Reverse(interval)))
                .map(|(&interval, _)| interval);
            summary.measurements.push(Measurement {
                name: field.name.clone(),
                unit: field.unit.clone(),
                numeric: matches!(field.kind, crate::model::Kind::Number),
                calculated,
                sources,
                interval_ms,
            });
        }
        summary
    }

    /// The summary as plain text, one fact per line, to paste into notes or
    /// a methods section.
    pub fn text(&self, disk: Option<DiskUsage>) -> String {
        let mut text = String::new();
        let _ = writeln!(
            text,
            "{} · {}",
            count(self.sources, "source", "sources"),
            count(self.readings, "reading", "readings")
        );
        if let Some(span) = self.span_label() {
            let _ = writeln!(text, "Time span: {span}");
        }
        if self.span.is_some() || self.untimed == 0 {
            let _ = writeln!(
                text,
                "Logged: {} in total, without gaps",
                crate::duration::display(self.logged_ms)
            );
        }
        if self.untimed > 0 {
            let _ = writeln!(text, "Without times: {}", self.untimed_label());
        }
        for (heading, groups) in [
            ("Monitors", &self.monitors),
            ("Schemas", &self.schemas),
            ("Time zones", &self.time_zones),
        ] {
            let _ = writeln!(text, "{heading}:");
            for group in groups {
                let _ = writeln!(text, "  {}", group.label());
            }
        }
        if !self.measurements.is_empty() {
            let _ = writeln!(text, "Measurements:");
            for measurement in &self.measurements {
                let _ = writeln!(text, "  {}", measurement.label(self.sources));
            }
        }
        if let Some(disk) = disk {
            let _ = writeln!(text, "On disk: {}", disk.label());
        }
        text
    }

    /// `2026-01-05 07:00 – 2026-01-06 04:57 UTC (0d 21:57:00)`.
    /// The rows without a time, as `12 rows (all)` when no row has one.
    pub fn untimed_label(&self) -> String {
        let rows = count(self.untimed, "row", "rows");
        if self.untimed == self.readings {
            format!("{rows} (all)")
        } else {
            rows
        }
    }

    pub fn span_label(&self) -> Option<String> {
        let (start, end, length) = self.span_parts()?;
        Some(format!("{start} – {end} UTC ({length})"))
    }

    /// The first and last reading in UTC, to the minute unless a reading is
    /// not on the minute, and the time between them.
    pub fn span_parts(&self) -> Option<(String, String, String)> {
        let (start, end) = self.span?;
        let minutes = |time: i64| {
            let label = time_label(time);
            match label.strip_suffix(":00.000") {
                Some(minute) => minute.to_owned(),
                None => label.trim_end_matches(".000").to_owned(),
            }
        };
        Some((
            minutes(start),
            minutes(end),
            crate::duration::display(end - start),
        ))
    }
}

/// Count a source of `readings` readings in the group `key`.
fn add<K: Ord>(groups: &mut BTreeMap<K, Group>, key: K, name: String, readings: usize) {
    let group = groups.entry(key).or_insert(Group {
        name,
        sources: 0,
        readings: 0,
    });
    group.sources += 1;
    group.readings += readings;
}

impl Group {
    /// `particle-monitor: 2 sources, 880 readings`.
    pub fn label(&self) -> String {
        format!(
            "{}: {}, {}",
            self.name,
            count(self.sources, "source", "sources"),
            count(self.readings, "reading", "readings")
        )
    }
}

impl Measurement {
    /// `particle-monitor_PM2.5 (µg/m³), every 3 min, 2 of 3 sources`.
    pub fn label(&self, all_sources: usize) -> String {
        format!("{}, {}", self.heading(), self.details(all_sources))
    }

    /// `particle-monitor_PM2.5 (µg/m³)`.
    pub fn heading(&self) -> String {
        if self.unit.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.unit)
        }
    }

    /// `every 3 min, 2 of 3 sources`.
    pub fn details(&self, all_sources: usize) -> String {
        let mut details = Vec::new();
        if !self.numeric {
            details.push("text".to_owned());
        }
        if self.calculated {
            details.push("calculated".to_owned());
        }
        if let Some(interval) = self.interval_ms {
            details.push(format!("every {}", interval_label(interval)));
        }
        details.push(if self.sources == all_sources {
            all(all_sources)
        } else {
            format!("{} of {all_sources} sources", self.sources)
        });
        details.join(", ")
    }
}

impl DiskUsage {
    pub fn of(workspace: &Path, revision: &Revision) -> anyhow::Result<Self> {
        let names: std::collections::BTreeSet<&str> = revision
            .sources
            .iter()
            .flat_map(|source| source.shards.iter().map(|shard| shard.file.as_str()))
            .collect();
        Ok(Self {
            bytes: crate::project::shard_sizes(workspace, names.iter().copied())?,
            files: names.len(),
        })
    }

    /// `3.4 MB of readings in 12 data files`.
    pub fn label(&self) -> String {
        format!(
            "{} of readings in {}",
            bytes_label(self.bytes),
            count(self.files, "data file", "data files")
        )
    }
}

/// `880 B`, `12 KB`, `3.4 MB`, `1.2 GB`, in units of 1024.
pub fn bytes_label(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.0} KB", value / KB)
    } else if value < KB * KB * KB {
        format!("{:.1} MB", value / (KB * KB))
    } else {
        format!("{:.1} GB", value / (KB * KB * KB))
    }
}

/// `3 min`, `15 s`, `1 h`, `90 s`, or a duration when it is not whole.
fn interval_label(millis: i64) -> String {
    match millis {
        m if m % 3_600_000 == 0 => format!("{} h", m / 3_600_000),
        m if m % 60_000 == 0 => format!("{} min", m / 60_000),
        m if m % 1_000 == 0 => format!("{} s", m / 1_000),
        m => format!("{m} ms"),
    }
}

/// `1 source`, `1,234 readings`.
pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", thousands(n), if n == 1 { one } else { many })
}

fn all(n: usize) -> String {
    match n {
        1 => "the only source".into(),
        2 => "both sources".into(),
        n => format!("all {n} sources"),
    }
}

/// `12,345`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_easily() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(bytes_label(880), "880 B");
        assert_eq!(bytes_label(12 * 1024), "12 KB");
        assert_eq!(bytes_label(3_565_158), "3.4 MB");
        assert_eq!(bytes_label(1_288_490_189), "1.2 GB");
        assert_eq!(interval_label(180_000), "3 min");
        assert_eq!(interval_label(3_600_000), "1 h");
        assert_eq!(interval_label(90_000), "90 s");
        assert_eq!(interval_label(1_500), "1500 ms");
    }
}
