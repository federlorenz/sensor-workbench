//! Datasets that keep where they came from: their fieldwork views, and
//! refreshing them with a newer download under the views made since.
use sensor_workbench::{
    dataset::Value, ingest::ScanCancellation, project, project_versions::Versions,
    projects::Project, query::ViewIndex,
};
use std::path::{Path, PathBuf};
use swbench::{
    dataset::{self, Origin, Source},
    export::{Export, Options},
    form::Form,
};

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

fn column(table: &swbench::export::ExportTable, header: &str) -> usize {
    table
        .headers
        .iter()
        .position(|name| name == header)
        .unwrap_or_else(|| panic!("no column {header}"))
}

/// The export as it was before its last submission came in.
fn earlier(export: &Export) -> Export {
    let mut earlier = export.clone();
    let last = "uuid:aaaa0003";
    for table in &mut earlier.tables {
        let key = if table.repeat.is_empty() {
            column(table, "KEY")
        } else {
            column(table, "PARENT_KEY")
        };
        table.rows.retain(|row| !row[key].starts_with(last));
    }
    earlier
}

fn save(form: &Form, export: &Export, path: &Path) {
    dataset::save(
        form,
        export,
        &Options::default(),
        Source::Server {
            url: "https://central.example.org".into(),
            project: 3,
            form: form.id.clone(),
        },
        path,
        &ScanCancellation::default(),
    )
    .unwrap();
}

type Rows = (Vec<String>, Vec<Vec<Value>>);

fn view_rows(path: &Path, view: &str) -> Rows {
    let (document, revision, _workspace) = project::open(path).expect("the dataset opens");
    let settings = document
        .saved_table(view)
        .unwrap_or_else(|| panic!("no view {view}"))
        .settings()
        .unwrap();
    let columns = sensor_workbench::query::view_columns(&revision, &settings).selected;
    let index = ViewIndex::new(&document.workspace, &revision, &settings).unwrap();
    let rows = index
        .read(&document.workspace, &revision, 0..index.row_count())
        .unwrap();
    (columns, rows)
}

fn cell<'a>(view: &'a Rows, row: usize, name: &str) -> &'a Value {
    let index = view
        .0
        .iter()
        .position(|column| column == name)
        .unwrap_or_else(|| panic!("no column {name} in {:?}", view.0));
    &view.1[row][index]
}

fn views(path: &Path) -> Vec<String> {
    let (document, _, _workspace) = project::open(path).unwrap();
    document.saved_table_names().map(str::to_owned).collect()
}

#[test]
fn fieldwork_views_count_submissions() {
    let (form, export) = inputs();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fieldwork.swb");
    save(&form, &export, &path);
    let names = views(&path);
    for name in [
        "Submissions per day",
        "Submissions per day by submitter",
        "Submissions by submitter",
        "Sampler locations (sampler)",
    ] {
        assert!(names.iter().any(|view| view == name), "{name} in {names:?}");
    }
    // Nothing is reviewed and only samplers have locations.
    assert!(!names
        .iter()
        .any(|view| view == "Submissions by review state"));
    assert!(!names.iter().any(|view| view == "Submission locations"));

    // Submissions came on 2, 4 and 9 March: the days between count zero.
    let daily = view_rows(&path, "Submissions per day");
    let counts: Vec<_> = (0..daily.1.len())
        .map(|row| cell(&daily, row, "submissions_sum").clone())
        .collect();
    assert_eq!(
        counts,
        [1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0].map(Value::Number)
    );

    let submitters = view_rows(&path, "Submissions by submitter");
    let counts: Vec<_> = (0..2)
        .map(|row| {
            (
                cell(&submitters, row, "SubmitterName").clone(),
                cell(&submitters, row, "submissions_sum").clone(),
            )
        })
        .collect();
    assert_eq!(
        counts,
        [
            (Value::Text("Enumerator A".into()), Value::Number(2.0)),
            (Value::Text("Enumerator B".into()), Value::Number(1.0)),
        ]
    );

    let samplers = view_rows(&path, "Sampler locations (sampler)");
    assert_eq!(samplers.1.len(), 2);
}

#[test]
fn reviewed_submissions_are_counted_by_state() {
    let (form, mut export) = inputs();
    let submissions = &mut export.tables[0];
    let review = column(submissions, "ReviewState");
    for (row, state) in submissions
        .rows
        .iter_mut()
        .zip(["approved", "hasIssues", "approved"])
    {
        row[review] = state.into();
    }
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("reviewed.swb");
    save(&form, &export, &path);
    let states = view_rows(&path, "Submissions by review state");
    assert_eq!(
        cell(&states, 0, "ReviewState"),
        &Value::Text("approved".into())
    );
    assert_eq!(cell(&states, 0, "submissions_sum"), &Value::Number(2.0));
    assert_eq!(cell(&states, 1, "submissions_sum"), &Value::Number(1.0));
}

