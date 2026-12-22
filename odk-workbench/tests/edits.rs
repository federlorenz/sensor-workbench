//! Changes to a server, against a stand-in that keeps Central's rules: an
//! edit names the version it replaces, deletions can be undone, and
//! entities are added together or not at all.
use odk_workbench::{
    central::{Server, Session, Unsure},
    edits::{
        self, add_entities, deleted_entities, deleted_submissions, entities_from_csv, new_entity,
        plan_entities, plan_submissions, Entities, Place, Planned, Review, Submissions,
    },
    form::Form,
};
use sensor_workbench::ingest::ScanCancellation;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{atomic::AtomicU64, Arc, Mutex},
};

#[derive(Clone)]
struct Kept {
    xml: String,
    review: Option<String>,
    comments: Vec<String>,
    deleted: bool,
}

#[derive(Clone)]
struct Thing {
    label: String,
    version: u64,
    data: BTreeMap<String, String>,
    deleted: bool,
}

#[derive(Default)]
struct State {
    submissions: BTreeMap<String, Kept>,
    entities: BTreeMap<String, Thing>,
    /// The method and path of every request that isn't a read.
    writes: Vec<String>,
    /// Take the next write but hang up without an answer.
    hang_up: bool,
}

fn inside(xml: &str, name: &str) -> Option<String> {
    let start = xml.find(&format!("<{name}>"))? + name.len() + 2;
    Some(xml[start..start + xml[start..].find("</")?].to_owned())
}

