//! The Central client against a small stand-in for a Central server, which
//! answers as Central does and records what it was asked.
use odk_workbench::{
    central::{EncryptionKey, ExportQuery, Server, SessionEnded, Stopped},
    export::{self, Options},
};
use sensor_workbench::ingest::ScanCancellation;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

const EMAIL: &str = "lead@example.org";
const PASSWORD: &str = "made-up-test-value";
const TOKEN: &str = "made-up-token";
const PASSPHRASE: &str = "made-up-passphrase";

/// A request as the stand-in received it.
#[derive(Clone, Debug)]
struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: String,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    fn parameter(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(parameter, _)| parameter == name)
            .map(|(_, value)| value.as_str())
    }
}

struct Central {
    server: Server,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Central {
    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
    fn request(&self, path: &str) -> Request {
        self.requests()
            .into_iter()
            .rev()
            .find(|request| request.path == path)
            .unwrap_or_else(|| panic!("nothing asked for {path}"))
    }
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
                out.push(u8::from_str_radix(hex, 16).unwrap());
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap()
}

/// Start the stand-in: one project with a published form and a draft.
fn central() -> Central {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&requests);
    let signed_out = Arc::new(AtomicBool::new(false));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut parts = line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let target = parts.next().unwrap_or_default().to_owned();
            let mut headers = Vec::new();
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                let header = header.trim_end();
                if header.is_empty() {
                    break;
                }
                let (name, value) = header.split_once(':').unwrap();
                headers.push((name.trim().to_owned(), value.trim().to_owned()));
            }
            let length = headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, value)| value.parse().unwrap());
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let (path, query) = target.split_once('?').unwrap_or((&target, ""));
            let request = Request {
                method,
                path: decode(path),
                query: query
                    .split('&')
                    .filter(|pair| !pair.is_empty())
                    .map(|pair| {
                        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
                        (decode(name), decode(value))
                    })
                    .collect(),
                headers,
                body: String::from_utf8(body).unwrap(),
            };
            recorded.lock().unwrap().push(request.clone());
            let (status, reply) = answer(&request, &signed_out);
            let head = format!(
                "HTTP/1.1 {status} Reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&reply).unwrap();
        }
    });
    Central {
        server: Server::parse(&format!("http://127.0.0.1:{port}/#/projects")).unwrap(),
        requests,
    }
}

