//! Stove use monitor (SUMs) export zips: one source per mission.
use sensor_workbench::{
    dataset::Value,
    ingest::{self, ProcessorQuestion, ScanCancellation, ScanCancelled, ScanOptions},
    model::*,
    query::ViewIndex,
    table_view::{TableHistory, TableLayout},
};
use std::{collections::BTreeSet, fs, io::Write, path::Path};

const SCHEMA: &str = r#"
tag_levels = ["site"]

[[schemas]]
id = "sums"
version = 1
timestamp = "timestamp"
sampling_seconds = 300

[schemas.sums_export]
tag_columns = [
  { name = "fuel", values = ["lpg", "charcoal", "firewood"] },
  { name = "household", pattern = "^[0-9]+$" },
]
events = { column = "cooking" }

[[schemas.fields]]
name = "dot_temperature"
source = "ch0_temperature"
kind = "number"
unit = "°C"

[[schemas.fields]]
name = "power"
source = "ch1_power"
kind = "number"
optional = true

[[schemas.fields]]
name = "cooking"
source = "cooking"
kind = "number"
optional = true
"#;

const MISSIONS: &str = "mission_id,mission_name,meter_name,device_id,sample_interval,start_time,stop_time,notes,campaign,creator_username,organization_name,metric_count,last_metric_at,last_data_transfer_at\n\
aaaa0001-0000-0000-0000-CC78AB77F775,Dot-3772 | 2025-04-23 11:35,Dot-3772,CC:78:AB:77:F7:75,300,2025-04-23 09:35:36+00,,\"Stove, new\",Rwanda,bof,Org,6,,2025-05-13 12:15:37+00\n\
bbbb0002-0000-0000-0000-CC78AB6E0582,Dot-0582 | 2025-04-24 08:00,Dot-0582,CC:78:AB:6E:05:82,300,2025-04-24 08:00:00+00,,,Rwanda,bof,Org,3,,2025-05-13 12:16:00+00\n\
cccc0003-0000-0000-0000-CC78AB6E0583,Dot-0583 | 2025-04-25 08:00,Dot-0583,CC:78:AB:6E:05:83,300,2025-04-25 08:00:00+00,,,Rwanda,bof,Org,0,,\n";

const TAGS: &str = "mission_id,tag\n\
aaaa0001-0000-0000-0000-CC78AB77F775,lpg\n\
aaaa0001-0000-0000-0000-CC78AB77F775,1103\n\
aaaa0001-0000-0000-0000-CC78AB77F775,campaign:rwanda\n\
bbbb0002-0000-0000-0000-CC78AB6E0582,charcoal\n";

const SENSORS: &str = "id,measure_name,unit,technology\n\
1,temperature,Celsius,k-type thermocouple\n\
5,power,Watt,current shunt and voltage tap\n";

/// Mission A: readings every 5 minutes from 10:00, written out of order, in
/// both timestamp spellings, with a repeated time and a second channel.
fn mission_a() -> String {
    let reading = |channel: u8, sensor: u8, time: &str, value: f64| {
        format!(
            r#"{{"channel":{channel},"sensor_type_id":{sensor},"mission_id":"aaaa0001-0000-0000-0000-CC78AB77F775","download_time":"2025-05-13T12:15:33.000000000Z","start_time":"2025-04-23T10:00:00.000000000Z","timestamp":"{time}","value":{value},"created_at":"2025-05-13T10:30:04.621021000Z"}}"#
        )
    };
    let readings = [
        reading(0, 1, "2025-04-23T10:10:00+00:00", 30.0),
        reading(0, 1, "2025-04-23T10:00:00.000000000Z", 20.0),
        reading(0, 1, "2025-04-23T10:05:00.000000000Z", 25.5),
        reading(0, 1, "2025-04-23T10:15:00.000000000Z", 40.0),
        reading(0, 1, "2025-04-23T10:20:00.000000000Z", 35.0),
        reading(0, 1, "2025-04-23T10:25:00.000000000Z", 22.0),
        // A repeated time keeps its first reading.
        reading(0, 1, "2025-04-23T10:25:00+00:00", 99.0),
        reading(1, 5, "2025-04-23T10:05:00.000000000Z", 1200.0),
    ];
    format!("[{}]", readings.join(","))
}

