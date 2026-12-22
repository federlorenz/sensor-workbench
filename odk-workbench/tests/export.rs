//! A synthetic ODK export (tests/fixtures, made by make_fixtures.py) as a
//! dataset: its tables, types, labels, repeats and views.
use odk_workbench::{
    dataset::{self, Source},
    export::{self, Export, Options, Prepared},
    form::Form,
};
use sensor_workbench::{
    dataset::Value,
    ingest::{table_import::ColumnType, ScanCancellation},
    model::IDENTIFIER,
    query::ViewIndex,
    Dataset,
};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn inputs() -> (Form, Export) {
    (
        Form::read(&fixture("sample_tracking.xml")).unwrap(),
        Export::read_zip(&fixture("sample_tracking.zip")).unwrap(),
    )
}

fn table<'a>(prepared: &'a Prepared, name: &str) -> &'a export::PreparedTable {
    prepared
        .tables
        .iter()
        .find(|table| table.name == name)
        .unwrap_or_else(|| panic!("no table {name}"))
}

/// A table's values in column `name`, row by row.
fn values(table: &export::PreparedTable, name: &str) -> Vec<String> {
    let index = table
        .columns
        .iter()
        .position(|column| column.name == name)
        .unwrap_or_else(|| panic!("no column {name} in {}", table.name));
    table.rows.iter().map(|row| row[index].clone()).collect()
}

fn kind(table: &export::PreparedTable, name: &str) -> ColumnType {
    table
        .columns
        .iter()
        .find(|column| column.name == name)
        .unwrap_or_else(|| panic!("no column {name}"))
        .kind
}

#[test]
fn the_export_reads_as_its_files() {
    let (_, export) = inputs();
    assert_eq!(export.form_id, "sample_tracking");
    assert_eq!(
        export
            .tables
            .iter()
            .map(|table| (table.repeat.as_str(), table.rows.len()))
            .collect::<Vec<_>>(),
        [("", 3), ("sampler", 2), ("reading", 3), ("collected", 2)]
    );
}

#[test]
fn times_can_come_from_the_submission_or_the_form() {
    let (form, export) = inputs();
    let headers: Vec<_> = export::time_columns(&form, &export)
        .into_iter()
        .map(|column| column.header)
        .collect();
    assert_eq!(
        headers,
        [
            "SubmissionDate",
            "start",
            "end",
            "today",
            "visit_time",
            "next_visit"
        ]
    );
}

