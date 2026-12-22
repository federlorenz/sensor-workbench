//! Media questions and their files: what a form says they take, which of a
//! dataset's columns hold them, and finding the files in an export, the
//! local store and the dataset's submissions.
use odk_workbench::{
    dataset::{self, Origin, Source},
    export::{Export, Options},
    form::{Form, MediaKind},
    media::{self, MediaStore},
};
use sensor_workbench::{ingest::ScanCancellation, project};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn kinds(form: &Form) -> BTreeMap<String, MediaKind> {
    form.fields
        .iter()
        .filter_map(|field| Some((field.name().to_owned(), field.media?)))
        .collect()
}

fn expected() -> BTreeMap<String, MediaKind> {
    [
        ("photo", MediaKind::Image),
        ("voice_note", MediaKind::Audio),
        ("clip", MediaKind::Video),
        ("document", MediaKind::File),
        ("sample_photo", MediaKind::Image),
    ]
    .map(|(name, kind)| (name.to_owned(), kind))
    .into()
}

#[test]
fn forms_say_what_their_media_questions_take() {
    for file in ["site_photos.xml", "site_photos.xlsx"] {
        let form = Form::read(&fixture(file)).unwrap();
        assert_eq!(kinds(&form), expected(), "{file}");
    }
    assert_eq!(MediaKind::of_file_name("1.JPG"), MediaKind::Image);
    assert_eq!(MediaKind::of_file_name("1.m4a"), MediaKind::Audio);
    assert_eq!(MediaKind::of_file_name("1.mp4"), MediaKind::Video);
    assert_eq!(MediaKind::of_file_name("1.pdf"), MediaKind::File);
}

/// The media form saved as a dataset, opened.
fn saved(folder: &Path, source: Source) -> (PathBuf, Origin) {
    let form = Form::read(&fixture("site_photos.xml")).unwrap();
    let export = Export::read_zip(&fixture("site_photos.zip")).unwrap();
    let path = folder.join("photos.swb");
    dataset::save(
        &form,
        &export,
        &Options::default(),
        source,
        &path,
        &ScanCancellation::default(),
    )
    .unwrap();
    let (document, _, _workspace) = project::open(&path).unwrap();
    (path, Origin::of(&document).unwrap())
}

fn files() -> Source {
    Source::Files {
        export: Some(fixture("site_photos.zip")),
        form: Some(fixture("site_photos.xml")),
    }
}

#[test]
fn a_dataset_knows_its_media_columns() {
    let folder = tempfile::tempdir().unwrap();
    let (_, origin) = saved(folder.path(), files());
    assert_eq!(origin.media, expected());
}

#[test]
fn an_exports_media_files_are_found_by_name() {
    let zip = fixture("site_photos.zip");
    let photo = media::from_zip(&zip, "1717000000001.jpg").unwrap().unwrap();
    assert_eq!(&photo[..3], [0xFF, 0xD8, 0xFF], "a JPEG");
    assert!(media::from_zip(&zip, "nothing.jpg").unwrap().is_none());
    assert!(
        media::from_zip(&fixture("site_photos_no_media.zip"), "1717000000001.jpg")
            .unwrap()
            .is_none()
    );
    assert!(media::from_zip(&zip, "../site_photos.csv").is_err());
}

#[test]
fn the_store_keeps_each_forms_files_apart() {
    let folder = tempfile::tempdir().unwrap();
    let (_, origin) = saved(folder.path(), files());
    let store = MediaStore::new(folder.path().join("media"));
    assert!(store.get(&origin, "1717000000001.jpg").is_none());

    let progress = AtomicU64::new(0);
    let kept = store
        .keep_from_zip(
            &origin,
            &fixture("site_photos.zip"),
            &ScanCancellation::default(),
            &progress,
        )
        .unwrap();
    assert_eq!((kept, progress.load(Ordering::Relaxed)), (6, 6));
    let path = store.get(&origin, "1717000000001.jpg").unwrap();
    assert!(path.starts_with(folder.path().join("media/files/site_photos")));
    assert!(store.size() > 8000);

    // A server's form has a folder of its own.
    let mut server = origin.clone();
    server.source = Source::Server {
        url: "https://central.example.org:8443".into(),
        project: 3,
        form: "site_photos".into(),
    };
    assert!(store.get(&server, "1717000000001.jpg").is_none());
    let kept = store.put(&server, "1717000000001.jpg", b"bytes").unwrap();
    assert!(kept.starts_with(
        folder
            .path()
            .join("media/server/central.example.org_8443/3/site_photos")
    ));
    assert!(store.put(&server, "../escape.jpg", b"bytes").is_err());

    store.clear().unwrap();
    assert!(store.get(&origin, "1717000000001.jpg").is_none());
    assert_eq!(store.size(), 0);
}

#[test]
fn a_files_submission_is_found_from_its_name() {
    let folder = tempfile::tempdir().unwrap();
    let (path, _) = saved(folder.path(), files());
    let (document, revision, _workspace) = project::open(&path).unwrap();
    let find = |column: &str, name: &str| {
        media::submission_of(&document.workspace, &revision, column, name).unwrap()
    };
    assert_eq!(
        find("photo", "1717000000011.jpg").as_deref(),
        Some("uuid:bbbb0002")
    );
    // A repeat's rows carry their submission's ID.
    assert_eq!(
        find("sample_photo", "1717000000002.png").as_deref(),
        Some("uuid:bbbb0001")
    );
    assert_eq!(find("photo", "nothing.jpg"), None);
}

#[test]
fn an_exports_media_file_is_kept_when_first_shown() {
    use odk_workbench::media::Fetch;
    let folder = tempfile::tempdir().unwrap();
    let (path, origin) = saved(folder.path(), files());
    let (document, revision, _workspace) = project::open(&path).unwrap();
    let store = MediaStore::new(folder.path().join("media"));
    let fetch = Fetch {
        store: &store,
        origin: &origin,
        session: None,
        workspace: &document.workspace,
        revision: &revision,
    };
    let kept = fetch
        .file(
            "voice_note",
            "1717000000003.wav",
            &ScanCancellation::default(),
        )
        .unwrap();
    assert_eq!(&std::fs::read(&kept).unwrap()[..4], b"RIFF");
    assert_eq!(store.get(&origin, "1717000000003.wav"), Some(kept));

    // An export downloaded without its media can't give them.
    let mut bare = origin.clone();
    bare.source = Source::Files {
        export: Some(fixture("site_photos_no_media.zip")),
        form: None,
    };
    let bare_store = MediaStore::new(folder.path().join("other"));
    let error = Fetch {
        store: &bare_store,
        origin: &bare,
        session: None,
        workspace: &document.workspace,
        revision: &revision,
    }
    .file("photo", "1717000000001.jpg", &ScanCancellation::default())
    .unwrap_err();
    assert!(error.to_string().contains("with its media"), "{error:#}");
}