/// Mission B, in the older CSV form of a metrics file.
const MISSION_B: &str = "channel,sensor_type_id,timestamp,value\n\
0,1,2025-04-24T08:00:00Z,18.25\n\
0,1,2025-04-24T08:05:00Z,19\n\
0,1,2025-04-24T08:10:00Z,\n";

/// Events: p1 marks A from 10:05 up to 10:15, and p2 from 10:20 to 10:30.
const EVENTS: &str = "mission_id,processor_name,model_name,event_kind,start_time,stop_time\n\
aaaa0001-0000-0000-0000-CC78AB77F775,p1,FireFinder+,cooking,2025-04-23T10:05:00Z,2025-04-23T10:15:00Z\n\
aaaa0001-0000-0000-0000-CC78AB77F775,p2,FireFinder+,cooking,2025-04-23T10:20:00Z,2025-04-23T10:30:00Z\n\
aaaa0001-0000-0000-0000-CC78AB77F775,p2,FireFinder+,cooking,2025-04-23T10:08:00Z,2025-04-23T10:12:00Z\n";

fn gzip(text: &str) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

fn write_zip(path: &Path, entries: &[(&str, Vec<u8>)]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in entries {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn export(path: &Path, events: &str) {
    write_zip(
        path,
        &[
            ("missions.csv", MISSIONS.into()),
            ("tags.csv", TAGS.into()),
            ("sensors.csv", SENSORS.into()),
            ("events.csv", events.into()),
            ("mission_logs.csv", "mission_id\n".into()),
            (
                "metrics/aaaa0001-0000-0000-0000-CC78AB77F775.json.gz",
                gzip(&mission_a()),
            ),
            (
                "metrics/bbbb0002-0000-0000-0000-CC78AB6E0582.csv",
                MISSION_B.into(),
            ),
        ],
    );
}

fn config(dir: &Path, toml: &str) -> Config {
    let path = dir.join("sums.toml");
    fs::write(&path, toml).unwrap();
    Config::load(&path).unwrap()
}

fn scan(root: &Path, cache: &Path, config: &Config, options: ScanOptions) -> Revision {
    ingest::scan_with_options(
        root,
        cache,
        config,
        options,
        &ScanCancellation::default(),
        |_| {},
    )
    .unwrap()
}

fn source<'a>(revision: &'a Revision, mission: &str) -> &'a Source {
    revision
        .sources
        .iter()
        .find(|source| source.sheet.as_deref() == Some(mission))
        .unwrap_or_else(|| panic!("no source for {mission}"))
}

/// Each mission's readings as (time, temperature, power, cooking), by time.
fn readings(cache: &Path, revision: &Revision, mission: &str) -> Vec<(i64, Value, Value, Value)> {
    let history = TableHistory::new(TableLayout::Full);
    let index = ViewIndex::new(cache, revision, &history.settings().unwrap()).unwrap();
    let fields = index.fields().to_vec();
    let column = |name: &str| {
        fields
            .iter()
            .position(|field| field == name)
            .unwrap_or_else(|| panic!("no column {name} in {fields:?}"))
    };
    let (id, time, temperature, power, cooking) = (
        column("mission_id"),
        column("timestamp"),
        column("sums_dot_temperature"),
        column("sums_power"),
        column("sums_cooking"),
    );
    let mut rows: Vec<_> = index
        .read_columns(cache, revision, 0..index.row_count(), 0..fields.len())
        .unwrap()
        .into_iter()
        .filter(|row| row[id] == Value::Text(mission.into()))
        .map(|row| {
            let Value::Timestamp(time) = row[time] else {
                panic!("timestamp {:?}", row[time]);
            };
            (
                time,
                row[temperature].clone(),
                row[power].clone(),
                row[cooking].clone(),
            )
        })
        .collect();
    rows.sort_by_key(|row| row.0);
    rows
}

