//! The demo dataset built into the app: particle monitors at two sites, a
//! climate logger in an Excel workbook and a walk with a GPS-logging
//! monitor, with saved views and combined figures that the help pages open
//! and draw their figures from.

use crate::{
    combined::{
        FigureEdit, FigureHistory, FigureLegend, FigureMode, FigureOptions, FigurePart, PartLabels,
    },
    dataset::{Condition, Value},
    ingest,
    model::{Config, Document, Revision},
    plot_view::{
        BarStatistic, ErrorBand, ErrorBars, EventSettings, EventSource, MapMarks, PlotComponents,
        PlotEdit, PlotGeneral, PlotPanel, PlotType, ScatterFit,
    },
    table_view::{
        Aggregation, CalendarComponent, CalendarGrouping, ColumnEdit, ColumnKind, OwnedFilter,
        Sort, Statistic, TableEdit, TableHistory, TableLayout, TimeBasis, TimeBin, TimeUnit,
        WINDOW_START,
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
    (
        "logs/site-a/walk/gps.csv",
        include_bytes!("../demo/logs/site-a/walk/gps.csv"),
    ),
];

/// Files for **Import CSV or Excel…**, by name: kept outside the scanned
/// logs.
pub const IMPORTS: &[(&str, &[u8])] = &[(
    "households.csv",
    include_bytes!("../demo/imports/households.csv"),
)];

/// The particle monitors' PM2.5 column in a Full View.
pub const PM25: &str = "particle-monitor_PM2.5";
/// The particle monitors' temperature column in a Full View.
pub const MONITOR_TEMPERATURE: &str = "particle-monitor_Temperature";
/// The climate logger's temperature column in a Full View.
pub const ROOM_TEMPERATURE: &str = "climate-monitor_Temperature";
/// The GPS logger's latitude column in a Full View.
pub const WALK_LATITUDE: &str = "gps-logger_Latitude";
/// The GPS logger's longitude column in a Full View.
pub const WALK_LONGITUDE: &str = "gps-logger_Longitude";
/// The GPS logger's PM2.5 column in a Full View.
pub const WALK_PM25: &str = "gps-logger_PM2.5";

/// A line plot of every PM2.5 reading, a line for each site.
pub const LINE_VIEW: &str = "Help: PM2.5 by site";
/// Hourly means of PM2.5 for each site, with their 95% confidence intervals.
pub const HOURLY_VIEW: &str = "Help: Hourly means";
/// PM2.5 against the monitors' own temperature, with a fitted line per site.
pub const SCATTER_VIEW: &str = "Help: PM2.5 against temperature";
/// A box plot of PM2.5 for each site.
pub const BOX_VIEW: &str = "Help: PM2.5 distribution";
/// Mean PM2.5 for each site, with 95% confidence intervals.
pub const BAR_VIEW: &str = "Help: Mean PM2.5 by site";
/// A histogram of PM2.5 for each site.
pub const HISTOGRAM_VIEW: &str = "Help: PM2.5 histogram";
/// Mean PM2.5 by hour of day as a heatmap of hour against site.
pub const HEATMAP_VIEW: &str = "Help: Hourly heatmap";
/// Each hour's mean PM2.5 at both sites, one line per hour.
pub const PAIRED_VIEW: &str = "Help: Hours at both sites";
/// PM2.5 around the evening's rise above 20 µg/m³ at each site.
pub const EVENTS_VIEW: &str = "Help: PM2.5 events";
/// PM2.5 in a panel for each site.
pub const PANEL_VIEW: &str = "Help: Panels by site";
/// The climate logger's room temperature, for the overlay figure.
pub const TEMPERATURE_VIEW: &str = "Help: Room temperature";
/// The walk's track on a map, coloured by its PM2.5, with a scale bar.
pub const MAP_VIEW: &str = "Help: Walk map";
/// A table with a calculated column, a filter and a sort.
pub const TABLE_VIEW: &str = "Help: Edited table";
/// Three of the views above in one figure's grid, labelled (a) to (c).
pub const GRID_FIGURE: &str = "Help: Figure grid";
/// PM2.5 and room temperature on shared axes, with a second Y axis.
pub const OVERLAY_FIGURE: &str = "Help: Figure overlay";

/// Where the demo is unpacked: a folder of its own for this version of the
/// app, under the system's temporary folder.
pub fn folder() -> PathBuf {
    std::env::temp_dir().join(format!(
        "sensor-workbench-demo-{}",
        env!("CARGO_PKG_VERSION")
    ))
}

/// Unpack the demo's import file `name` into `folder`, and return its path.
pub fn import_file(folder: &Path, name: &str) -> Result<PathBuf> {
    let (_, bytes) = IMPORTS
        .iter()
        .find(|(file, _)| *file == name)
        .with_context(|| format!("The demo has no file {name}"))?;
    let path = folder.join("imports").join(name);
    if std::fs::read(&path).ok().as_deref() != Some(*bytes) {
        std::fs::create_dir_all(folder.join("imports"))?;
        std::fs::write(&path, bytes)
            .with_context(|| format!("Could not write the demo to {}", path.display()))?;
    }
    Ok(path)
}

/// Write the demo's logfiles and `schemas.toml` into `folder`, unless they
/// are there already.
pub fn unpack(folder: &Path) -> Result<()> {
    for (path, bytes) in FILES {
        let path = folder.join(path);
        if std::fs::read(&path).ok().as_deref() != Some(*bytes) {
            std::fs::create_dir_all(path.parent().expect("demo files are in folders"))?;
            std::fs::write(&path, bytes)
                .with_context(|| format!("Could not write the demo to {}", path.display()))?;
        }
    }
    Ok(())
}

/// Unpack the demo into `folder`, scan it, and return it with its saved
/// views and figures. Files already there with the same contents are left
/// alone, so a second opening reuses the scan cache.
pub fn open(folder: &Path) -> Result<(Document, Revision)> {
    unpack(folder)?;
    let config = Config::load(&folder.join("schemas.toml"))?;
    let cache = folder.join("cache");
    let revision = ingest::scan(&folder.join("logs"), &cache, &config)?;
    let mut document = Document::new(cache.canonicalize()?, revision.id.clone());
    for (name, history) in views()? {
        document.add_saved_table(name, history)?;
    }
    for (name, history) in figures()? {
        document.add_saved_figure(name, history)?;
    }
    Ok((document, revision))
}

fn plot(edit: PlotEdit) -> TableEdit {
    TableEdit::Plot { edit }
}

fn general(plot_type: PlotType, x: &str, y: &str) -> TableEdit {
    plot(PlotEdit::General {
        settings: PlotGeneral {
            plot_type,
            x: vec![x.into()],
            y: vec![y.into()],
            ..PlotGeneral::default()
        },
    })
}

fn grouping(columns: &[&str]) -> TableEdit {
    plot(PlotEdit::Grouping {
        columns: columns.iter().map(|column| (*column).to_owned()).collect(),
    })
}

fn components(settings: PlotComponents) -> TableEdit {
    plot(PlotEdit::Components {
        settings: Box::new(settings),
    })
}

fn history(edits: Vec<TableEdit>) -> Result<TableHistory> {
    let mut history = TableHistory::new(TableLayout::Full);
    for edit in edits {
        history.push(edit)?;
    }
    Ok(history)
}

/// Hourly mean PM2.5 at each site, with its confidence interval.
fn hourly() -> TableEdit {
    TableEdit::Aggregate {
        specification: Aggregation {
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
            events: None,
            threshold: None,
            time_basis: TimeBasis::SourceLocal,
            confidence: Aggregation::DEFAULT_CONFIDENCE,
            empty_windows: false,
        },
    }
}

/// The demo's saved views, by name.
pub fn views() -> Result<Vec<(&'static str, TableHistory)>> {
    let mean = format!("{PM25}_mean");
    Ok(vec![
        (
            LINE_VIEW,
            history(vec![
                general(PlotType::Line, "timestamp", PM25),
                grouping(&["site"]),
            ])?,
        ),
        (
            HOURLY_VIEW,
            history(vec![
                hourly(),
                general(PlotType::Line, WINDOW_START, &mean),
                grouping(&["site"]),
                components(PlotComponents {
                    band: ErrorBand::Ci,
                    ..PlotComponents::default()
                }),
            ])?,
        ),
        (
            SCATTER_VIEW,
            history(vec![
                general(PlotType::Scatter, MONITOR_TEMPERATURE, PM25),
                grouping(&["site"]),
                components(PlotComponents {
                    fit: ScatterFit::Linear,
                    fit_summary: true,
                    ..PlotComponents::default()
                }),
            ])?,
        ),
        (
            BOX_VIEW,
            history(vec![general(PlotType::Box, "site", PM25)])?,
        ),
        (
            BAR_VIEW,
            history(vec![
                general(PlotType::Bar, "site", PM25),
                components(PlotComponents {
                    statistic: BarStatistic::Mean,
                    error_bars: ErrorBars::Ci95,
                    ..PlotComponents::default()
                }),
            ])?,
        ),
        (
            HISTOGRAM_VIEW,
            history(vec![
                general(PlotType::Histogram, "timestamp", PM25),
                grouping(&["site"]),
            ])?,
        ),
        (
            HEATMAP_VIEW,
            history(vec![
                TableEdit::Aggregate {
                    specification: Aggregation {
                        group_by: vec!["site".into()],
                        values: vec![PM25.into()],
                        statistics: vec![Statistic::Mean],
                        time: None,
                        calendar: Some(CalendarGrouping {
                            field: "timestamp".into(),
                            components: vec![CalendarComponent::HourOfDay],
                        }),
                        completeness: None,
                        events: None,
                        threshold: None,
                        time_basis: TimeBasis::SourceLocal,
                        confidence: Aggregation::DEFAULT_CONFIDENCE,
                        empty_windows: false,
                    },
                },
                plot(PlotEdit::General {
                    settings: PlotGeneral {
                        plot_type: PlotType::Heatmap,
                        x: vec!["hour_of_day".into()],
                        y: vec![mean.clone()],
                        rows: vec!["site".into()],
                        ..PlotGeneral::default()
                    },
                }),
            ])?,
        ),
        (
            PAIRED_VIEW,
            history(vec![
                hourly(),
                plot(PlotEdit::General {
                    settings: PlotGeneral {
                        plot_type: PlotType::Paired,
                        x: vec!["site".into()],
                        y: vec![mean.clone()],
                        rows: vec![WINDOW_START.into()],
                        ..PlotGeneral::default()
                    },
                }),
            ])?,
        ),
        (
            EVENTS_VIEW,
            history(vec![
                general(PlotType::Events, "timestamp", PM25),
                components(PlotComponents {
                    events: EventSettings {
                        source: EventSource::Level,
                        level: "20".into(),
                        // With two events, a 95% interval is very wide.
                        band: ErrorBand::Sd,
                        ..EventSettings::default()
                    },
                    ..PlotComponents::default()
                }),
            ])?,
        ),
        (
            PANEL_VIEW,
            history(vec![
                general(PlotType::Line, "timestamp", PM25),
                grouping(&["site"]),
                plot(PlotEdit::Panel {
                    settings: PlotPanel {
                        enabled: true,
                        variables: vec!["site".into()],
                        columns: Some(1),
                        order: Vec::new(),
                    },
                }),
            ])?,
        ),
        (
            TEMPERATURE_VIEW,
            history(vec![general(PlotType::Line, "timestamp", ROOM_TEMPERATURE)])?,
        ),
        (
            MAP_VIEW,
            history(vec![
                plot(PlotEdit::General {
                    settings: PlotGeneral {
                        plot_type: PlotType::Map,
                        x: vec![WALK_LONGITUDE.into()],
                        y: vec![WALK_LATITUDE.into()],
                        color: vec![WALK_PM25.into()],
                        ..PlotGeneral::default()
                    },
                }),
                components(PlotComponents {
                    map_marks: MapMarks::Tracks,
                    ..PlotComponents::default()
                }),
            ])?,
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

/// The demo's saved combined figures, by name, made from its views.
pub fn figures() -> Result<Vec<(&'static str, FigureHistory)>> {
    let views = views()?;
    let part = |name: &str| -> FigurePart {
        let (_, history) = views
            .iter()
            .find(|(view, _)| *view == name)
            .expect("a demo view");
        FigurePart::from_history(name.trim_start_matches("Help: "), history)
    };
    let mut wide = part(LINE_VIEW);
    wide.span = 2;
    let mut grid = FigureHistory::combine(
        vec![wide, part(BOX_VIEW), part(BAR_VIEW)],
        FigureOptions {
            labels: PartLabels::LettersAndTitles,
            ..FigureOptions::default()
        },
    )?;
    // Two columns: the line plot across the top, the others below it, each
    // with its own legend.
    let mut parts = grid.settings().parts;
    parts.columns = Some(2);
    grid.apply(FigureEdit::Parts { parts })?;
    grid.apply(FigureEdit::Legend {
        legend: FigureLegend {
            per_part: true,
            ..FigureLegend::default()
        },
    })?;
    let overlay = FigureHistory::combine(
        vec![part(LINE_VIEW), part(TEMPERATURE_VIEW)],
        FigureOptions {
            mode: FigureMode::Overlay,
            ..FigureOptions::default()
        },
    )?;
    Ok(vec![(GRID_FIGURE, grid), (OVERLAY_FIGURE, overlay)])
}
