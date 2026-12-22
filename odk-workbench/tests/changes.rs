//! Downloading only what changed, against a stand-in for Central whose
//! submissions arrive, are edited, reviewed, deleted and restored: what
//! comes must always be what a full export gives.
use odk_workbench::{
    central::{ExportQuery, Server, Session, SessionEnded},
    changes::{Downloads, Fetched},
    export::Export,
};
use sensor_workbench::ingest::ScanCancellation;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

#[derive(Clone, Default)]
struct Submission {
    id: String,
    created: u64,
    updated: Option<u64>,
    review: Option<&'static str>,
    edits: u32,
    submitter: usize,
    present: usize,
    expected: usize,
    /// Each sampler's readings.
    samplers: Vec<Vec<u32>>,
    deleted: bool,
}

struct State {
    submissions: Vec<Submission>,
    submitters: [String; 2],
    clock: u64,
    version: u32,
    extra_column: bool,
    /// The filter of each export asked for.
    exports: Vec<Option<String>>,
    signed_out: bool,
    versions_read: usize,
    /// Whether filtered exports leave a submission out.
    broken: bool,
}

fn stamp(tick: u64) -> String {
    format!(
        "2026-03-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        1 + tick / 86400,
        tick / 3600 % 24,
        tick / 60 % 60,
        tick % 60,
        tick % 1000
    )
}