const A: &str = "aaaa0001-0000-0000-0000-CC78AB77F775";
const B: &str = "bbbb0002-0000-0000-0000-CC78AB6E0582";
const T0: i64 = 1_745_402_400_000; // 2025-04-23T10:00:00Z
const MINUTE: i64 = 60_000;

#[test]
fn missions_become_sources_with_metadata_readings_and_events() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("logs");
    export(&root.join("kigali").join("export.zip"), EVENTS);
    // A zip that is not an export is passed over without an issue.
    write_zip(
        &root.join("kigali").join("photos.zip"),
        &[("photo.txt", b"x".to_vec())],
    );
    let config = config(temp.path(), SCHEMA);
    let cache = temp.path().join("cache");
    let asked = std::sync::Mutex::new(Vec::new());
    let choose = |question: &ProcessorQuestion| -> anyhow::Result<Vec<String>> {
        asked.lock().unwrap().push(question.clone());
        Ok(vec!["p1".to_owned()])
    };
    let revision = scan(
        &root,
        &cache,
        &config,
        ScanOptions {
            choose_processors: Some(&choose),
            ..ScanOptions::default()
        },
    );
    assert!(revision.issues.is_empty(), "{:?}", revision.issues);
    // The mission without a metrics file gives no source.
    assert_eq!(revision.sources.len(), 2);

    // Several processors: the scan asked, with counts, before importing.
    let asked = asked.into_inner().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path, "kigali/export.zip");
    let counts: Vec<_> = asked[0]
        .processors
        .iter()
        .map(|p| (p.name.as_str(), p.events, p.missions))
        .collect();
    assert_eq!(counts, [("p1", 1, 1), ("p2", 2, 1)]);

    let a = source(&revision, A);
    assert_eq!(a.path, "kigali/export.zip");
    for (name, value) in [
        ("site", "kigali"),
        ("mission_id", A),
        ("meter_name", "Dot-3772"),
        ("device_id", "CC:78:AB:77:F7:75"),
        ("sample_interval", "300"),
        ("mission_start", "2025-04-23 09:35:36+00"),
        ("notes", "Stove, new"),
        ("tags", "lpg, 1103, campaign:rwanda"),
        ("fuel", "lpg"),
        ("household", "1103"),
        ("event_processors", "p1"),
    ] {
        assert_eq!(a.tags[name], value, "{name}");
    }
    assert_eq!(a.tag_types["sample_interval"].kind, Kind::Number);
    assert_eq!(a.tag_info["sample_interval"], "s");
    // Each mission has its own identifier, whichever zip it came from.
    assert_ne!(
        a.tags["identifier"],
        source(&revision, B).tags["identifier"]
    );
    let b = source(&revision, B);
    assert_eq!(
        (b.tags["fuel"].as_str(), b.tags["household"].as_str()),
        ("charcoal", "")
    );

    // Sorted, deduplicated readings; p1's event from 10:05 up to 10:15 only.
    let number = |n: f64| Value::Number(n);
    let rows = readings(&cache, &revision, A);
    let expected = [
        (0, number(20.0), Value::Missing, number(0.0)),
        (5, number(25.5), number(1200.0), number(1.0)),
        (10, number(30.0), Value::Missing, number(1.0)),
        (15, number(40.0), Value::Missing, number(0.0)),
        (20, number(35.0), Value::Missing, number(0.0)),
        (25, number(22.0), Value::Missing, number(0.0)),
    ]
    .map(|(minutes, temperature, power, cooking)| {
        (T0 + minutes * MINUTE, temperature, power, cooking)
    });
    assert_eq!(rows, expected);
    // The CSV mission has events in the export but none of its own: all 0.
    let rows = readings(&cache, &revision, B);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1].1, number(19.0));
    assert_eq!(rows[2].1, Value::Missing);
    assert!(rows.iter().all(|row| row.3 == number(0.0)));

    // Choosing both processors merges their overlapping events.
    let both = |_: &ProcessorQuestion| -> anyhow::Result<Vec<String>> {
        Ok(vec!["p1".into(), "p2".into()])
    };
    let revision = scan(
        &root,
        &cache,
        &config,
        ScanOptions {
            choose_processors: Some(&both),
            ..ScanOptions::default()
        },
    );
    assert_eq!(source(&revision, A).tags["event_processors"], "p1, p2");
    let cooking: Vec<_> = readings(&cache, &revision, A)
        .into_iter()
        .map(|row| row.3)
        .collect();
    assert_eq!(cooking, [0.0, 1.0, 1.0, 0.0, 1.0, 1.0].map(number));
}

