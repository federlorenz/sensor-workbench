use sensor_workbench::{
    coverage::{compute, CoverageSettings},
    ingest,
    model::Config,
    query::CadenceOrigin,
    table_view::{TimeBasis, TimeUnit},
};
use std::{fs, path::Path};

/// Three monitors reading every ten minutes on 5 January 2026 (UTC): the
/// kitchen's from 09:00 to 11:50, missing 10:00 to 10:20 and with a blank
/// reading at 11:20; the bedroom's complete from 09:30 to 10:20; the hall's
/// from 09:00 to 11:50, missing the whole of 10:00.
fn three_monitors(root: &Path) -> anyhow::Result<()> {
    let write = |room: &str, minutes: Vec<u32>, blank: Option<u32>| -> anyhow::Result<()> {
        fs::create_dir_all(root.join("home").join(room))?;
        let mut body = String::from("timestamp,pm25\n");
        for minute in minutes {
            let value = if blank == Some(minute) { "" } else { "10" };
            body.push_str(&format!(
                "2026-01-05T{:02}:{:02}:00Z,{value}\n",
                minute / 60,
                minute % 60
            ));
        }
        fs::write(root.join("home").join(room).join("monitor.csv"), body)?;
        Ok(())
    };
    let every = |from: u32, to: u32| (from..=to).step_by(10).collect::<Vec<_>>();
    let kitchen = every(540, 710)
        .into_iter()
        .filter(|minute| !(600..630).contains(minute))
        .collect();
    write("kitchen", kitchen, Some(680))?;
    write("bedroom", every(570, 620), None)?;
    let hall = every(540, 590).into_iter().chain(every(660, 710)).collect();
    write("hall", hall, None)
}