#[test]
fn columns_take_the_forms_types_and_labels() -> anyhow::Result<()> {
    let (form, export) = inputs();
    let prepared = export::prepare(&form, &export, &Options::default())?;
    assert_eq!(prepared.notes, ["deploy_note", "sampler_note"]);
    assert!(prepared.unknown.is_empty(), "{:?}", prepared.unknown);

    let submissions = table(&prepared, "submissions");
    let names: Vec<_> = submissions
        .columns
        .iter()
        .map(|column| column.name.as_str())
        .collect();
    // Notes are gone, group paths too, and start and end can't take the
    // names the workbench keeps for its own.
    assert_eq!(
        names,
        [
            "SubmissionDate",
            "form_start",
            "form_end",
            "today",
            "deviceid",
            "visit_time",
            "visit_type",
            "deploy_count",
            "sampler_count",
            "collect_count",
            "collected_count",
            "next_visit",
            "comments",
            "instanceID",
            "KEY",
            "SubmitterID",
            "SubmitterName",
            "AttachmentsPresent",
            "AttachmentsExpected",
            "Status",
            "ReviewState",
            "server_DeviceID",
            "Edits",
            "FormVersion",
        ]
    );
    assert!(submissions.columns[0].time);
    assert_eq!(kind(submissions, "form_start"), ColumnType::Datetime);
    assert_eq!(kind(submissions, "today"), ColumnType::Datetime);
    assert_eq!(kind(submissions, "deploy_count"), ColumnType::Number);
    assert_eq!(kind(submissions, "sampler_count"), ColumnType::Number);
    assert_eq!(kind(submissions, "visit_type"), ColumnType::Text);
    assert_eq!(kind(submissions, "Edits"), ColumnType::Number);
    // Choices show their labels.
    assert_eq!(
        values(submissions, "visit_type"),
        ["Deployment", "Setup", "Collection"]
    );

    let sampler = table(&prepared, "sampler");
    // IDs and barcodes are text, however they look.
    assert_eq!(kind(sampler, "sampler_id"), ColumnType::Text);
    assert_eq!(kind(sampler, "cartridge"), ColumnType::Text);
    assert_eq!(values(sampler, "sampler_id"), ["000123", "222282987"]);
    assert_eq!(values(sampler, "cartridge"), ["8E3", "86X"]);
    // Several choices: their labels, and true/false for each.
    assert_eq!(
        values(sampler, "sampler_checks"),
        ["Battery checked; Seal intact", "Inlet cleaned"]
    );
    assert_eq!(kind(sampler, "sampler_checks_seal"), ColumnType::Boolean);
    assert_eq!(values(sampler, "sampler_checks_seal"), ["true", "false"]);
    assert_eq!(values(sampler, "sampler_checks_clean"), ["false", "true"]);
    // A geopoint's parts are numbers.
    assert_eq!(kind(sampler, "location_latitude"), ColumnType::Number);
    assert_eq!(values(sampler, "location_longitude"), ["36.8219", ""]);
    // Each row has its submission's columns, time among them.
    assert_eq!(
        values(sampler, "SubmissionDate"),
        ["2026-03-02T08:10:05.100Z", "2026-03-02T08:10:05.100Z"]
    );
    assert_eq!(values(sampler, "visit_type"), ["Deployment", "Deployment"]);
    assert_eq!(values(sampler, "SubmitterName"), ["Enumerator A"; 2]);
    let time: Vec<_> = sampler
        .columns
        .iter()
        .filter(|column| column.time)
        .collect();
    assert_eq!(time.len(), 1);
    assert_eq!(time[0].name, "SubmissionDate");

    // A nested repeat has its parent repeat's columns and the submission's.
    let reading = table(&prepared, "reading");
    assert_eq!(kind(reading, "flow"), ColumnType::Number);
    assert_eq!(kind(reading, "read_time"), ColumnType::Text);
    assert_eq!(
        values(reading, "sampler_id"),
        ["000123", "000123", "222282987"]
    );
    assert_eq!(values(reading, "visit_type"), ["Deployment"; 3]);
    assert_eq!(reading.orphans, 0);

    let collected = table(&prepared, "collected");
    assert_eq!(values(collected, "collect_notes"), ["", "1 punctured hole"]);
    assert_eq!(values(collected, "visit_type"), ["Collection"; 2]);
    Ok(())
}

#[test]
fn choices_can_keep_their_values_or_show_another_language() -> anyhow::Result<()> {
    let (form, export) = inputs();
    let codes = export::prepare(
        &form,
        &export,
        &Options {
            labels: false,
            ..Options::default()
        },
    )?;
    assert_eq!(
        values(table(&codes, "submissions"), "visit_type"),
        ["1", "3", "2"]
    );
    assert_eq!(
        values(table(&codes, "sampler"), "sampler_checks"),
        ["battery; seal", "clean"]
    );
    let french = export::prepare(
        &form,
        &export,
        &Options {
            language: Some("Français (fr)".into()),
            ..Options::default()
        },
    )?;
    assert_eq!(
        values(table(&french, "submissions"), "visit_type"),
        ["Déploiement", "Préparation", "Collecte"]
    );
    Ok(())
}

#[test]
fn a_mismatched_form_is_refused() {
    let (mut form, export) = inputs();
    form.id = "another_form".into();
    let error = export::prepare(&form, &export, &Options::default()).unwrap_err();
    assert!(
        error.to_string().contains("choose the definition"),
        "{error}"
    );
    let (form, export) = inputs();
    let error = export::prepare(
        &form,
        &export,
        &Options {
            time: "nowhere".into(),
            ..Options::default()
        },
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("no column \"nowhere\""),
        "{error}"
    );
}