impl State {
    fn answer(&mut self, method: &str, target: &str, body: &str) -> (u16, Value) {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let path = path.replace("%3A", ":");
        let missing = (404, json!({"message": "Could not find the resource."}));
        let ok = (200, json!({"success": true}));
        if let Some(rest) = path.strip_prefix("/v1/projects/3/forms/visit/submissions") {
            let mut parts = rest.trim_start_matches('/').splitn(2, '/');
            let id = parts.next().unwrap_or_default().to_owned();
            let action = parts.next().unwrap_or_default();
            if id.is_empty() {
                let deleted = query == "deleted=true";
                return (
                    200,
                    self.submissions
                        .iter()
                        .filter(|(_, kept)| kept.deleted == deleted)
                        .map(|(id, kept)| {
                            json!({"instanceId": id, "createdAt": "2026-03-02T08:10:05.100Z",
                                "reviewState": kept.review,
                                "deletedAt": kept.deleted.then_some("2026-03-05T00:00:00.000Z"),
                                "submitter": {"displayName": "Enumerator A"}})
                        })
                        .collect(),
                );
            }
            if let Some(id) = id.strip_suffix(".xml") {
                return match self.submissions.get(id) {
                    Some(kept) => (200, Value::String(kept.xml.clone())),
                    None => missing,
                };
            }
            let Some(kept) = self.submissions.get_mut(&id) else {
                return missing;
            };
            if kept.deleted != (action == "restore") {
                return missing;
            }
            match (method, action) {
                ("PATCH", "") => {
                    let state = serde_json::from_str::<Value>(body).unwrap();
                    kept.review = state["reviewState"].as_str().map(str::to_owned);
                }
                ("PUT", "") => {
                    // The version it replaces must be the current one.
                    if inside(body, "deprecatedID") != inside(&kept.xml, "instanceID") {
                        return (409, json!({"message": "Submission edit conflict."}));
                    }
                    kept.xml = body.to_owned();
                    kept.review = Some("edited".into());
                }
                ("DELETE", "") => kept.deleted = true,
                ("POST", "restore") => kept.deleted = false,
                ("POST", "comments") => kept.comments.push(
                    serde_json::from_str::<Value>(body).unwrap()["body"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                ),
                _ => return missing,
            }
            return ok;
        }
        let Some(rest) = path.strip_prefix("/v1/projects/3/datasets/homes/entities") else {
            return missing;
        };
        let mut parts = rest.trim_start_matches('/').splitn(2, '/');
        let id = parts.next().unwrap_or_default().to_owned();
        let action = parts.next().unwrap_or_default();
        let show = |id: &str, thing: &Thing| {
            json!({"uuid": id, "deletedAt": thing.deleted.then_some("2026-03-05T00:00:00.000Z"),
                "currentVersion": {"label": thing.label, "version": thing.version,
                    "data": thing.data}})
        };
        match (method, id.as_str()) {
            ("GET", "") => {
                return (
                    200,
                    self.entities
                        .iter()
                        .filter(|(_, thing)| thing.deleted == (query == "deleted=true"))
                        .map(|(id, thing)| show(id, thing))
                        .collect(),
                )
            }
            ("POST", "") => {
                let body: Value = serde_json::from_str(body).unwrap();
                let new = body["entities"].as_array().unwrap();
                assert!(body["source"]["name"].is_string());
                if new
                    .iter()
                    .any(|new| self.entities.contains_key(new["uuid"].as_str().unwrap()))
                {
                    return (409, json!({"message": "A resource already exists."}));
                }
                for new in new {
                    self.entities.insert(
                        new["uuid"].as_str().unwrap().into(),
                        Thing {
                            label: new["label"].as_str().unwrap().into(),
                            version: 1,
                            data: serde_json::from_value(new["data"].clone()).unwrap(),
                            deleted: false,
                        },
                    );
                }
                return ok;
            }
            _ => {}
        }
        let Some(thing) = self.entities.get_mut(&id) else {
            return missing;
        };
        match (method, action) {
            ("GET", "") => return (200, show(&id, thing)),
            ("PATCH", "") => {
                if query != format!("baseVersion={}", thing.version) {
                    return (409, json!({"message": "Current version is different."}));
                }
                let change: Value = serde_json::from_str(body).unwrap();
                if let Some(label) = change["label"].as_str() {
                    thing.label = label.into();
                }
                for (name, value) in change["data"].as_object().into_iter().flatten() {
                    thing
                        .data
                        .insert(name.clone(), value.as_str().unwrap().into());
                }
                thing.version += 1;
            }
            ("DELETE", "") => thing.deleted = true,
            ("POST", "restore") => thing.deleted = false,
            _ => return missing,
        }
        ok
    }
}

fn central() -> (Session, Arc<Mutex<State>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(State::default()));
    let served = Arc::clone(&state);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut words = line.split_whitespace();
            let method = words.next().unwrap_or_default().to_owned();
            let target = words.next().unwrap_or_default().to_owned();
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
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body = String::from_utf8(body).unwrap();
            let (status, reply) = if target == "/v1/sessions" {
                (200, json!({"token": "t", "expiresAt": ""}))
            } else {
                let mut state = served.lock().unwrap();
                let answer = state.answer(&method, &target, &body);
                if method != "GET" {
                    state.writes.push(format!("{method} {target}"));
                    if std::mem::take(&mut state.hang_up) {
                        continue;
                    }
                }
                answer
            };
            let reply = match reply {
                Value::String(text) => text,
                reply => reply.to_string(),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} Reply\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    let session = Server::parse(&format!("http://127.0.0.1:{port}"))
        .unwrap()
        .sign_in("made-up@example.org", "made-up")
        .unwrap();
    (session, state)
}

/// The form: a name, a stove with choices, and a repeat of samplers. Its
/// first version had no stove.
fn form() -> Form {
    let version = |version: &str, stove: bool| {
        let (node, input) = if stove {
            (
                "<stove/>",
                r#"<select1 ref="/data/stove"><item><label>Wood</label><value>wood</value></item>
<item><label>LPG</label><value>lpg</value></item></select1>"#,
            )
        } else {
            ("", "")
        };
        Form::from_xform(&format!(
            r#"<h:html xmlns="http://www.w3.org/2002/xforms" xmlns:h="http://www.w3.org/1999/xhtml">
<h:head><h:title>Visit</h:title><model><instance><data id="visit" version="{version}"><name/>{node}
<g><sampler><flow/></sampler></g><meta><instanceID/></meta></data></instance>
<bind nodeset="/data/name" type="string"/><bind nodeset="/data/stove" type="string"/>
<bind nodeset="/data/g/sampler/flow" type="decimal"/></model></h:head>
<h:body><input ref="/data/name"/>{input}<group ref="/data/g/sampler"><repeat nodeset="/data/g/sampler">
<input ref="/data/g/sampler/flow"/></repeat></group></h:body></h:html>"#
        ))
        .unwrap()
    };
    let mut form = version("2", true);
    form.older = vec![version("1", false)];
    form
}