#[test]
fn an_export_without_events_leaves_the_events_column_blank() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("logs");
    export(
        &root.join("kigali").join("export.zip"),
        "mission_id,processor_name,model_name,event_kind,start_time,stop_time\n",
    );
    let config = config(temp.path(), SCHEMA);
    let cache = temp.path().join("cache");
    let never = |_: &ProcessorQuestion| -> anyhow::Result<Vec<String>> {
        panic!("nothing to choose");
    };
    let revision = scan(
        &root,
        &cache,
        &config,
        ScanOptions {
            choose_processors: Some(&never),
            ..ScanOptions::default()
        },
    );
    assert!(revision.issues.is_empty(), "{:?}", revision.issues);
    assert_eq!(source(&revision, A).tags["event_processors"], "");
    assert!(readings(&cache, &revision, A)
        .iter()
        .all(|row| row.3 == Value::Missing));
}

#[test]
fn a_single_processor_is_used_without_asking() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("logs");
    let single: String = EVENTS
        .lines()
        .take(2)
        .map(|line| format!("{line}\n"))
        .collect();
    export(&root.join("kigali").join("export.zip"), &single);
    let config = config(temp.path(), SCHEMA);
    let never = |_: &ProcessorQuestion| -> anyhow::Result<Vec<String>> {
        panic!("one processor needs no choice");
    };
    let revision = scan(
        &root,
        &temp.path().join("cache"),
        &config,
        ScanOptions {
            choose_processors: Some(&never),
            ..ScanOptions::default()
        },
    );
    assert_eq!(source(&revision, A).tags["event_processors"], "p1");
}

#[test]
fn cancelling_the_processor_choice_cancels_the_scan() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("logs");
    export(&root.join("kigali").join("export.zip"), EVENTS);
    let config = config(temp.path(), SCHEMA);
    let cancel =
        |_: &ProcessorQuestion| -> anyhow::Result<Vec<String>> { Err(ScanCancelled.into()) };
    let error = ingest::scan_with_options(
        &root,
        &temp.path().join("cache"),
        &config,
        ScanOptions {
            choose_processors: Some(&cancel),
            ..ScanOptions::default()
        },
        &ScanCancellation::default(),
        |_| {},
    )
    .unwrap_err();
    assert!(error.is::<ScanCancelled>(), "{error:#}");
}

