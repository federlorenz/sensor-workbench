//! A form's Excel file, shown as it is and kept with its dataset, and the
//! questions its columns answer.
use odk_workbench::{
    dataset::{self, Origin, Source},
    export::{prepare, Export, Options},
    form::Form,
    workbook::Workbook,
};
use sensor_workbench::{ingest::ScanCancellation, project};
use std::path::{Path, PathBuf};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn every_sheet_reads_as_it_is() {
    let form = Form::read(&fixture("sample_tracking.xlsx")).unwrap();
    let workbook = form.workbook.unwrap();
    assert_eq!(workbook.extension(), "xlsx");
    let sheets = workbook.sheets().unwrap();
    let names: Vec<&str> = sheets.iter().map(|sheet| sheet.name.as_str()).collect();
    assert_eq!(names, ["survey", "choices", "settings"]);
    let survey = &sheets[0];
    assert_eq!(survey.headers[..3], ["type", "name", "label::English (en)"]);
    let (row, visit) = survey
        .rows
        .iter()
        .find(|(_, cells)| cells[1] == "visit_type")
        .unwrap();
    assert_eq!(*row, 7, "numbered as in Excel");
    assert_eq!(visit[0], "select_one visit");
    // Groups' rows and logic too, not only the questions.
    assert!(survey
        .rows
        .iter()
        .any(|(_, cells)| cells[0] == "begin_group"));
    assert!(survey
        .rows
        .iter()
        .any(|(_, cells)| cells.contains(&"${visit_type}=1".to_owned())));
    assert!(survey
        .rows
        .iter()
        .all(|(_, cells)| cells.len() == survey.headers.len()));
    assert!(Workbook::new(b"not a workbook".to_vec()).sheets().is_err());
}

#[test]
fn a_dataset_keeps_its_forms_file_and_questions() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("form.swb");
    let mut form = Form::read(&fixture("sample_tracking.xlsx")).unwrap();
    let file = form.workbook.clone().unwrap();
    let export = Export::read_zip(&fixture("sample_tracking.zip")).unwrap();
    let go = ScanCancellation::default();
    let source = Source::Files {
        export: None,
        form: None,
    };
    dataset::save(&form, &export, &Options::default(), source, &path, &go).unwrap();
    let (document, _, workspace) = project::open(&path).unwrap();
    let origin = Origin::of(&document).unwrap();
    assert_eq!(
        dataset::workbook(&path, &origin).unwrap(),
        Some(file.clone())
    );
    assert_eq!(origin.questions["visit_type"], "What is this visit for?");
    // It isn't counted among the media.
    assert!(project::files(&path, dataset::APP).unwrap().is_empty());
    drop(workspace);

    // Updated without the file, it keeps the one it has.
    form.workbook = None;
    dataset::update(&document, &form, &export, None, &path, &go).unwrap();
    assert_eq!(dataset::workbook(&path, &origin).unwrap(), Some(file));
    // Another version's takes its place.
    let newer = Workbook::new(b"newer".to_vec());
    form.version = "2026020202".into();
    form.workbook = Some(newer.clone());
    dataset::update(&document, &form, &export, None, &path, &go).unwrap();
    assert_eq!(dataset::workbook(&path, &origin).unwrap(), None);
    let (document, _, _workspace) = project::open(&path).unwrap();
    let origin = Origin::of(&document).unwrap();
    assert_eq!(dataset::workbook(&path, &origin).unwrap(), Some(newer));
}

#[test]
fn columns_say_what_was_asked() {
    let form = Form::read(&fixture("sample_tracking.xml")).unwrap();
    let export = Export::read_zip(&fixture("sample_tracking.zip")).unwrap();
    let questions = |options: Options| prepare(&form, &export, &options).unwrap().questions();
    let english = questions(Options::default());
    assert_eq!(english["deploy_count"], "How many samplers?");
    // A choice's and a location part's column say which.
    assert!(english
        .iter()
        .any(|(name, asked)| name.starts_with("sampler_checks_") && asked.contains(": ")));
    assert!(english["location_latitude"].ends_with(": latitude"));
    // The server's columns answer none.
    assert!(!english.contains_key("KEY") && !english.contains_key("SubmitterName"));
    let french = questions(Options {
        language: Some("Français (fr)".into()),
        time: "visit_time".into(),
        ..Options::default()
    });
    assert_eq!(french["visit_type"], "À quoi sert cette visite ?");
    assert_eq!(french["timestamp"], "Quand la visite a-t-elle eu lieu ?");
}