/// The columns and rows of the saved view `view` of the dataset at `path`.
fn view_rows(path: &Path, view: &str) -> (Vec<String>, Vec<Vec<Value>>) {
    let (document, revision, _workspace) =
        sensor_workbench::project::open(path).expect("the dataset opens");
    let history = document
        .saved_table(view)
        .unwrap_or_else(|| panic!("no view {view}"))
        .clone();
    let settings = history.settings().unwrap();
    let columns = sensor_workbench::query::view_columns(&revision, &settings).selected;
    let index = ViewIndex::new(&document.workspace, &revision, &settings).unwrap();
    let rows = index
        .read(&document.workspace, &revision, 0..index.row_count())
        .unwrap();
    (columns, rows)
}

/// Row `row`'s value in column `name`.
fn cell<'a>(view: &'a (Vec<String>, Vec<Vec<Value>>), row: usize, name: &str) -> &'a Value {
    let index = view
        .0
        .iter()
        .position(|column| column == name)
        .unwrap_or_else(|| panic!("no column {name} in {:?}", view.0));
    &view.1[row][index]
}

#[test]
fn the_dataset_has_a_source_and_a_view_for_each_table() -> anyhow::Result<()> {
    let (form, export) = inputs();
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("sample_tracking.swb");
    let imported = dataset::save(
        &form,
        &export,
        &Options::default(),
        Source::Files {
            export: None,
            form: None,
        },
        &path,
        &ScanCancellation::default(),
    )?;
    assert!(
        imported.revision.issues.is_empty(),
        "{:?}",
        imported.revision.issues
    );
    let dataset = Dataset::open(&path)?;
    let sources: Vec<_> = dataset
        .revision()
        .sources
        .iter()
        .map(|source| {
            (
                source.tags[IDENTIFIER].clone(),
                source.shards.iter().map(|shard| shard.rows).sum::<usize>(),
                // The form is the dataset's, so no source needs a tag for it.
                source.tags.contains_key("form"),
            )
        })
        .collect();
    assert_eq!(
        sources,
        [
            ("submissions".into(), 3, false),
            ("sampler".into(), 2, false),
            ("reading".into(), 3, false),
            ("collected".into(), 2, false),
        ]
    );
    // Every row has a time: the submission's.
    for source in &dataset.revision().sources {
        assert!(source.bounds().is_some(), "{:?}", source.tags[IDENTIFIER]);
    }

    // A view of each table, its datetimes as such.
    let submissions = view_rows(&path, "Submissions");
    assert_eq!(submissions.1.len(), 3);
    assert_eq!(
        cell(&submissions, 0, IDENTIFIER),
        &Value::Text("submissions".into())
    );
    assert!(matches!(
        cell(&submissions, 0, "form_start"),
        Value::Timestamp(_)
    ));
    assert!(matches!(
        cell(&submissions, 0, "visit_time"),
        Value::Timestamp(_)
    ));
    assert_eq!(cell(&submissions, 0, "deploy_count"), &Value::Number(2.0));

    let sampler = view_rows(&path, "Sampler (sampler)");
    assert_eq!(sampler.1.len(), 2);
    assert_eq!(cell(&sampler, 0, "cartridge"), &Value::Text("8E3".into()));
    assert_eq!(
        cell(&sampler, 0, "sampler_id"),
        &Value::Text("000123".into())
    );
    assert_eq!(cell(&sampler, 0, "sampler_checks_seal"), &Value::Bool(true));
    assert_eq!(cell(&sampler, 1, "location_latitude"), &Value::Missing);
    assert_eq!(
        cell(&sampler, 0, "visit_type"),
        &Value::Text("Deployment".into())
    );
    // The repeat rows' times are their submission's.
    assert_eq!(
        cell(&sampler, 0, "timestamp"),
        cell(&submissions, 0, "timestamp")
    );

    let reading = view_rows(&path, "Reading (reading)");
    assert_eq!(reading.1.len(), 3);
    assert_eq!(cell(&reading, 2, "flow"), &Value::Number(2.1));
    assert_eq!(view_rows(&path, "Collected sampler (collected)").1.len(), 2);

    // The info says what each column asks.
    let document = dataset.into_parts().0;
    let info = document.info();
    assert!(
        info.contains("ODK form \"Sample tracking\" (sample_tracking), version 2026010101."),
        "{info}"
    );
    assert!(
        info.contains(
            "- visit_type: What is this visit for? (1 = Deployment, 2 = Collection, 3 = Setup)"
        ),
        "{info}"
    );
    assert!(
        info.contains("Notes, which hold no answers, were left out: deploy_note, sampler_note."),
        "{info}"
    );
    Ok(())
}