fn json(value: serde_json::Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

/// What Central answers.
fn answer(request: &Request, signed_out: &AtomicBool) -> (u16, Vec<u8>) {
    let failed = |status: u16, message: &str| {
        (
            status,
            json(serde_json::json!({ "code": status as f64 + 0.1, "message": message })),
        )
    };
    if request.method == "POST" && request.path == "/v1/sessions" {
        let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
        return if body["email"] == EMAIL && body["password"] == PASSWORD {
            (
                200,
                json(serde_json::json!({
                    "token": TOKEN,
                    "csrf": "made-up-csrf",
                    "createdAt": "2026-12-21T10:00:00.000Z",
                    "expiresAt": "2026-12-22T10:00:00.000Z",
                })),
            )
        } else {
            failed(401, "Could not authenticate with the provided credentials.")
        };
    }
    if signed_out.load(Ordering::SeqCst)
        || request.header("Authorization") != Some(&format!("Bearer {TOKEN}"))
    {
        return failed(401, "Could not authenticate with the provided credentials.");
    }
    let extended = request.header("X-Extended-Metadata") == Some("true");
    match (request.method.as_str(), request.path.as_str()) {
        ("DELETE", "/v1/sessions/current") => {
            signed_out.store(true, Ordering::SeqCst);
            (200, json(serde_json::json!({ "success": true })))
        }
        ("GET", "/v1/users/current") => (
            200,
            json(serde_json::json!({
                "id": 5, "type": "user", "displayName": "Field Lead", "email": EMAIL,
                "createdAt": "2025-01-01T00:00:00.000Z",
            })),
        ),
        ("GET", "/v1/projects") => {
            let mut project = serde_json::json!({
                "id": 3, "name": "Air quality", "archived": null,
                "createdAt": "2025-01-01T00:00:00.000Z",
            });
            if extended {
                project["forms"] = 2.into();
                project["lastSubmission"] = "2026-03-09T14:02:30.500Z".into();
            }
            (200, json(serde_json::json!([project])))
        }
        ("GET", "/v1/projects/3/forms") => {
            let mut forms = serde_json::json!([
                {
                    "projectId": 3, "xmlFormId": "sample_tracking", "name": "Sample tracking",
                    "version": "2026010101", "state": "open",
                    "publishedAt": "2026-01-01T00:00:00.000Z",
                },
                {
                    "projectId": 3, "xmlFormId": "draft only", "name": null,
                    "version": "", "state": "open", "publishedAt": null,
                },
            ]);
            if extended {
                forms[0]["submissions"] = 3.into();
                forms[0]["lastSubmission"] = "2026-03-09T14:02:30.500Z".into();
            }
            (200, json(forms))
        }
        ("GET", "/v1/projects/3/forms/sample_tracking.xml") => {
            (200, fixture("sample_tracking.xml"))
        }
        // An entity list, filled by a form and by one since deleted.
        ("GET", "/v1/projects/3/datasets") => {
            let mut list = serde_json::json!({
                "name": "households", "projectId": 3, "createdAt": "2026-01-01T00:00:00.000Z",
            });
            if extended {
                list["entities"] = 3.into();
                list["lastEntity"] = "2026-02-03T09:00:00.000Z".into();
                list["conflicts"] = 0.into();
            }
            (200, json(serde_json::json!([list])))
        }
        ("GET", "/v1/projects/3/datasets/households") => (
            200,
            json(serde_json::json!({
                "name": "households", "projectId": 3,
                "properties": [
                    { "name": "people", "odataName": "people",
                      "forms": [{ "xmlFormId": "enrol", "name": "Enrol" }] },
                    { "name": "stove", "odataName": "stove",
                      "forms": [{ "xmlFormId": "gone", "name": null }] },
                    { "name": "version", "odataName": "version", "forms": [] },
                ],
            })),
        ),
        ("GET", "/v1/projects/3/datasets/households/entities.csv") => {
            (200, fixture("households.csv"))
        }
        ("GET", "/v1/projects/3/forms/enrol.xml") => (200, fixture("enrol.xml")),
        ("GET", "/v1/projects/3/forms/sample_tracking.xlsx") => {
            (200, fixture("sample_tracking.xlsx"))
        }
        // Its only version.
        ("GET", "/v1/projects/3/forms/sample_tracking/versions") => (
            200,
            json(serde_json::json!([{
                "xmlFormId": "sample_tracking", "version": "2026010101",
                "publishedAt": "2026-01-01T00:00:00.000Z",
            }])),
        ),
        ("GET", "/v1/projects/3/forms/sample_tracking/submissions.csv.zip") => {
            (200, fixture("sample_tracking.zip"))
        }
        ("GET", "/v1/projects/3/forms/sample_tracking/submissions/keys") => {
            (200, json(serde_json::json!([])))
        }
        // An encrypted form, with the project's managed key.
        ("GET", "/v1/projects/3/forms/secret_form/submissions/keys") => (
            200,
            json(serde_json::json!([
                { "id": 1, "public": "bWFkZS11cA==", "managed": true, "hint": "the usual one" },
                { "id": 4, "public": "b3du", "managed": false },
            ])),
        ),
        ("POST", "/v1/projects/3/forms/secret_form/submissions.csv.zip") => {
            let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
            if body == serde_json::json!({ "1": PASSPHRASE }) {
                (200, fixture("sample_tracking.zip"))
            } else {
                failed(
                    400,
                    "Could not perform decryption. Double check your passphrase.",
                )
            }
        }
        // A form with media.
        ("GET", "/v1/projects/3/forms/site_photos/submissions/uuid:bbbb0001/attachments/1717000000001.jpg") => (
            200,
            odk_workbench::media::from_zip(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/site_photos.zip"),
                "1717000000001.jpg",
            )
            .unwrap()
            .unwrap(),
        ),
        ("GET", "/v1/projects/3/forms/site_photos/submissions.csv.zip")
            if request.parameter("attachments") == Some("true") =>
        {
            (200, fixture("site_photos.zip"))
        }
        _ => failed(404, "Could not find the resource you were looking for."),
    }
}

#[test]
fn a_session_reads_projects_forms_and_submissions() {
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    assert_eq!(session.expires_at(), "2026-12-22T10:00:00.000Z");
    let sign_in = central.request("/v1/sessions");
    assert_eq!(sign_in.method, "POST");
    assert!(sign_in
        .header("Content-Type")
        .unwrap()
        .starts_with("application/json"));

    assert_eq!(session.user().unwrap().display_name, "Field Lead");

    let projects = session.projects().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(
        (projects[0].id, projects[0].name.as_str(), projects[0].forms),
        (3, "Air quality", Some(2))
    );

    // Drafts aren't listed: they have no submissions to export.
    let forms = session.forms(3).unwrap();
    assert_eq!(forms.len(), 1);
    assert_eq!(forms[0].title(), "Sample tracking");
    assert_eq!(forms[0].submissions, Some(3));
    assert_eq!(
        forms[0].last_submission.as_deref(),
        Some("2026-03-09T14:02:30.500Z")
    );

    let query = ExportQuery {
        filter: Some("__system/submissionDate gt 2026-03-01T00:00:00Z".into()),
        ..ExportQuery::default()
    };
    let download = session
        .download(3, "sample_tracking", &query, &ScanCancellation::default())
        .unwrap();
    assert_eq!(download.form.id, "sample_tracking");
    assert_eq!(download.export.tables.len(), 4);
    let prepared = export::prepare(&download.form, &download.export, &Options::default()).unwrap();
    assert_eq!(prepared.tables[0].rows.len(), 3);

    let zip = central.request("/v1/projects/3/forms/sample_tracking/submissions.csv.zip");
    assert_eq!(zip.parameter("attachments"), Some("false"));
    assert_eq!(zip.parameter("groupPaths"), Some("true"));
    assert_eq!(zip.parameter("splitSelectMultiples"), Some("false"));
    assert_eq!(zip.parameter("deletedFields"), Some("false"));
    assert_eq!(zip.parameter("$filter"), query.filter.as_deref());

    // Every read sends the token and nothing else secret; none is a change.
    for request in central.requests().iter().skip(1) {
        assert_eq!(request.method, "GET", "{request:?}");
        assert_eq!(
            request.header("Authorization"),
            Some(format!("Bearer {TOKEN}").as_str())
        );
        assert!(!request.body.contains(PASSWORD));
    }
    assert_eq!(
        central
            .request("/v1/projects")
            .header("X-Extended-Metadata"),
        Some("true")
    );
}

#[test]
fn signing_out_ends_the_session() {
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    session.clone().sign_out().unwrap();
    assert_eq!(central.request("/v1/sessions/current").method, "DELETE");
    let error = session.projects().unwrap_err();
    assert!(error.is::<SessionEnded>(), "{error:#}");
    // Signing out twice is fine.
    session.sign_out().unwrap();
}

#[test]
fn a_wrong_password_is_explained() {
    let central = central();
    let error = central.server.sign_in(EMAIL, "not-it").unwrap_err();
    assert!(error.to_string().contains("didn't accept"), "{error:#}");
    assert!(central.server.sign_in(EMAIL, "").is_err());
}

#[test]
fn errors_carry_centrals_reason() {
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    let error = session.form_xml(3, "no_such_form").unwrap_err().to_string();
    assert!(error.contains("no such project or form"), "{error}");
    assert!(error.contains("Could not find the resource"), "{error}");
}

#[test]
fn a_session_never_shows_its_token() {
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    let shown = format!("{session:?}");
    assert!(
        !shown.contains(TOKEN) && !shown.contains(PASSWORD),
        "{shown}"
    );
}

#[test]
fn nothing_answering_is_explained() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let server = Server::parse(&format!("http://localhost:{port}")).unwrap();
    let error = server.sign_in(EMAIL, PASSWORD).unwrap_err().to_string();
    assert!(error.starts_with("Could not reach localhost"), "{error}");
}