#[test]
fn repeated_missions_are_skipped_and_listed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("logs");
    export(&root.join("kigali").join("a-export.zip"), EVENTS);
    export(&root.join("kigali").join("b-later-export.zip"), EVENTS);
    let config = config(temp.path(), SCHEMA);
    let cache = temp.path().join("cache");
    let revision = scan(&root, &cache, &config, ScanOptions::default());
    // The first zip in discovery order keeps its missions.
    assert_eq!(revision.sources.len(), 2);
    assert!(revision
        .sources
        .iter()
        .all(|source| source.path == "kigali/a-export.zip"));
    assert_eq!(revision.issues.len(), 2);
    assert!(revision.issues[0]
        .path
        .starts_with("kigali/b-later-export.zip ["));
    assert!(
        revision.issues[0]
            .detail
            .contains("imported from kigali/a-export.zip"),
        "{}",
        revision.issues[0].detail
    );

    let identifier = source(&revision, B).tags["identifier"].clone();
    // Missions already in the dataset are skipped when appending.
    let known = BTreeSet::from([A.to_uppercase()]);
    let revision = scan(
        &root.join("kigali"),
        &cache,
        &config.clone().with_folder_tag_levels("").unwrap(),
        ScanOptions {
            known_missions: Some(&known),
            ..ScanOptions::default()
        },
    );
    let missions: BTreeSet<_> = revision
        .sources
        .iter()
        .map(|source| source.sheet.as_deref().unwrap())
        .collect();
    assert_eq!(missions, BTreeSet::from([B]));
    // Scanned from another folder, the mission keeps its identifier.
    assert_eq!(source(&revision, B).path, "a-export.zip");
    assert_eq!(source(&revision, B).tags["identifier"], identifier);
    assert!(revision
        .issues
        .iter()
        .any(|issue| issue.detail.contains("already in the dataset")));
}

#[test]
fn rescanning_an_unchanged_export_reuses_the_imported_missions() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("logs");
    export(&root.join("kigali").join("export.zip"), EVENTS);
    let config = config(temp.path(), SCHEMA);
    let cache = temp.path().join("cache");
    let first = scan(&root, &cache, &config, ScanOptions::default());
    let shards = || fs::read_dir(cache.join("parquet")).unwrap().count();
    let before = shards();
    let again = scan(&root, &cache, &config, ScanOptions::default());
    assert_eq!(shards(), before);
    let keys = |revision: &Revision| {
        revision
            .sources
            .iter()
            .map(|source| source.key.clone())
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(keys(&first), keys(&again));
    // A different choice of processors is a different import.
    let p2 = |_: &ProcessorQuestion| -> anyhow::Result<Vec<String>> { Ok(vec!["p2".into()]) };
    let chosen = scan(
        &root,
        &cache,
        &config,
        ScanOptions {
            choose_processors: Some(&p2),
            ..ScanOptions::default()
        },
    );
    assert_ne!(keys(&first), keys(&chosen));
}

