//! The demo dataset built into the app: particle monitors at two sites and
//! a climate logger in an Excel workbook, with saved views that the help
//! pages open and draw their figures from.

use crate::{
    dataset::{Condition, Value},
    ingest,
    model::{Config, Document, Revision},
    plot_view::{ErrorBand, PlotComponents, PlotEdit, PlotGeneral, PlotType},
    table_view::{
        Aggregation, ColumnEdit, ColumnKind, OwnedFilter, Sort, Statistic, TableEdit, TableHistory,
        TableLayout, TimeBasis, TimeBin, TimeUnit, WINDOW_START,
    },
};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The demo's files, by their path in the demo folder.
const FILES: &[(&str, &[u8])] = &[
    ("schemas.toml", include_bytes!("../demo/schemas.toml")),
    (
        "logs/site-a/room-1/particles.csv",
        include_bytes!("../demo/logs/site-a/room-1/particles.csv"),
    ),
    (
        "logs/site-a/room-1/weather.xlsx",
        include_bytes!("../demo/logs/site-a/room-1/weather.xlsx"),
    ),
    (
        "logs/site-b/room-1/particles.csv",
        include_bytes!("../demo/logs/site-b/room-1/particles.csv"),
    ),
];

/// The particle monitors' PM2.5 column in a Full View.
pub const PM25: &str = "particle-monitor_PM2.5";

/// A line plot of every PM2.5 reading, a line for each site.
pub const LINE_VIEW: &str = "Help: PM2.5 by site";
/// Hourly means of PM2.5 for each site, with their 95% confidence intervals.
pub const HOURLY_VIEW: &str = "Help: Hourly means";
/// A box plot of PM2.5 for each site.
pub const BOX_VIEW: &str = "Help: PM2.5 distribution";
/// A table with a calculated column, a filter and a sort.
pub const TABLE_VIEW: &str = "Help: Edited table";

/// Where the demo is unpacked: a folder of its own for this version of the
/// app, under the system's temporary folder.
pub fn folder() -> PathBuf {
    std::env::temp_dir().join(format!(
        "sensor-workbench-demo-{}",
        env!("CARGO_PKG_VERSION")
    ))
}

/// Unpack the demo into `folder`, scan it, and return it with its saved
/// views. Files already there with the same contents are left alone, so a
/// second opening reuses the scan cache.
pub fn open(folder: &Path) -> Result<(Document, Revision)> {
    for (path, bytes) in FILES {
        let path = folder.join(path);
        if std::fs::read(&path).ok().as_deref() != Some(*bytes) {
            std::fs::create_dir_all(path.parent().expect("demo files are in folders"))?;
            std::fs::write(&path, bytes)
                .with_context(|| format!("Could not write the demo to {}", path.display()))?;
        }
    }
    let config = Config::load(&folder.join("schemas.toml"))?;
    let cache = folder.join("cache");
    let revision = ingest::scan(&folder.join("logs"), &cache, &config)?;
    let mut document = Document::new(cache.canonicalize()?, revision.id.clone());
    for (name, history) in views()? {
        document.add_saved_table(name, history)?;
    }
    Ok((document, revision))
}

/// The demo's saved views, by name.
pub fn views() -> Result<Vec<(&'static str, TableHistory)>> {
    let plot = |edit| TableEdit::Plot { edit };
    let general = |plot_type, x: &str, y: &str| {
        plot(PlotEdit::General {
            settings: PlotGeneral {
                plot_type,
                x: vec![x.into()],
                y: vec![y.into()],
                ..PlotGeneral::default()
            },
        })
    };
    let by_site = || {
        plot(PlotEdit::Grouping {
            columns: ["site".to_owned()].into(),
        })
    };
    let history = |edits: Vec<TableEdit>| -> Result<TableHistory> {
        let mut history = TableHistory::new(TableLayout::Full);
        for edit in edits {
            history.push(edit)?;
        }
        Ok(history)
    };
    let hourly = Aggregation {
        group_by: vec!["site".into()],
        values: vec![PM25.into()],
        statistics: vec![Statistic::Mean, Statistic::CiLow, Statistic::CiHigh],
        time: Some(TimeBin {
            field: "timestamp".into(),
            amount: 1,
            unit: TimeUnit::Hour,
        }),
        calendar: None,
        completeness: None,
        time_basis: TimeBasis::SourceLocal,
        confidence: Aggregation::DEFAULT_CONFIDENCE,
    };
    Ok(vec![
        (
            LINE_VIEW,
            history(vec![general(PlotType::Line, "timestamp", PM25), by_site()])?,
        ),
        (
            HOURLY_VIEW,
            history(vec![
                TableEdit::Aggregate {
                    specification: hourly,
                },
                general(PlotType::Line, WINDOW_START, &format!("{PM25}_mean")),
                by_site(),
                plot(PlotEdit::Components {
                    settings: PlotComponents {
                        band: ErrorBand::Ci,
                        ..PlotComponents::default()
                    },
                }),
            ])?,
        ),
        (
            BOX_VIEW,
            history(vec![general(PlotType::Box, "site", PM25)])?,
        ),
        (
            TABLE_VIEW,
            history(vec![
                TableEdit::ColumnValues {
                    edit: ColumnEdit::Calculate {
                        target: "Hours".into(),
                        expression: "elapsed / hours(1)".into(),
                        kind: ColumnKind::Number,
                    },
                },
                TableEdit::Columns {
                    fields: Some(
                        ["identifier", "timestamp", "Hours", "site", PM25]
                            .map(str::to_owned)
                            .to_vec(),
                    ),
                },
                TableEdit::AddFilter {
                    filter: OwnedFilter {
                        field: "site".into(),
                        condition: Condition::SelectedCategories(
                            [Value::Text("site-a".into())].into(),
                        ),
                    },
                },
                TableEdit::Sort {
                    by: Some(Sort {
                        field: PM25.into(),
                        descending: true,
                    }),
                },
            ])?,
        ),
    ])
}
