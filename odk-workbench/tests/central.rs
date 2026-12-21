//! The Central client against a small stand-in for a Central server, which
//! answers as Central does and records what it was asked.
use odk_workbench::{
    central::{ExportQuery, Server, SessionEnded},
    export::{self, Options},
};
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
        ("GET", "/v1/projects/3/forms/sample_tracking/submissions.csv.zip") => {
            (200, fixture("sample_tracking.zip"))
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
        deleted_fields: false,
    };
    let download = session.download(3, "sample_tracking", &query).unwrap();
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