impl State {
    fn new() -> Self {
        Self {
            submissions: Vec::new(),
            submitters: ["Enumerator A".into(), "Enumerator, B".into()],
            clock: 100,
            version: 1,
            extra_column: false,
            exports: Vec::new(),
            signed_out: false,
            versions_read: 0,
            broken: false,
        }
    }
    fn tick(&mut self) -> u64 {
        self.clock += 37;
        self.clock
    }
    fn add(&mut self, samplers: Vec<Vec<u32>>) -> usize {
        let created = self.tick();
        self.submissions.push(Submission {
            id: format!("uuid:s{:04}", self.submissions.len()),
            created,
            samplers,
            ..Submission::default()
        });
        self.submissions.len() - 1
    }
    /// Newest first, as Central lists and exports them.
    fn live(&self) -> impl Iterator<Item = &Submission> {
        self.submissions.iter().rev().filter(|s| !s.deleted)
    }
    fn list(&self) -> serde_json::Value {
        self.live()
            .map(|s| {
                serde_json::json!({
                    "instanceId": s.id, "createdAt": stamp(s.created),
                    "updatedAt": s.updated.map(stamp), "reviewState": s.review,
                    "deviceId": null, "submitter": {"displayName": self.submitters[s.submitter]},
                    "currentVersion": {"instanceId": format!("{}-{}", s.id, s.edits)},
                })
            })
            .collect()
    }
    fn export(&self, filter: Option<&str>, gone: bool) -> Vec<u8> {
        // The two conditions the client may join with `or`.
        let since = |field: &str| {
            filter.and_then(|filter| {
                filter
                    .split(" or ")
                    .find_map(|part| part.strip_prefix(&format!("__system/{field} ge ")))
                    .map(str::to_owned)
            })
        };
        let (created, updated) = (since("submissionDate"), since("updatedAt"));
        let rows: Vec<&Submission> = self
            .live()
            .filter(|s| {
                filter.is_none()
                    || created.as_ref().is_some_and(|c| stamp(s.created) >= *c)
                    || (s.updated).is_some_and(|u| updated.as_ref().is_some_and(|c| stamp(u) >= *c))
            })
            .skip(usize::from(self.broken && filter.is_some()))
            .collect();
        let mut root = csv::Writer::from_writer(Vec::new());
        let mut headers = vec![
            "SubmissionDate",
            "answer",
            "meta-instanceID",
            "KEY",
            "SubmitterName",
            "AttachmentsPresent",
            "AttachmentsExpected",
            "ReviewState",
            "Edits",
        ];
        if self.extra_column {
            headers.push("Later");
        }
        if gone {
            headers.push("gone");
        }
        root.write_record(&headers).unwrap();
        let mut sampler = csv::Writer::from_writer(Vec::new());
        sampler
            .write_record(["sampler_id", "PARENT_KEY", "KEY"])
            .unwrap();
        let mut reading = csv::Writer::from_writer(Vec::new());
        reading.write_record(["flow", "PARENT_KEY", "KEY"]).unwrap();
        for s in rows {
            let mut row = vec![
                stamp(s.created),
                format!("answer, edited {} times", s.edits),
                format!("{}-{}", s.id, s.edits),
                s.id.clone(),
                self.submitters[s.submitter].clone(),
                s.present.to_string(),
                s.expected.to_string(),
                s.review.unwrap_or_default().to_owned(),
                s.edits.to_string(),
            ];
            if self.extra_column {
                row.push("x".into());
            }
            if gone {
                row.push("was asked".into());
            }
            root.write_record(&row).unwrap();
            for (i, readings) in s.samplers.iter().enumerate() {
                let key = format!("{}/g/sampler[{}]", s.id, i + 1);
                sampler
                    .write_record([&format!("{i}"), &s.id, &key])
                    .unwrap();
                for (j, flow) in readings.iter().enumerate() {
                    reading
                        .write_record([
                            &flow.to_string(),
                            &key,
                            &format!("{key}/reading[{}]", j + 1),
                        ])
                        .unwrap();
                }
            }
        }
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, table) in [
            ("f.csv", root),
            ("f-sampler.csv", sampler),
            ("f-reading.csv", reading),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&table.into_inner().unwrap()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    fn versions(&self) -> serde_json::Value {
        (1..=self.version)
            .map(|version| {
                serde_json::json!({
                    "version": if version == 1 { String::new() } else { version.to_string() },
                    "publishedAt": stamp(u64::from(version)),
                })
            })
            .collect()
    }
    /// The first version, which has no name, had a question more.
    fn xml(&self, version: u32) -> String {
        let (name, more) = match version {
            1 => (String::new(), "<gone/>"),
            version => (version.to_string(), ""),
        };
        format!(
            r#"<h:html xmlns="http://www.w3.org/2002/xforms" xmlns:h="http://www.w3.org/1999/xhtml">
<h:head><h:title>F</h:title><model><instance><data id="f" version="{name}"><answer/><g><sampler><sampler_id/><reading><flow/></reading></sampler></g>{more}<meta><instanceID/></meta></data></instance>
<bind nodeset="/data/answer" type="string"/></model></h:head><h:body><input ref="/data/answer"><label>A</label></input>
<group ref="/data/g/sampler"><repeat nodeset="/data/g/sampler"><input ref="/data/g/sampler/sampler_id"/>
<group ref="/data/g/sampler/reading"><repeat nodeset="/data/g/sampler/reading"><input ref="/data/g/sampler/reading/flow"/></repeat></group></repeat></group></h:body></h:html>"#
        )
    }
    fn answer(&mut self, target: &str) -> (u16, Vec<u8>) {
        if target == "/v1/sessions" {
            return (200, br#"{"token":"t","expiresAt":""}"#.to_vec());
        }
        if self.signed_out {
            return (401, b"{}".to_vec());
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let path = path.replace("%3A", ":");
        let base = "/v1/projects/1/forms/f";
        if path == format!("{base}.xml") {
            return (200, self.xml(self.version).into_bytes());
        }
        if path == format!("{base}/versions") {
            return (200, self.versions().to_string().into_bytes());
        }
        if let Some(version) = path
            .strip_prefix(&format!("{base}/versions/"))
            .and_then(|rest| rest.strip_suffix(".xml"))
        {
            self.versions_read += 1;
            let version = if version == "___" {
                1
            } else {
                version.parse().unwrap()
            };
            return (200, self.xml(version).into_bytes());
        }
        if path == format!("{base}/submissions") {
            return (200, self.list().to_string().into_bytes());
        }
        if path == format!("{base}/submissions.csv.zip") {
            let filter = query
                .split('&')
                .find_map(|pair| {
                    pair.strip_prefix("$filter=")
                        .or_else(|| pair.strip_prefix("%24filter="))
                })
                .map(|filter| {
                    filter
                        .replace("%20", " ")
                        .replace('+', " ")
                        .replace("%2F", "/")
                        .replace("%3A", ":")
                });
            let zip = self.export(filter.as_deref(), query.contains("deletedFields=true"));
            self.exports.push(filter);
            return (200, zip);
        }
        if let Some(id) = path
            .strip_prefix(&format!("{base}/submissions/"))
            .and_then(|rest| rest.strip_suffix("/attachments"))
        {
            let s = self.submissions.iter().find(|s| s.id == id).unwrap();
            let files: serde_json::Value = (0..s.expected)
                .map(|i| serde_json::json!({"name": format!("{i}.jpg"), "exists": i < s.present}))
                .collect();
            return (200, files.to_string().into_bytes());
        }
        (404, b"{}".to_vec())
    }
}

fn central() -> (Session, Arc<Mutex<State>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(State::new()));
    let served = Arc::clone(&state);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let target = line
                .split_whitespace()
                .nth(1)
                .unwrap_or_default()
                .to_owned();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some(value) = header.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let (status, reply) = served.lock().unwrap().answer(&target);
            let head = format!(
                "HTTP/1.1 {status} Reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            );
            stream.write_all(head.as_bytes()).unwrap();
            stream.write_all(&reply).unwrap();
        }
    });
    let session = Server::parse(&format!("http://127.0.0.1:{port}"))
        .unwrap()
        .sign_in("made-up@example.org", "made-up")
        .unwrap();
    (session, state)
}

