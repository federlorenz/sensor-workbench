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
        dataset: None,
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
        dataset: None,
        session: None,
        workspace: &document.workspace,
        revision: &revision,
    }
    .file("photo", "1717000000001.jpg", &ScanCancellation::default())
    .unwrap_err();
    assert!(error.to_string().contains("with its media"), "{error:#}");
}

#[test]
fn a_dataset_keeps_its_media_in_its_file_to_be_sent() {
    use odk_workbench::media::Fetch;
    let folder = tempfile::tempdir().unwrap();
    let (path, origin) = saved(folder.path(), files());
    let (document, revision, workspace) = project::open(&path).unwrap();
    let columns: Vec<String> = origin.media.keys().cloned().collect();
    let names = media::names(&document.workspace, &revision, &columns).unwrap();
    assert_eq!(
        names.keys().map(String::as_str).collect::<Vec<_>>(),
        [
            "1717000000001.jpg",
            "1717000000002.png",
            "1717000000003.wav",
            "1717000000004.mp4",
            "1717000000005.txt",
            "1717000000011.jpg"
        ]
    );
    assert_eq!(names["1717000000002.png"], "sample_photo");

    let store = MediaStore::new(folder.path().join("media"));
    let fetch = Fetch {
        store: &store,
        origin: &origin,
        dataset: Some(&path),
        session: None,
        workspace: &document.workspace,
        revision: &revision,
    };
    let (cancellation, progress) = (ScanCancellation::default(), AtomicU64::new(0));
    let (added, missing) =
        media::keep_in_dataset(&fetch, &path, &names, &cancellation, &progress).unwrap();
    assert_eq!((added, missing.len()), (6, 0));
    assert_eq!(progress.load(Ordering::Relaxed), 6);
    // Doing it again adds nothing.
    let (added, _) =
        media::keep_in_dataset(&fetch, &path, &names, &cancellation, &progress).unwrap();
    assert_eq!(added, 0);
    let wav = std::fs::read(store.get(&origin, "1717000000003.wav").unwrap()).unwrap();

    // Updated from an export, it still keeps them.
    let form = Form::read(&fixture("site_photos.xml")).unwrap();
    let export = Export::read_zip(&fixture("site_photos.zip")).unwrap();
    drop(workspace);
    dataset::update(&document, &form, &export, None, &path, &cancellation).unwrap();
    assert_eq!(project::files(&path, dataset::APP).unwrap().len(), 6);

    // Sent to someone without the export or a store, it shows them.
    let elsewhere = tempfile::tempdir().unwrap();
    let sent = elsewhere.path().join("sent.swb");
    std::fs::copy(&path, &sent).unwrap();
    let (document, revision, _workspace) = project::open(&sent).unwrap();
    let mut origin = Origin::of(&document).unwrap();
    origin.source = Source::Files {
        export: Some(elsewhere.path().join("gone.zip")),
        form: None,
    };
    let their_store = MediaStore::new(elsewhere.path().join("media"));
    let theirs = Fetch {
        store: &their_store,
        origin: &origin,
        dataset: Some(&sent),
        session: None,
        workspace: &document.workspace,
        revision: &revision,
    };
    let shown = theirs
        .file("voice_note", "1717000000003.wav", &cancellation)
        .unwrap();
    assert_eq!(std::fs::read(shown).unwrap(), wav);

    // And saves them all in a folder.
    let out = elsewhere.path().join("media folder");
    let (copied, missing) =
        media::copy_to_folder(&theirs, &out, &names, &cancellation, &progress).unwrap();
    assert_eq!((copied, missing.len()), (6, 0));
    assert_eq!(std::fs::read(out.join("1717000000003.wav")).unwrap(), wav);

    project::remove_files(&sent, dataset::APP).unwrap();
    let error = Fetch {
        store: &MediaStore::new(elsewhere.path().join("empty")),
        ..theirs
    }
    .file("voice_note", "1717000000003.wav", &cancellation)
    .unwrap_err();
    assert!(error.to_string().contains("no longer at"), "{error:#}");
    assert!(project::files(&sent, dataset::APP).unwrap().is_empty());
}

#[test]
fn files_that_cant_be_had_are_listed_not_fatal() {
    use odk_workbench::media::Fetch;
    let folder = tempfile::tempdir().unwrap();
    let (path, mut origin) = saved(folder.path(), files());
    origin.source = Source::Files {
        export: Some(fixture("site_photos_no_media.zip")),
        form: None,
    };
    let (document, revision, _workspace) = project::open(&path).unwrap();
    let store = MediaStore::new(folder.path().join("media"));
    let fetch = Fetch {
        store: &store,
        origin: &origin,
        dataset: Some(&path),
        session: None,
        workspace: &document.workspace,
        revision: &revision,
    };
    let names = BTreeMap::from([("1717000000001.jpg".to_owned(), "photo".to_owned())]);
    let (cancellation, progress) = (ScanCancellation::default(), AtomicU64::new(0));
    let (added, missing) =
        media::keep_in_dataset(&fetch, &path, &names, &cancellation, &progress).unwrap();
    assert_eq!(added, 0);
    assert_eq!(missing.len(), 1);
    assert!(missing[0].1.contains("with its media"), "{missing:?}");
}
