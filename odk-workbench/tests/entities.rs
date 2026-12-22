//! Entity lists as datasets.
use odk_workbench::{
    dataset::{self, Origin, Source},
    entities::EntityList,
    export::{Options, Prepared},
    form::Form,
};
use sensor_workbench::{
    ingest::{table_import::ColumnType, ScanCancellation},
    project,
};
use std::path::Path;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn households() -> EntityList {
    let csv = std::fs::read(fixture("households.csv")).unwrap();
    let mut list = EntityList::from_csv("households", &csv).unwrap();
    list.take_kinds(&[Form::read(&fixture("enrol.xml")).unwrap()]);
    list
}

fn kind(prepared: &Prepared, name: &str) -> ColumnType {
    prepared.tables[0]
        .columns
        .iter()
        .find(|column| column.name == name)
        .unwrap_or_else(|| panic!("no {name}"))
        .kind
}

fn values<'a>(prepared: &'a Prepared, name: &str) -> Vec<&'a str> {
    let table = &prepared.tables[0];
    let index = table
        .columns
        .iter()
        .position(|column| column.name == name)
        .unwrap();
    table.rows.iter().map(|row| row[index].as_str()).collect()
}

#[test]
fn properties_are_what_the_forms_ask_for() {
    let prepared = households().prepare(&Options::default()).unwrap();
    assert_eq!(kind(&prepared, "people"), ColumnType::Number);
    assert_eq!(kind(&prepared, "enrolled"), ColumnType::Datetime);
    assert_eq!(kind(&prepared, "geometry_latitude"), ColumnType::Number);
    assert_eq!(
        values(&prepared, "geometry_longitude"),
        ["", "36.80", "36.8219"]
    );
    // IDs keep their zeros.
    assert_eq!(kind(&prepared, "household_id"), ColumnType::Text);
    assert_eq!(values(&prepared, "household_id"), ["0103", "0102", "0101"]);
    // A property named as one of the server's columns keeps its name.
    assert_eq!(values(&prepared, "version"), ["x", "x", "y"]);
    assert_eq!(values(&prepared, "entity_version"), ["1", "3", "1"]);
}

#[test]
fn a_value_that_doesnt_fit_keeps_its_column_text() {
    let mut list = households();
    let people = list.headers.iter().position(|h| h == "people").unwrap();
    list.rows[0][people] = "about five".into();
    let place = list.headers.iter().position(|h| h == "geometry").unwrap();
    list.rows[0][place] = "0 0 0 0; 1 1 0 0".into();
    let prepared = list.prepare(&Options::default()).unwrap();
    assert_eq!(kind(&prepared, "people"), ColumnType::Text);
    assert_eq!(values(&prepared, "people")[0], "about five");
    assert_eq!(kind(&prepared, "geometry"), ColumnType::Text);

    // Forms that don't agree say nothing, and neither do none.
    let form = Form::read(&fixture("enrol.xml")).unwrap();
    let mut other = form.clone();
    for field in &mut other.fields {
        if field.saves_to.as_deref() == Some("people") {
            field.kind = odk_workbench::form::FieldKind::Text;
        }
    }
    let mut list = households();
    list.take_kinds(&[form, other]);
    let prepared = list.prepare(&Options::default()).unwrap();
    assert_eq!(kind(&prepared, "people"), ColumnType::Text);
    assert_eq!(kind(&prepared, "enrolled"), ColumnType::Datetime);
    list.take_kinds(&[]);
    let prepared = list.prepare(&Options::default()).unwrap();
    assert_eq!(kind(&prepared, "enrolled"), ColumnType::Text);

    list.rows.clear();
    let error = list.prepare(&Options::default()).unwrap_err().to_string();
    assert!(error.contains("no entities yet"), "{error}");
}

#[test]
fn a_list_is_a_dataset_that_refreshes() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("households.swb");
    let source = Source::Entities {
        url: "https://central.example.org".into(),
        project: 3,
        list: "households".into(),
    };
    let go = ScanCancellation::default();
    let mut list = households();
    let prepared = list.prepare(&Options::default()).unwrap();
    dataset::save_prepared(&prepared, source.clone(), &path, &go).unwrap();

    let (mut document, revision, workspace) = project::open(&path).unwrap();
    let origin = Origin::of(&document).unwrap();
    assert_eq!(origin.source, source);
    assert_eq!(origin.submissions, 3);
    let views: Vec<&String> = origin.generated.views.keys().collect();
    assert_eq!(views, ["households", "households locations"]);
    assert!(document.info().contains("ODK entity list \"households\""));
    assert!(
        !document.info().contains("submission"),
        "{}",
        document.info()
    );

    // Another view of the user's own, then a new entity.
    let own = document.saved_table("households").unwrap().clone();
    document.add_saved_table("mine", own).unwrap();
    project::save(&path, &document, &revision).unwrap();
    drop(workspace);
    let mut row = list.rows[0].clone();
    row[0] = "00000000-0000-4000-8000-000000000004".into();
    list.rows.insert(0, row);
    let refreshed = dataset::refresh_entities(&document, &list, &path, &go).unwrap();
    assert!(refreshed.entities);
    assert_eq!(
        (refreshed.submissions_before, refreshed.submissions),
        (3, 4)
    );
    let (document, _, _workspace) = project::open(&path).unwrap();
    assert!(document.saved_table("mine").is_some());
    assert_eq!(Origin::of(&document).unwrap().source, source);

    list.name = "samplers".into();
    assert!(dataset::refresh_entities(&document, &list, &path, &go).is_err());
}