fn submission(id: &str, version: &str, name: &str) -> Kept {
    Kept {
        xml: format!(
            r#"<data id="visit" version="{version}"><name>{name}</name><g><sampler><flow>2.0</flow></sampler><sampler><flow>1.5</flow></sampler></g><meta><instanceID>{id}</instanceID></meta></data>"#
        ),
        review: None,
        comments: Vec::new(),
        deleted: false,
    }
}

fn visits() -> (Session, Arc<Mutex<State>>, Place) {
    let (session, state) = central();
    for (id, version, name) in [
        ("uuid:a", "2", "Ann"),
        ("uuid:b", "2", "Ben"),
        ("uuid:c", "1", "Cy"),
    ] {
        state
            .lock()
            .unwrap()
            .submissions
            .insert(id.into(), submission(id, version, name));
    }
    let place = Place {
        project: 3,
        name: "visit".into(),
    };
    (session, state, place)
}

fn plan(session: &Session, place: &Place, keys: &[&str], what: &Submissions) -> Vec<Planned> {
    let keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
    plan_submissions(
        session,
        place,
        &form(),
        &keys,
        what,
        &ScanCancellation::default(),
        &AtomicU64::new(0),
    )
    .unwrap()
}

fn set(path: &[&str], value: &str) -> Submissions {
    Submissions::Answer {
        path: path.iter().map(|name| (*name).to_owned()).collect(),
        value: value.into(),
    }
}

#[test]
fn reviews_and_comments_go_to_each_submission_once() {
    let (session, state, place) = visits();
    // Two rows of one submission's repeat are one submission.
    let keys = [
        "uuid:a/g/sampler[1]",
        "uuid:a/g/sampler[2]",
        "uuid:b",
        "uuid:gone",
    ];
    let planned = plan(
        &session,
        &place,
        &keys,
        &Submissions::Review(Review::Approved),
    );
    assert_eq!(planned.len(), 3);
    assert_eq!(
        (planned[0].before.as_str(), planned[0].after.as_str()),
        ("Received", "Approved")
    );
    assert_eq!(planned[0].about, "Enumerator A, 2026-03-02 08:10");
    assert!(planned[2].change.is_err());
    assert!(planned[2].send(&session, &place).is_err());
    assert!(
        state.lock().unwrap().writes.is_empty(),
        "planning only reads"
    );
    for change in &planned[..2] {
        change.send(&session, &place).unwrap();
    }
    assert_eq!(
        state.lock().unwrap().submissions["uuid:b"]
            .review
            .as_deref(),
        Some("approved")
    );
    let again = plan(
        &session,
        &place,
        &["uuid:a"],
        &Submissions::Review(Review::Approved),
    );
    assert_eq!(again[0].change, Err("It is approved already".into()));

    let comment = plan(
        &session,
        &place,
        &["uuid:a"],
        &Submissions::Comment(" Check it \n".into()),
    );
    comment[0].send(&session, &place).unwrap();
    let state = state.lock().unwrap();
    assert_eq!(state.submissions["uuid:a"].comments, ["Check it"]);
    assert_eq!(state.writes.len(), 3);
}