#[test]
fn problems_are_reported_per_mission_or_per_export() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("logs");
    let bad = format!("{MISSION_B}0,1,yesterday,20\n");
    write_zip(
        &root.join("kigali").join("export.zip"),
        &[
            ("missions.csv", MISSIONS.into()),
            (
                "metrics/aaaa0001-0000-0000-0000-CC78AB77F775.json.gz",
                gzip(&mission_a()),
            ),
            (
                "metrics/bbbb0002-0000-0000-0000-CC78AB6E0582.csv",
                bad.into(),
            ),
            // No row in missions.csv: imported with its ID from the file name.
            (
                "metrics/dddd0004-0000-0000-0000-CC78AB6E0599.csv",
                MISSION_B.into(),
            ),
        ],
    );
    let config = config(temp.path(), SCHEMA);
    let revision = scan(
        &root,
        &temp.path().join("cache"),
        &config,
        ScanOptions::default(),
    );
    // Without tags.csv, sensors.csv or events.csv, A still imports, with
    // the standard sensor names.
    assert_eq!(revision.sources.len(), 2);
    let unlisted = source(&revision, "dddd0004-0000-0000-0000-CC78AB6E0599");
    assert_eq!(
        unlisted.tags["mission_id"],
        "dddd0004-0000-0000-0000-CC78AB6E0599"
    );
    assert_eq!(unlisted.tags["meter_name"], "");
    assert_eq!(source(&revision, A).tags["tags"], "");
    assert_eq!(revision.issues.len(), 1);
    assert_eq!(revision.issues[0].path, format!("kigali/export.zip [{B}]"));
    assert!(
        revision.issues[0].detail.contains("Reading 4"),
        "{}",
        revision.issues[0].detail
    );
    assert!(revision.issues[0].detail.contains("yesterday"));

    // A mission no schema reads says which columns it has.
    let mut power_only = config.clone();
    power_only.schemas[0].fields[0].source = "ch0_power".into();
    let revision = scan(
        &root,
        &temp.path().join("cache-3"),
        &power_only,
        ScanOptions::default(),
    );
    assert!(revision.issues.iter().any(|issue| issue
        .detail
        .contains("which are in ch0_temperature, ch1_power")));

    // A column that repeats a folder tag fails the zip, once.
    let clash = self::config(
        temp.path(),
        &SCHEMA.replace(r#"name = "household""#, r#"name = "site""#),
    );
    let revision = scan(
        &root,
        &temp.path().join("cache-4"),
        &clash,
        ScanOptions::default(),
    );
    assert!(revision.sources.is_empty());
    assert_eq!(revision.issues.len(), 1);
    assert_eq!(revision.issues[0].path, "kigali/export.zip");
    assert!(
        revision.issues[0]
            .detail
            .contains(r#"The SUMs export column "site" repeats the folder tag "site""#),
        "{}",
        revision.issues[0].detail
    );

    // An export with no schema that reads exports is reported as a whole.
    let csv_only = Config::for_scan(None, true).unwrap();
    let mut csv_only = csv_only;
    csv_only
        .schemas
        .retain(|schema| schema.sums_export.is_none());
    let revision = scan(
        &root,
        &temp.path().join("cache-2"),
        &csv_only.with_folder_tag_levels("site").unwrap(),
        ScanOptions::default(),
    );
    assert!(revision.sources.is_empty());
    assert_eq!(revision.issues.len(), 1);
    assert!(revision.issues[0]
        .detail
        .contains("no schema reads SUMs exports"));
}

#[test]
fn unusable_export_settings_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    for (change, expected) in [
        (r#"{ name = "household", pattern = "^[0-9]+$" }"#, None),
        (
            r#"{ name = "household" }"#,
            Some("needs either values or a pattern"),
        ),
        (
            r#"{ name = "household", pattern = "([0-9]" }"#,
            Some("invalid pattern"),
        ),
        // A clash with a folder tag is reported on import, not here.
        (r#"{ name = "site", values = ["x"] }"#, None),
        (
            r#"{ name = "meter_name", values = ["x"] }"#,
            Some("another metadata column"),
        ),
    ] {
        let toml = SCHEMA.replace(r#"{ name = "household", pattern = "^[0-9]+$" }"#, change);
        let path = temp.path().join("check.toml");
        fs::write(&path, toml).unwrap();
        match (Config::load(&path), expected) {
            (Ok(_), None) => {}
            (Err(error), Some(expected)) => {
                assert!(format!("{error:#}").contains(expected), "{error:#}")
            }
            (result, expected) => panic!("{change}: {:?} for {expected:?}", result.err()),
        }
    }
    let toml = SCHEMA.replace(r#"column = "cooking""#, r#"column = "ch1_power""#);
    let path = temp.path().join("check.toml");
    fs::write(&path, toml).unwrap();
    assert!(format!("{:#}", Config::load(&path).unwrap_err()).contains("events column"));
}

#[test]
fn the_bundled_and_demo_schemas_read_exports() {
    let bundled = Config::for_scan(None, true).unwrap();
    let demo = Config::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("demo/schemas")).unwrap();
    for config in [bundled, demo] {
        let sums = config
            .schemas
            .iter()
            .find(|schema| schema.id == "sums")
            .expect("sums schema");
        let export = sums.sums_export.as_ref().unwrap();
        assert_eq!(export.events.as_ref().unwrap().column, "cooking");
        assert_eq!(export.tag_columns.len(), 2);
        assert_eq!(sums.fields[0].source, "ch0_temperature");
        assert_eq!(sums.fields[0].name, "dot_temperature");
    }
}
