//! The dataset summary on Sources: what the demo holds, as numbers and as
//! text, and its size on disk whether read from a working folder or a
//! saved dataset file.
use sensor_workbench::{
    demo, project,
    summary::{DatasetSummary, DiskUsage, Group, Measurement},
};

fn group(name: &str, sources: usize, readings: usize) -> Group {
    Group {
        name: name.into(),
        sources,
        readings,
    }
}

#[test]
fn the_demo_is_summarized() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let summary = DatasetSummary::new(&revision);
    assert_eq!((summary.sources, summary.readings), (4, 1155));
    // 2026-01-05 07:00 to 2026-01-06 04:57 UTC.
    assert_eq!(summary.span, Some((1_767_596_400_000, 1_767_675_420_000)));
    assert_eq!(summary.logged_ms, 2 * 79_020_000 + 71_100_000 + 2_910_000);
    assert_eq!(
        summary.monitors,
        [
            group("climate-monitor", 1, 80),
            group("gps-logger", 1, 195),
            group("particle-monitor", 2, 880)
        ]
    );
    assert_eq!(
        summary.schemas,
        [
            group("climate-monitor v1", 1, 80),
            group("gps-logger v1", 1, 195),
            group("particle-monitor v1", 2, 880)
        ]
    );
    assert_eq!(summary.time_zones, [group("UTC", 4, 1155)]);
    let pm = |name: &str, unit: &str, numeric, sources, interval_ms| Measurement {
        name: name.into(),
        unit: unit.into(),
        numeric,
        calculated: false,
        sources,
        interval_ms: Some(interval_ms),
    };
    // Metadata columns such as `site` are not measurements.
    assert_eq!(
        summary.measurements,
        [
            pm("climate-monitor_Temperature", "°C", true, 1, 900_000),
            pm("climate-monitor_Humidity", "%", true, 1, 900_000),
            pm("gps-logger_Latitude", "°", true, 1, 15_000),
            pm("gps-logger_Longitude", "°", true, 1, 15_000),
            pm("gps-logger_PM2.5", "µg/m³", true, 1, 15_000),
            pm("particle-monitor_PM2.5", "µg/m³", true, 2, 180_000),
            pm("particle-monitor_Temperature", "°C", true, 2, 180_000),
            Measurement {
                interval_ms: None,
                ..pm("particle-monitor_Status", "", false, 2, 0)
            },
        ]
    );

    let disk = DiskUsage::of(&document.workspace, &revision)?;
    assert_eq!(disk.files, 4);
    assert!(disk.bytes > 1_000, "{disk:?}");
    let text = summary.text(Some(disk));
    for line in [
        "4 sources · 1,155 readings\n",
        "Time span: 2026-01-05 07:00 – 2026-01-06 04:57 UTC (0d 21:57:00)\n",
        "Logged: 2d 16:27:30 in total, without gaps\n",
        "Monitors:\n  climate-monitor: 1 source, 80 readings\n  gps-logger: 1 source, 195 readings\n  particle-monitor: 2 sources, 880 readings\n",
        "Schemas:\n  climate-monitor v1: 1 source, 80 readings\n",
        "Time zones:\n  UTC: 4 sources, 1,155 readings\n",
        "  particle-monitor_PM2.5 (µg/m³), every 3 min, 2 of 4 sources\n",
        "  particle-monitor_Status, text, 2 of 4 sources\n",
        "On disk: ",
    ] {
        assert!(text.contains(line), "{line:?} not in\n{text}");
    }

    // Saved and opened again, its readings are read from the dataset file
    // and take the same room.
    let saved = temp.path().join("demo.swb");
    project::save(&saved, &document, &revision)?;
    let (reopened, revision, _workspace) = project::open(&saved)?;
    assert_eq!(DiskUsage::of(&reopened.workspace, &revision)?, disk);
    assert_eq!(DatasetSummary::new(&revision), summary);
    Ok(())
}