#[test]
fn every_view_made_at_import_draws() {
    let (form, mut export) = inputs();
    let submissions = &mut export.tables[0];
    let review = column(submissions, "ReviewState");
    for row in &mut submissions.rows {
        row[review] = "approved".into();
    }
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("drawn.swb");
    save(&form, &export, &path);
    let (document, revision, _workspace) = project::open(&path).unwrap();
    let drawn = sensor_workbench::render::saved::render_saved_views(
        &document,
        &revision,
        &folder.path().join("figures"),
        sensor_workbench::render::ExportFormat::Png,
        None,
    )
    .unwrap();
    assert!(drawn.failed.is_empty(), "{:?}", drawn.failed);
    // Each fieldwork view has a plot.
    assert_eq!(drawn.written.len(), 5, "{:?}", drawn.skipped);
    if let Some(keep) = std::env::var_os("ODK_FIGURES") {
        for file in &drawn.written {
            std::fs::copy(file, Path::new(&keep).join(file.file_name().unwrap())).unwrap();
        }
    }
}

#[test]
fn a_dataset_keeps_where_it_came_from() {
    let (form, export) = inputs();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("origin.swb");
    save(&form, &export, &path);
    let (document, _, _workspace) = project::open(&path).unwrap();
    let origin = Origin::of(&document).expect("an origin");
    assert_eq!(
        origin.source,
        Source::Server {
            url: "https://central.example.org".into(),
            project: 3,
            form: "sample_tracking".into(),
        }
    );
    assert_eq!(origin.form_id, "sample_tracking");
    assert_eq!(origin.options, Options::default());
    assert_eq!(origin.submissions, 3);
    assert!(origin.read_at.ends_with('Z'), "{}", origin.read_at);
    assert_eq!(origin.generated.info, document.info());
    assert!(origin.generated.views.contains_key("Submissions"));
}

#[test]
fn a_refresh_keeps_the_views_changed_since() {
    let (form, export) = inputs();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("refresh.swb");
    save(&form, &earlier(&export), &path);
    // 2 to 4 March.
    assert_eq!(view_rows(&path, "Submissions per day").1.len(), 3);

    // Change one view made at import, delete another, and add one.
    let (mut document, revision, _workspace) = project::open(&path).unwrap();
    let mut changed = document
        .saved_table("Submissions by submitter")
        .unwrap()
        .clone();
    changed
        .push(sensor_workbench::table_view::TableEdit::Info {
            text: "Mine now.".into(),
        })
        .unwrap();
    document.delete_table("Submissions by submitter").unwrap();
    document
        .add_saved_table("Submissions by submitter", changed)
        .unwrap();
    document
        .delete_table("Sampler locations (sampler)")
        .unwrap();
    let own = document.saved_table("Submissions").unwrap().clone();
    document.add_saved_table("My view", own).unwrap();
    project::save(&path, &document, &revision).unwrap();
    drop(_workspace);

    let (document, _, _workspace) = project::open(&path).unwrap();
    let refreshed = dataset::refresh(
        &document,
        &form,
        &export,
        &path,
        &ScanCancellation::default(),
    )
    .unwrap();
    drop(_workspace);
    assert_eq!(
        (refreshed.submissions_before, refreshed.submissions),
        (2, 3)
    );
    assert!(refreshed
        .views_updated
        .iter()
        .any(|view| view == "Submissions per day"));
    assert_eq!(refreshed.views_kept, ["Submissions by submitter"]);
    // The last submission was the first collection: its table is new.
    assert_eq!(refreshed.views_added, ["Collected sampler (collected)"]);
    assert!(!refreshed.info_kept);

    let names = views(&path);
    assert!(names.iter().any(|view| view == "My view"));
    assert!(!names
        .iter()
        .any(|view| view == "Sampler locations (sampler)"));
    // 2 to 9 March.
    assert_eq!(view_rows(&path, "Submissions per day").1.len(), 8);
    assert_eq!(view_rows(&path, "My view").1.len(), 3);
    let (document, _, _workspace) = project::open(&path).unwrap();
    assert_eq!(
        document
            .saved_table("Submissions by submitter")
            .unwrap()
            .info(),
        "Mine now."
    );
    assert!(document.info().contains("Submissions"));
    assert_eq!(Origin::of(&document).unwrap().submissions, 3);

    // Refreshing again rebuilds the same views, and keeps the changed one.
    let again = dataset::refresh(
        &document,
        &form,
        &export,
        &path,
        &ScanCancellation::default(),
    )
    .unwrap();
    assert_eq!((again.submissions_before, again.submissions), (3, 3));
    assert_eq!(again.views_kept, ["Submissions by submitter"]);
}