#[test]
fn coverage_maps_each_monitors_windows() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    three_monitors(&root)?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let pm = "particle-monitor_PM2.5";
    let round = |value: Option<f64>| value.map(|value| (value * 100.0).round() / 100.0);
    let hourly = CoverageSettings {
        measurement: pm.into(),
        window_unit: TimeUnit::Hour,
        label_by: vec!["room".into()],
        time_basis: TimeBasis::Utc,
        ..CoverageSettings::default()
    };
    let coverage = compute(&workspace, &revision, &hourly)?;
    assert_eq!(
        coverage.window_names,
        ["2026-01-05 09:00", "2026-01-05 10:00", "2026-01-05 11:00"]
    );
    let rows: Vec<(&str, Vec<Option<f64>>)> = coverage
        .monitors
        .iter()
        .map(|monitor| {
            (
                monitor.label.as_str(),
                monitor.cells.iter().map(|cell| round(*cell)).collect(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("bedroom", vec![Some(100.0), Some(100.0), None]),
            // A window with no reading at all is 0%, not left out.
            ("hall", vec![Some(100.0), Some(0.0), Some(100.0)]),
            ("kitchen", vec![Some(100.0), Some(50.0), Some(83.33)]),
        ]
    );
    let hall = &coverage.monitors[1];
    assert_eq!(hall.counts, [6, 0, 6]);
    assert_eq!(hall.expected_in, [6.0, 6.0, 6.0]);
    assert_eq!((hall.readings, hall.expected), (12, Some(18.0)));
    assert_eq!(round(hall.percent), Some(66.67));
    assert_eq!(hall.windows(75), (3, 2));
    assert_eq!(
        hall.cadence,
        Some((600_000, CadenceOrigin::Measured)),
        "measured for the field at scan"
    );
    // The heatmap's cells are the windows within each span.
    let series = coverage.heatmap_series();
    let sensor_workbench::line_plot::SeriesData::Cells(cells) = &series.data else {
        panic!("cells");
    };
    assert_eq!(cells.len(), 8);

    // As CSV: a row per monitor, and one per window of each span.
    let summary = coverage.summary_csv()?;
    let mut lines = summary.lines();
    assert!(lines
        .next()
        .unwrap()
        .starts_with("monitor,identifier,first_reading_utc"));
    assert!(lines.next().unwrap().starts_with("bedroom,"));
    assert!(
        summary.contains(",2026-01-05T09:00:00.000Z,2026-01-05T11:50:00.000Z,600,measured,12,18,")
    );
    let windows = coverage.windows_csv()?;
    assert_eq!(windows.lines().count(), 1 + 8);
    assert!(windows.contains("hall,") && windows.contains(",2026-01-05 10:00:00,0,6,0,false"));

    // Any reading at all counts the kitchen's blank reading too, against its
    // rows' cadence.
    let any = CoverageSettings {
        measurement: String::new(),
        window_unit: TimeUnit::Day,
        ..hourly.clone()
    };
    let coverage = compute(&workspace, &revision, &any)?;
    assert_eq!(coverage.window_names, ["2026-01-05"]);
    let kitchen = &coverage.monitors[2];
    assert_eq!(kitchen.label, "kitchen");
    assert_eq!(round(kitchen.percent), Some(83.33));
    assert_eq!(
        kitchen.cadence.map(|(_, origin)| origin),
        Some(CadenceOrigin::Monitor)
    );

    // Only the monitors a source column picks, named by identifier without
    // label columns.
    let picked = CoverageSettings {
        filter_column: "room".into(),
        filter_values: vec!["hall".into(), "bedroom".into()],
        label_by: Vec::new(),
        ..hourly.clone()
    };
    let coverage = compute(&workspace, &revision, &picked)?;
    assert_eq!(coverage.monitors.len(), 2);
    assert!(coverage
        .monitors
        .iter()
        .all(|monitor| monitor.label == monitor.identifier));
    // Too many windows are refused.
    let seconds = CoverageSettings {
        window_unit: TimeUnit::Second,
        ..hourly
    };
    let error = compute(&workspace, &revision, &seconds).unwrap_err();
    assert!(error.to_string().contains("wider window"), "{error}");
    Ok(())
}

#[test]
fn coverage_settings_are_saved_with_their_views() -> anyhow::Result<()> {
    use sensor_workbench::model::{Document, ViewPane};
    let mut doc = Document::new("workspace".into(), "revision".into());
    let view = doc.add_view(ViewPane::Coverage)?;
    assert_eq!(doc.coverage_settings(view), CoverageSettings::default());
    let settings = CoverageSettings {
        measurement: "particle-monitor_PM2.5".into(),
        window_unit: TimeUnit::Hour,
        minimum_percent: 90,
        ..CoverageSettings::default()
    };
    doc.set_coverage_settings(view, settings.clone())?;
    assert!(doc
        .set_coverage_settings(
            view,
            CoverageSettings {
                minimum_percent: 101,
                ..CoverageSettings::default()
            }
        )
        .is_err());
    doc.save_view(view, "Hourly PM", false)?;
    let loaded = doc.load_view("Hourly PM")?;
    assert_ne!(loaded, view);
    assert_eq!(doc.coverage_settings(loaded), settings);
    // Kept through saving the document.
    let text = serde_json::to_string(&doc)?;
    let reopened: Document = serde_json::from_str(&text)?;
    assert_eq!(reopened.coverage_settings(loaded), settings);
    // A coverage saved before it had settings opens with the defaults.
    let older = text.replace("saved_coverage_settings", "unknown_settings");
    let mut older: Document = serde_json::from_str(&older)?;
    let opened = older.load_view("Hourly PM")?;
    assert_eq!(older.coverage_settings(opened), CoverageSettings::default());
    doc.delete_saved_view("Hourly PM")?;
    assert!(doc.load_view("Hourly PM").is_err());
    Ok(())
}

#[test]
fn coverage_finds_gaps_and_takes_the_two_level_rule() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    three_monitors(&root)?;
    // An attic monitor whose rows are out of time order, with 90 minutes
    // between 09:10 and 10:40.
    fs::create_dir_all(root.join("home/attic"))?;
    fs::write(
        root.join("home/attic/monitor.csv"),
        "timestamp,pm25\n2026-01-05T10:50:00Z,1\n2026-01-05T09:00:00Z,1\n\
         2026-01-05T10:40:00Z,1\n2026-01-05T09:10:00Z,1\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let daily = CoverageSettings {
        measurement: "particle-monitor_PM2.5".into(),
        label_by: vec!["room".into()],
        time_basis: TimeBasis::Utc,
        ..CoverageSettings::default()
    };
    let coverage = compute(&workspace, &revision, &daily)?;
    let by_label = |label: &str| {
        coverage
            .monitors
            .iter()
            .find(|monitor| monitor.label == label)
            .unwrap()
    };
    let minutes = |gap: Option<(i64, i64)>| gap.map(|(start, end)| (end - start) / 60_000);
    // The hall's 70 minutes without a reading make a gap of an hour or more;
    // the kitchen's longest is 40 minutes, its blank reading not counting.
    assert_eq!(
        (by_label("hall").gaps, minutes(by_label("hall").longest_gap)),
        (1, Some(70))
    );
    assert_eq!(
        (
            by_label("kitchen").gaps,
            minutes(by_label("kitchen").longest_gap)
        ),
        (0, Some(40))
    );
    assert_eq!(minutes(by_label("bedroom").longest_gap), Some(10));
    // Read in time order though its rows are not.
    let attic = by_label("attic");
    assert_eq!((attic.gaps, minutes(attic.longest_gap)), (1, Some(90)));
    let listed: Vec<(&str, &str, &str)> = coverage
        .gaps
        .iter()
        .map(|gap| {
            (
                coverage.monitors[gap.monitor].label.as_str(),
                gap.start_shown.as_str(),
                gap.end_shown.as_str(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("attic", "2026-01-05 09:10:00", "2026-01-05 10:40:00"),
            ("hall", "2026-01-05 09:50:00", "2026-01-05 11:00:00"),
        ]
    );
    let csv = coverage.gaps_csv()?;
    assert!(
        csv.contains("hall,")
            && csv.ends_with(",2026-01-05T09:50:00.000Z,2026-01-05T11:00:00.000Z,4200\n")
    );
    // A shorter shortest gap finds the kitchen's too.
    let shorter = CoverageSettings {
        gap_minutes: 30,
        ..daily.clone()
    };
    let coverage = compute(&workspace, &revision, &shorter)?;
    assert_eq!(coverage.gaps.len(), 3);

    // Two levels: a day counts the share of its hours with 75% of their
    // readings. The hall's and kitchen's 10:00 fail, two of three hours;
    // the attic has two of six readings in each of its hours.
    let two_level = CoverageSettings {
        two_level: true,
        ..daily.clone()
    };
    let coverage = compute(&workspace, &revision, &two_level)?;
    type Row<'a> = (&'a str, Vec<(usize, usize)>, Option<f64>);
    let inner: Vec<Row> = coverage
        .monitors
        .iter()
        .map(|monitor| {
            (
                monitor.label.as_str(),
                monitor.inner.clone(),
                monitor.cells[0].map(|cell| (cell * 100.0).round() / 100.0),
            )
        })
        .collect();
    assert_eq!(
        inner,
        [
            ("attic", vec![(0, 2)], Some(0.0)),
            ("bedroom", vec![(2, 2)], Some(100.0)),
            ("hall", vec![(2, 3)], Some(66.67)),
            ("kitchen", vec![(2, 3)], Some(66.67)),
        ]
    );
    assert_eq!(coverage.monitors[1].windows(75), (1, 1));
    assert_eq!(coverage.monitors[2].windows(75), (1, 0));
    // The inner window must divide the window.
    let wrong = CoverageSettings {
        inner_unit: TimeUnit::Week,
        ..two_level
    };
    assert!(compute(&workspace, &revision, &wrong).is_err());
    Ok(())
}