#[test]
fn encrypted_forms_are_decrypted_with_their_passphrases() {
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    assert!(session
        .encryption_keys(3, "sample_tracking")
        .unwrap()
        .is_empty());
    let keys = session.encryption_keys(3, "secret_form").unwrap();
    assert_eq!(
        keys,
        [
            EncryptionKey {
                id: 1,
                managed: true,
                hint: Some("the usual one".into()),
            },
            EncryptionKey {
                id: 4,
                managed: false,
                hint: None,
            },
        ]
    );

    let query = ExportQuery {
        passphrases: [(1, PASSPHRASE.to_owned())].into(),
        ..ExportQuery::default()
    };
    let zip = session
        .submissions_zip(3, "secret_form", &query, &ScanCancellation::default())
        .unwrap();
    assert_eq!(zip, fixture("sample_tracking.zip"));
    // The passphrase goes in the body, with the export's choices still in
    // the address, and nowhere else.
    let sent = central.request("/v1/projects/3/forms/secret_form/submissions.csv.zip");
    assert_eq!(sent.method, "POST");
    assert_eq!(sent.parameter("attachments"), Some("false"));
    assert!(sent.query.iter().all(|(_, value)| value != PASSPHRASE));
    assert!(sent.body.contains(PASSPHRASE));
    assert!(!format!("{query:?}").contains(PASSPHRASE));

    let wrong = ExportQuery {
        passphrases: [(1, "not-it".to_owned())].into(),
        ..ExportQuery::default()
    };
    let error = session
        .submissions_zip(3, "secret_form", &wrong, &ScanCancellation::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("check the passphrase"), "{error}");
}

#[test]
fn a_download_can_be_stopped() {
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    let stop = ScanCancellation::default();
    stop.cancel();
    let error = session
        .download(3, "sample_tracking", &ExportQuery::default(), &stop)
        .unwrap_err();
    assert!(error.is::<Stopped>(), "{error:#}");
}