/// Download, check it is what a full export gives, and say how it came.
fn refresh(downloads: &Downloads, session: &Session, state: &Mutex<State>, what: &str) -> Fetched {
    let (download, fetched) = downloads
        .download(
            session,
            1,
            "f",
            &ExportQuery::default(),
            &ScanCancellation::default(),
        )
        .unwrap();
    let gone = state.lock().unwrap().version > 1;
    assert_eq!(download.form.older.len(), usize::from(gone), "{what}");
    let full = Export::from_zip(&state.lock().unwrap().export(None, gone)).unwrap();
    assert_eq!(download.export, full, "{what}");
    fetched
}

fn changes(new: usize, changed: usize, deleted: usize) -> Fetched {
    Fetched::Changes {
        new,
        changed,
        deleted,
    }
}

#[test]
fn only_what_changed_is_downloaded() {
    let folder = tempfile::tempdir().unwrap();
    let downloads = Downloads::new(folder.path());
    let (session, state) = central();
    let go = |what: &str| refresh(&downloads, &session, &state, what);
    let exports = || std::mem::take(&mut state.lock().unwrap().exports);
    for i in 0..20 {
        state.lock().unwrap().add(vec![vec![i, i + 1], vec![]]);
    }
    assert_eq!(go("first"), Fetched::Everything);
    assert_eq!(exports(), [None]);

    assert_eq!(go("nothing"), changes(0, 0, 0));
    assert!(exports().is_empty(), "nothing changed, nothing exported");

    {
        let mut state = state.lock().unwrap();
        state.add(vec![vec![7]]);
        state.add(vec![]);
        let at = state.tick();
        state.submissions[3].updated = Some(at);
        state.submissions[3].edits = 1;
        state.submissions[3].samplers = vec![vec![], vec![9, 9], vec![1]];
        let at = state.tick();
        state.submissions[5].updated = Some(at);
        state.submissions[5].review = Some("approved");
        state.submissions[8].deleted = true;
    }
    assert_eq!(go("some of each"), changes(2, 2, 1));
    let asked = exports();
    assert_eq!(asked.len(), 1);
    let filter = asked[0].as_deref().unwrap();
    assert!(
        filter.contains("submissionDate ge") && filter.contains(" or __system/updatedAt ge"),
        "{filter}"
    );

    state.lock().unwrap().submissions[9].deleted = true;
    assert_eq!(go("a deletion alone"), changes(0, 0, 1));
    assert!(exports().is_empty());

    // Photos that arrive later change nothing in the list.
    {
        let mut state = state.lock().unwrap();
        let late = state.add(vec![]);
        state.submissions[late].expected = 2;
    }
    go("waiting for photos");
    let late = state.lock().unwrap().submissions.len() - 1;
    state.lock().unwrap().submissions[late].present = 2;
    exports();
    assert_eq!(go("photos arrived"), changes(0, 0, 0));
    assert!(exports().is_empty());
}