#[test]
fn rows_can_take_their_time_from_a_question() -> anyhow::Result<()> {
    let (form, export) = inputs();
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("visits.swb");
    dataset::save(
        &form,
        &export,
        &Options {
            time: "visit_time".into(),
            time_zone: Some(chrono_tz::Africa::Nairobi),
            ..Options::default()
        },
        Source::Files {
            export: None,
            form: None,
        },
        &path,
        &ScanCancellation::default(),
    )?;
    let submissions = view_rows(&path, "Submissions");
    // In time order: the visit dated 2024 by a wrong clock comes first.
    let comments: Vec<_> = (0..3)
        .map(|row| cell(&submissions, row, "comments").clone())
        .collect();
    assert_eq!(comments[0], Value::Text("Device clock was wrong".into()));
    // Shown on Nairobi's clock: 13:40 as entered.
    let Value::Timestamp(time) = cell(&submissions, 0, "timestamp") else {
        panic!("a time")
    };
    assert_eq!(*time % 86_400_000, (13 * 60 + 40) * 60_000);
    // SubmissionDate is then a column like the others.
    assert!(matches!(
        cell(&submissions, 0, "SubmissionDate"),
        Value::Timestamp(_)
    ));
    Ok(())
}

#[test]
fn the_datasets_columns_follow_the_form() -> anyhow::Result<()> {
    let (form, export) = inputs();
    let folder = tempfile::tempdir()?;
    let imported = dataset::save(
        &form,
        &export,
        &Options::default(),
        Source::Files {
            export: None,
            form: None,
        },
        &folder.path().join("ordered.swb"),
        &ScanCancellation::default(),
    )?;
    let columns: Vec<String> = sensor_workbench::model::DatasetColumns::new(&imported.revision)
        .schema
        .fields
        .into_iter()
        .map(|field| field.name)
        .collect();
    let expected: Vec<String> = ["start", "end", "sensor"]
        .into_iter()
        .map(str::to_owned)
        .chain(
            [
                // As the form has them: a repeat's questions where the
                // repeat is, after its count.
                "form_start",
                "form_end",
                "today",
                "deviceid",
                "visit_time",
                "visit_type",
                "deploy_count",
                "sampler_count",
                "sampler_id",
                "cartridge",
                "sampler_checks",
                "sampler_checks_battery",
                "sampler_checks_seal",
                "sampler_checks_clean",
                "location_latitude",
                "location_longitude",
                "location_altitude",
                "location_accuracy",
                "flow",
                "read_time",
                "collect_count",
                "collected_count",
                "collected_cartridge",
                "collect_notes",
                "next_visit",
                "comments",
                // Then the IDs and the server's columns.
                "instanceID",
                "KEY",
                "SubmitterID",
                "SubmitterName",
                "AttachmentsPresent",
                "AttachmentsExpected",
                "server_DeviceID",
                "Edits",
                "FormVersion",
                "PARENT_KEY",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .collect();
    assert_eq!(columns, expected);

    // Views open on the table and the time, then the questions: a source's
    // times and the sensor type stay out unless chosen.
    let full = sensor_workbench::table_view::TableHistory::new(
        sensor_workbench::table_view::TableLayout::Full,
    )
    .settings()?;
    let shown = sensor_workbench::query::view_columns(&imported.revision, &full);
    assert_eq!(
        &shown.defaults[..4],
        ["identifier", "timestamp", "form_start", "form_end"]
    );
    for hidden in ["elapsed", "start", "end", "length", "sensor"] {
        assert!(
            !shown.defaults.iter().any(|name| name == hidden),
            "{hidden}"
        );
        assert!(
            shown.available.iter().any(|name| name == hidden),
            "{hidden}"
        );
    }
    Ok(())
}