#[test]
fn media_files_come_one_at_a_time_or_with_the_export() {
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    let photo = session
        .attachment(
            3,
            "site_photos",
            "uuid:bbbb0001",
            "1717000000001.jpg",
            &ScanCancellation::default(),
        )
        .unwrap();
    assert_eq!(&photo[..3], [0xFF, 0xD8, 0xFF], "a JPEG");
    let error = session
        .attachment(
            3,
            "site_photos",
            "uuid:bbbb0001",
            "missing.jpg",
            &ScanCancellation::default(),
        )
        .unwrap_err();
    assert!(format!("{error:#}").contains("missing.jpg"), "{error:#}");

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("export.zip");
    let progress = std::sync::atomic::AtomicU64::new(0);
    session
        .export_with_media(
            3,
            "site_photos",
            &ExportQuery::default(),
            &path,
            &ScanCancellation::default(),
            &progress,
        )
        .unwrap();
    let written = std::fs::read(&path).unwrap();
    assert_eq!(written, fixture("site_photos.zip"));
    assert_eq!(
        progress.load(std::sync::atomic::Ordering::Relaxed),
        written.len() as u64
    );
}

#[test]
fn a_servers_media_file_is_downloaded_once_and_kept() {
    use odk_workbench::{
        dataset::{self, Origin, Source},
        export::Export,
        form::Form,
        media::{Fetch, MediaStore, NeedsSignIn},
    };
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("photos.swb");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    dataset::save(
        &Form::read(&fixtures.join("site_photos.xml")).unwrap(),
        &Export::read_zip(&fixtures.join("site_photos_no_media.zip")).unwrap(),
        &Options::default(),
        Source::Server {
            url: central.server.url().to_owned(),
            project: 3,
            form: "site_photos".into(),
        },
        &path,
        &ScanCancellation::default(),
    )
    .unwrap();
    let (document, revision, _workspace) = sensor_workbench::project::open(&path).unwrap();
    let origin = Origin::of(&document).unwrap();
    let store = MediaStore::new(folder.path().join("media"));
    let fetch = |session| Fetch {
        store: &store,
        origin: &origin,
        dataset: None,
        session,
        workspace: &document.workspace,
        revision: &revision,
    };

    // Signed out, a file not kept yet needs a sign-in.
    let error = fetch(None)
        .file("photo", "1717000000001.jpg", &ScanCancellation::default())
        .unwrap_err();
    assert!(error.downcast_ref::<NeedsSignIn>().is_some(), "{error:#}");

    let kept = fetch(Some(&session))
        .file("photo", "1717000000001.jpg", &ScanCancellation::default())
        .unwrap();
    assert_eq!(&std::fs::read(&kept).unwrap()[..3], [0xFF, 0xD8, 0xFF]);
    let asked = |requests: &[Request]| {
        requests
            .iter()
            .filter(|request| request.path.ends_with("/attachments/1717000000001.jpg"))
            .count()
    };
    assert_eq!(asked(&central.requests()), 1);
    // Kept, it is shown again without the server, signed in or not.
    let again = fetch(None)
        .file("photo", "1717000000001.jpg", &ScanCancellation::default())
        .unwrap();
    assert_eq!(again, kept);
    assert_eq!(asked(&central.requests()), 1);
}

#[test]
fn entity_lists_come_with_what_their_forms_ask() {
    use odk_workbench::{central::Unavailable, form::FieldKind};
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    let lists = session.entity_lists(3).unwrap();
    assert_eq!(lists.len(), 1);
    assert_eq!(
        (
            lists[0].name.as_str(),
            lists[0].entities,
            lists[0].conflicts
        ),
        ("households", Some(3), Some(0))
    );
    let list = session
        .entity_list(3, "households", &ScanCancellation::default())
        .unwrap();
    assert_eq!(list.rows.len(), 3);
    assert_eq!(list.kinds["people"], FieldKind::Integer);
    assert_eq!(list.kinds["geometry"], FieldKind::Geopoint);
    // A server without entities, or an account that can't see them.
    assert!(session.entity_lists(9).unwrap_err().is::<Unavailable>());
}

#[test]
fn a_forms_excel_file_comes_with_it_when_there_is_one() {
    let central = central();
    let session = central.server.sign_in(EMAIL, PASSWORD).unwrap();
    let go = ScanCancellation::default();
    let download = session
        .download(3, "sample_tracking", &ExportQuery::default(), &go)
        .unwrap();
    assert_eq!(
        download.form.workbook.unwrap().bytes(),
        fixture("sample_tracking.xlsx")
    );
    assert_eq!(session.form_workbook(3, "enrol", &go).unwrap(), None);
}