#[test]
fn an_answer_changes_where_it_is_asked() {
    let (session, state, place) = visits();
    let xml = |id: &str| state.lock().unwrap().submissions[id].xml.clone();
    let before = xml("uuid:a");
    let flow = set(&["g", "sampler", "flow"], "2.25");
    let planned = plan(&session, &place, &["uuid:a/g/sampler[2]"], &flow);
    assert_eq!(planned[0].before, "1.5");
    planned[0].send(&session, &place).unwrap();
    let after = xml("uuid:a");
    assert!(
        after.contains("<flow>2.0</flow></sampler><sampler><flow>2.25</flow>"),
        "{after}"
    );
    assert!(after.contains("<deprecatedID>uuid:a</deprecatedID>"));
    let id = inside(&after, "instanceID").unwrap();
    assert!(id.starts_with("uuid:") && id != "uuid:a");
    // But for that and the IDs, it is as it was.
    let as_before = after
        .replace("2.25", "1.5")
        .replace("<deprecatedID>uuid:a</deprecatedID>", "")
        .replace(&id, "uuid:a");
    assert_eq!(as_before, before);

    // Both rows at once are one new version, and a second edit follows on.
    let both = ["uuid:a/g/sampler[1]", "uuid:a/g/sampler[2]"];
    let planned = plan(
        &session,
        &place,
        &both,
        &set(&["g", "sampler", "flow"], "3"),
    );
    assert_eq!(
        (planned.len(), planned[0].before.as_str()),
        (1, "2.0; 2.25")
    );
    planned[0].send(&session, &place).unwrap();
    assert_eq!(xml("uuid:a").matches("<flow>3</flow>").count(), 2);

    // A question outside the repeat, from its rows; one never answered.
    let planned = plan(&session, &place, &both, &set(&["stove"], "lpg"));
    assert_eq!(planned[0].before, "");
    planned[0].send(&session, &place).unwrap();
    assert!(xml("uuid:a").contains("<stove>lpg</stove>"));
}

#[test]
fn an_answer_that_doesnt_fit_is_not_sent() {
    let (session, state, place) = visits();
    let go = |what: &Submissions| {
        plan_submissions(
            &session,
            &place,
            &form(),
            &["uuid:a".to_owned()],
            what,
            &ScanCancellation::default(),
            &AtomicU64::new(0),
        )
    };
    let error = go(&set(&["stove"], "coal")).unwrap_err().to_string();
    assert!(error.contains("no choice \"coal\""), "{error}");
    assert!(go(&set(&["g", "sampler", "flow"], "fast")).is_err());
    assert!(go(&set(&["nowhere"], "x")).is_err());
    // A repeat's question needs the repeat's row.
    let planned = go(&set(&["g", "sampler", "flow"], "1")).unwrap();
    let why = planned[0].change.clone().unwrap_err();
    assert!(why.contains("choose rows of that repeat"), "{why}");
    // One made with a version without the question.
    let planned = plan(&session, &place, &["uuid:c"], &set(&["stove"], "lpg"));
    let why = planned[0].change.clone().unwrap_err();
    assert!(why.contains("has no such question"), "{why}");
    let same = plan(&session, &place, &["uuid:a"], &set(&["name"], "Ann"));
    assert_eq!(same[0].change, Err("It is that already".into()));
    assert!(state.lock().unwrap().writes.is_empty());
}

#[test]
fn someone_elses_change_is_never_overwritten() {
    let (session, state, place) = visits();
    let mine = plan(&session, &place, &["uuid:a"], &set(&["name"], "Anna"));
    let theirs = plan(&session, &place, &["uuid:a"], &set(&["name"], "Anne"));
    theirs[0].send(&session, &place).unwrap();
    let error = mine[0].send(&session, &place).unwrap_err().to_string();
    assert!(error.contains("changed on the server since"), "{error}");
    assert!(state.lock().unwrap().submissions["uuid:a"]
        .xml
        .contains("Anne"));

    // With no answer, it isn't known to be made, nor sent again.
    state.lock().unwrap().hang_up = true;
    let change = plan(&session, &place, &["uuid:b"], &set(&["name"], "Benn"));
    let writes = state.lock().unwrap().writes.len();
    let error = change[0].send(&session, &place).unwrap_err();
    assert!(error.is::<Unsure>(), "{error:#}");
    assert_eq!(state.lock().unwrap().writes.len(), writes + 1);
}

