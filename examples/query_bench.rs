//! Measure the same saved-view query pipeline used by the desktop table.
use anyhow::{bail, Context, Result};
use sensor_workbench::{
    dataset::{Condition, Value},
    project,
    query::ViewIndex,
    table_view::{Aggregation, OwnedFilter, Sort, Statistic, TableEdit, TableHistory, TableLayout},
};
use std::{path::Path, time::Instant};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let usage = "Usage: query_bench DOCUMENT NUMERIC_FIELD filter|sort|sort-scroll|aggregate";
    let path = args.next().context(usage)?;
    let field = args.next().context(usage)?;
    let operation = args.next().context(usage)?;
    let (doc, revision, _workspace) = project::open_document(Path::new(&path))?;
    let mut history = TableHistory::new(TableLayout::Full);
    match operation.as_str() {
        "filter" => history.push(TableEdit::AddFilter {
            filter: OwnedFilter {
                field: field.clone(),
                condition: Condition::Range {
                    min: Some(Value::Number(25.0)),
                    max: Some(Value::Number(75.0)),
                    include_missing: false,
                    time_only: false,
                },
            },
        })?,
        "sort" | "sort-scroll" => history.push(TableEdit::Sort {
            by: Some(Sort {
                field: field.clone(),
                descending: false,
            }),
        })?,
        "aggregate" => history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: Vec::new(),
                values: vec![field],
                statistics: vec![
                    Statistic::Count,
                    Statistic::Mean,
                    Statistic::Median,
                    Statistic::Std,
                ],
                time: None,
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?,
        _ => bail!("{usage}"),
    }
    let settings = history.settings()?;
    let start = Instant::now();
    let index = ViewIndex::new(&doc.workspace, &revision, &settings)?;
    let build = start.elapsed();
    println!(
        "{operation} rows={} columns={} prepare_ms={:.1}",
        index.row_count(),
        index.fields().len(),
        build.as_secs_f64() * 1000.
    );
    print_peak_rss("at preparation");
    if operation == "aggregate" {
        println!("{:?}", index.read(&doc.workspace, &revision, 0..1)?);
    } else if index.row_count() >= 256 {
        let pages = 20.min(index.row_count() / 256);
        let mut times = Vec::with_capacity(pages);
        for page in 0..pages {
            let offset = if operation == "sort-scroll" {
                (index.row_count() - pages * 256) / 2 + page * 256
            } else {
                (page * 104729) % (index.row_count() - 255)
            };
            let start = Instant::now();
            let rows = index.read_columns(
                &doc.workspace,
                &revision,
                offset..offset + 256,
                0..index.fields().len().min(12),
            )?;
            assert_eq!(rows.len(), 256);
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        let first = times[0];
        times.sort_unstable_by(f64::total_cmp);
        println!(
            "256-row page latency first={first:.1}ms p50={:.1}ms p95={:.1}ms",
            times[pages.div_ceil(2) - 1],
            times[(pages * 95).div_ceil(100) - 1]
        );
        print_peak_rss("after paging");
    }
    Ok(())
}

fn print_peak_rss(phase: &str) {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(hwm) = status.lines().find_map(|line| line.strip_prefix("VmHWM:")) {
            println!("Peak RSS {phase}: {}", hwm.trim());
        }
    }
}