#[test]
fn a_refresh_needs_the_same_form() {
    let (form, export) = inputs();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("form.swb");
    save(&form, &export, &path);
    let (document, _, _workspace) = project::open(&path).unwrap();
    let mut other = form.clone();
    other.id = "another_form".into();
    let error = dataset::refresh(
        &document,
        &other,
        &export,
        &path,
        &ScanCancellation::default(),
    )
    .unwrap_err();
    assert!(error.to_string().contains("holds form"), "{error:#}");

    // A dataset that doesn't say where it came from can't be refreshed.
    let mut plain = document.clone();
    plain.set_app_data(dataset::APP, serde_json::Value::Null);
    let error =
        dataset::refresh(&plain, &form, &export, &path, &ScanCancellation::default()).unwrap_err();
    assert!(error.to_string().contains("doesn't say"), "{error:#}");
}

#[test]
fn an_update_from_files_rebuilds_the_dataset_and_remembers_them() {
    let (form, export) = inputs();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("files.swb");
    let files = |export: &str| Source::Files {
        export: Some(folder.path().join(export)),
        form: Some(fixture("sample_tracking.xml")),
    };
    dataset::save(
        &form,
        &earlier(&export),
        &Options::default(),
        files("march.zip"),
        &path,
        &ScanCancellation::default(),
    )
    .unwrap();
    let (document, _, _workspace) = project::open(&path).unwrap();
    let updated = dataset::update(
        &document,
        &form,
        &export,
        Some(files("april.zip")),
        &path,
        &ScanCancellation::default(),
    )
    .unwrap();
    assert_eq!((updated.submissions_before, updated.submissions), (2, 3));
    let (document, _, _workspace) = project::open(&path).unwrap();
    assert_eq!(Origin::of(&document).unwrap().source, files("april.zip"));
}

#[test]
fn an_update_keeps_a_servers_dataset_the_servers() {
    let (form, export) = inputs();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("server.swb");
    save(&form, &earlier(&export), &path);
    let (document, _, _workspace) = project::open(&path).unwrap();
    let before = Origin::of(&document).unwrap().source;
    dataset::update(
        &document,
        &form,
        &export,
        None,
        &path,
        &ScanCancellation::default(),
    )
    .unwrap();
    let (document, _, _workspace) = project::open(&path).unwrap();
    assert_eq!(Origin::of(&document).unwrap().source, before);
}

#[test]
fn a_stopped_refresh_leaves_the_dataset_as_it_was() {
    let (form, export) = inputs();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("stopped.swb");
    save(&form, &earlier(&export), &path);
    let saved = std::fs::read(&path).unwrap();
    let (document, _, _workspace) = project::open(&path).unwrap();
    let stop = ScanCancellation::default();
    stop.cancel();
    assert!(dataset::refresh(&document, &form, &export, &path, &stop).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), saved);
}

#[test]
fn submissions_central_did_not_decrypt_are_counted() {
    let (form, mut export) = inputs();
    let submissions = &mut export.tables[0];
    let status = column(submissions, "Status");
    submissions.rows[2][status] = "not decrypted".into();
    let prepared = swbench::export::prepare(&form, &export, &Options::default()).unwrap();
    assert_eq!(prepared.not_decrypted, 1);
    assert!(prepared
        .not_decrypted_note()
        .starts_with("1 encrypted submission came without answers"));
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("encrypted.swb");
    save(&form, &export, &path);
    let (document, _, _workspace) = project::open(&path).unwrap();
    assert!(document.info().contains("came without answers"));
}

/// A project's view tells of new submissions, but not of a refresh that
/// brought none.
#[test]
fn a_project_tells_of_a_refresh_that_brought_submissions() {
    let (form, export) = inputs();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("survey.swb");
    save(&form, &earlier(&export), &path);
    let mut project = Project::create(&folder.path().join("trial")).unwrap();
    project.push(project.adding(&path).unwrap()).unwrap();
    let mut versions = Versions::default();
    let mut view = {
        let (document, _, _workspace) = project::open(&path).unwrap();
        let history = document.saved_table("Submissions").unwrap();
        project
            .view_of("survey", &document.workspace, history)
            .unwrap()
    };
    view.used = versions.used(&project, &view, None, &[]);
    let refresh = |export: &Export| {
        let (document, _, _workspace) = project::open(&path).unwrap();
        let cancellation = ScanCancellation::default();
        dataset::refresh(&document, &form, export, &path, &cancellation).unwrap();
    };
    refresh(&earlier(&export));
    let said = versions.changes(&project, &view, None);
    assert!(said.is_empty(), "{said:?}");
    refresh(&export);
    let said = versions.changes(&project, &view, None);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("survey has changed: "), "{said:?}");
}