#[test]
fn what_is_deleted_can_be_restored() {
    let (session, state, place) = visits();
    let planned = plan(
        &session,
        &place,
        &["uuid:a", "uuid:b"],
        &Submissions::Delete,
    );
    for change in &planned {
        change.send(&session, &place).unwrap();
    }
    assert!(state.lock().unwrap().submissions["uuid:a"].deleted);
    let deleted = deleted_submissions(&session, &place).unwrap();
    assert_eq!(deleted.len(), 2);
    assert_eq!(deleted[0].before, "Deleted 2026-03-05");
    deleted[0].send(&session, &place).unwrap();
    assert!(!state.lock().unwrap().submissions["uuid:a"].deleted);
    assert_eq!(deleted_submissions(&session, &place).unwrap().len(), 1);
}

#[test]
fn entities_are_added_changed_deleted_and_restored() {
    let (session, state) = central();
    let place = Place {
        project: 3,
        name: "homes".into(),
    };
    let properties = ["people".to_owned(), "stove".to_owned()];
    let folder = tempfile::tempdir().unwrap();
    let csv = folder.path().join("homes.csv");
    std::fs::write(&csv, "label,people\nHome 1,4\nHome 2,\n").unwrap();
    let new = entities_from_csv(&csv, &properties).unwrap();
    assert!(new[1].data.is_empty(), "blanks are left out");
    add_entities(&session, &place, &new, "homes.csv").unwrap();
    // The same ones again are refused, all of them.
    let mut again = new.clone();
    again.push(new_entity("Home 3", &BTreeMap::new()).unwrap());
    assert!(add_entities(&session, &place, &again, "homes.csv").is_err());
    assert_eq!(state.lock().unwrap().entities.len(), 2);
    for (text, why) in [
        ("label,rooms\nHome,1\n", "no properties rooms"),
        ("people\n1\n", "no label"),
        ("label\nHome\n \n", "Row 3"),
        ("label\n", "no rows"),
    ] {
        std::fs::write(&csv, text).unwrap();
        let error = format!("{:#}", entities_from_csv(&csv, &properties).unwrap_err());
        assert!(error.contains(why), "{error}");
    }

    let ids: Vec<String> = new.iter().map(|entity| entity.uuid.clone()).collect();
    let plan = |what: &Entities| {
        plan_entities(
            &session,
            &place,
            &ids,
            what,
            &ScanCancellation::default(),
            &AtomicU64::new(0),
        )
        .unwrap()
    };
    let people = |value: &str| Entities::Property {
        name: "people".into(),
        value: value.into(),
    };
    let planned = plan(&people("4"));
    assert_eq!(planned[0].change, Err("It is that already".into()));
    assert_eq!(
        (planned[1].before.as_str(), planned[1].after.as_str()),
        ("", "4")
    );
    let theirs = plan(&people("5"));
    theirs[1].send(&session, &place).unwrap();
    let error = planned[1].send(&session, &place).unwrap_err().to_string();
    assert!(error.contains("changed on the server since"), "{error}");
    plan(&Entities::Label("Home one".into()))[0]
        .send(&session, &place)
        .unwrap();
    assert_eq!(state.lock().unwrap().entities[&ids[0]].label, "Home one");

    plan(&Entities::Delete)[0].send(&session, &place).unwrap();
    assert!(plan(&Entities::Delete)[0].change.is_err(), "it is gone");
    let deleted = deleted_entities(&session, &place).unwrap();
    assert_eq!(deleted[0].about, "Home one");
    deleted[0].send(&session, &place).unwrap();
    assert!(!state.lock().unwrap().entities[&ids[0]].deleted);

    let many: Vec<String> = (0..=edits::MOST).map(|n| n.to_string()).collect();
    let too_many = plan_entities(
        &session,
        &place,
        &many,
        &Entities::Delete,
        &ScanCancellation::default(),
        &AtomicU64::new(0),
    );
    assert!(too_many
        .unwrap_err()
        .to_string()
        .contains("filter the view"));
}