#[test]
fn everything_is_downloaded_when_unsure() {
    let folder = tempfile::tempdir().unwrap();
    let downloads = Downloads::new(folder.path());
    let (session, state) = central();
    let go = |what: &str| refresh(&downloads, &session, &state, what);
    for i in 0..10 {
        state.lock().unwrap().add(vec![vec![i]]);
    }
    go("first");

    state.lock().unwrap().version = 2;
    assert_eq!(go("a new version of the form"), Fetched::Everything);
    // The first version's questions come with it, and stay with what is
    // put together; its definition is downloaded once.
    state.lock().unwrap().add(vec![]);
    assert_eq!(go("after the new version"), changes(1, 0, 0));
    assert_eq!(state.lock().unwrap().versions_read, 1);

    state.lock().unwrap().extra_column = true;
    state.lock().unwrap().add(vec![]);
    assert_eq!(go("a new column"), Fetched::Everything);

    // A renamed submitter shows in the list, but not in any time.
    state.lock().unwrap().submitters[0] = "Renamed".into();
    assert_eq!(go("a renamed submitter"), Fetched::Everything);

    // A restored submission is an old one again.
    state.lock().unwrap().submissions[0].deleted = true;
    assert_eq!(go("deleted"), changes(0, 0, 1));
    state.lock().unwrap().submissions[0].deleted = false;
    assert_eq!(go("restored"), Fetched::Everything);

    // A server that leaves some of what changed out.
    state.lock().unwrap().broken = true;
    state.lock().unwrap().add(vec![]);
    assert_eq!(go("an incomplete part"), Fetched::Everything);
    state.lock().unwrap().broken = false;

    // Most of them new.
    for _ in 0..30 {
        state.lock().unwrap().add(vec![]);
    }
    assert_eq!(go("mostly new"), Fetched::Everything);

    // A damaged file is as good as none.
    let mut kept = folder.path().to_owned();
    while kept.is_dir() {
        kept = std::fs::read_dir(&kept)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
    }
    std::fs::write(&kept, b"not a zip").unwrap();
    assert_eq!(go("a damaged file"), Fetched::Everything);
    assert_eq!(go("and kept again"), changes(0, 0, 0));

    state.lock().unwrap().signed_out = true;
    let error = downloads
        .download(
            &session,
            1,
            "f",
            &ExportQuery::default(),
            &ScanCancellation::default(),
        )
        .unwrap_err();
    assert!(error.is::<SessionEnded>(), "{error:#}");
}

#[test]
fn a_decrypting_download_is_not_kept() {
    let folder = tempfile::tempdir().unwrap();
    let downloads = Downloads::new(folder.path());
    let (session, state) = central();
    state.lock().unwrap().add(vec![]);
    let query = ExportQuery {
        passphrases: [(1, "made-up".to_owned())].into(),
        ..ExportQuery::default()
    };
    let (_, fetched) = downloads
        .download(&session, 1, "f", &query, &ScanCancellation::default())
        .unwrap();
    assert_eq!(fetched, Fetched::Everything);
    assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
}

/// Whatever happens on the server, in any order.
#[test]
fn any_changes_give_what_a_full_export_does() {
    let (mut partial, mut total) = (0, 0);
    for seed in 1..=40_u64 {
        let folder = tempfile::tempdir().unwrap();
        let downloads = Downloads::new(folder.path());
        let (session, state) = central();
        let mut random = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut roll = move |sides: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random >> 11) as usize % sides
        };
        for _ in 0..roll(40) {
            let samplers = (0..roll(3)).map(|i| vec![i as u32; roll(3)]).collect();
            state.lock().unwrap().add(samplers);
        }
        refresh(&downloads, &session, &state, "first");
        for round in 0..8 {
            for _ in 0..roll(4) {
                let mut state = state.lock().unwrap();
                if state.submissions.is_empty() || roll(3) == 0 {
                    let new = state.add((0..roll(3)).map(|i| vec![i as u32; 2]).collect());
                    state.submissions[new].submitter = roll(2);
                    state.submissions[new].expected = roll(3);
                    continue;
                }
                let at = state.tick();
                let count = state.submissions.len();
                let s = &mut state.submissions[roll(count)];
                match roll(5) {
                    0 => {
                        s.edits += 1;
                        s.updated = Some(at);
                        s.review = Some("edited");
                        s.samplers = (0..roll(4)).map(|i| vec![i as u32 + 50; roll(3)]).collect();
                    }
                    1 => {
                        s.review = Some("approved");
                        s.updated = Some(at);
                    }
                    2 => s.deleted = true,
                    3 => s.deleted = false,
                    _ => s.present = s.expected,
                }
            }
            let what = format!("seed {seed}, round {round}");
            total += 1;
            partial +=
                usize::from(refresh(&downloads, &session, &state, &what) != Fetched::Everything);
        }
    }
    // Most rounds change little, and so should download little.
    assert!(partial * 2 > total, "{partial} of {total} were partial");
}
