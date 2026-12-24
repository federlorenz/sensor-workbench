//! The requests that change the server, each one change. Only
//! [`crate::edits`] makes them, after showing what they will do.
use super::{read_body, segment, Failure, NewEntity, Session, JSON_LIMIT};
use anyhow::{bail, Result};
use std::fmt;

/// What changes the server, with a session.
pub(crate) struct Editor<'a> {
    session: &'a Session,
}

/// Signals that no answer came to a change, so it may or may not have been
/// made: it is never sent again without looking.
#[derive(Debug)]
pub struct Unsure(String);

impl fmt::Display for Unsure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "No answer came, so it may or may not have been made ({}). Refresh to see",
            self.0
        )
    }
}

impl std::error::Error for Unsure {}

#[derive(Clone, Copy)]
enum Method {
    Post,
    Put,
    Patch,
}

type Sent = Result<ureq::http::Response<ureq::Body>, ureq::Error>;

fn submission(project: u64, form: &str, instance: &str) -> String {
    format!(
        "/v1/projects/{project}/forms/{}/submissions/{}",
        segment(form),
        segment(instance)
    )
}

fn entities(project: u64, list: &str) -> String {
    format!("/v1/projects/{project}/datasets/{}/entities", segment(list))
}

impl<'a> Editor<'a> {
    pub fn new(session: &'a Session) -> Self {
        Self { session }
    }

    fn send(&self, method: Method, path: &str, kind: &str, body: &str) -> Result<()> {
        let url = format!("{}{path}", self.session.server.url);
        let agent = &self.session.agent;
        let request = match method {
            Method::Post => agent.post(url),
            Method::Put => agent.put(url),
            Method::Patch => agent.patch(url),
        };
        self.finish(
            request
                .header("Authorization", format!("Bearer {}", self.session.token))
                .header("Content-Type", kind)
                .send(body),
        )
    }

    fn json(&self, method: Method, path: &str, body: &serde_json::Value) -> Result<()> {
        self.send(method, path, "application/json", &body.to_string())
    }

    fn delete(&self, path: &str) -> Result<()> {
        self.finish(
            self.session
                .agent
                .delete(format!("{}{path}", self.session.server.url))
                .header("Authorization", format!("Bearer {}", self.session.token))
                .call(),
        )
    }

    /// What came of a change. A conflict is said as such, and nothing is
    /// tried again.
    fn finish(&self, sent: Sent) -> Result<()> {
        let response = sent.map_err(|error| anyhow::Error::new(Unsure(error.to_string())))?;
        let made = response.status().is_success();
        match read_body(response, JSON_LIMIT, None) {
            Ok(_) => Ok(()),
            // The status said it was made; only the rest got lost.
            Err(_) if made => Ok(()),
            Err(Failure::Status(409, reason)) => bail!(
                "It changed on the server since you looked, so nothing was changed{}",
                reason
                    .map(|reason| format!(" ({reason})"))
                    .unwrap_or_default()
            ),
            Err(failure) => Err(self.session.failure(failure)),
        }
    }

    pub fn review(&self, project: u64, form: &str, instance: &str, state: &str) -> Result<()> {
        self.json(
            Method::Patch,
            &submission(project, form, instance),
            &serde_json::json!({ "reviewState": state }),
        )
    }

    pub fn comment(&self, project: u64, form: &str, instance: &str, text: &str) -> Result<()> {
        self.json(
            Method::Post,
            &format!("{}/comments", submission(project, form, instance)),
            &serde_json::json!({ "body": text }),
        )
    }

    /// Replace a submission's current version with `xml`, which names it.
    pub fn replace(&self, project: u64, form: &str, instance: &str, xml: &str) -> Result<()> {
        self.send(
            Method::Put,
            &submission(project, form, instance),
            "application/xml",
            xml,
        )
    }

    pub fn delete_submission(&self, project: u64, form: &str, instance: &str) -> Result<()> {
        self.delete(&submission(project, form, instance))
    }

    pub fn restore_submission(&self, project: u64, form: &str, instance: &str) -> Result<()> {
        self.json(
            Method::Post,
            &format!("{}/restore", submission(project, form, instance)),
            &serde_json::json!({}),
        )
    }

    /// Change an entity's label or properties, if version `base` is still
    /// its latest.
    pub fn update_entity(
        &self,
        project: u64,
        list: &str,
        uuid: &str,
        base: u64,
        change: &serde_json::Value,
    ) -> Result<()> {
        self.json(
            Method::Patch,
            &format!(
                "{}/{}?baseVersion={base}",
                entities(project, list),
                segment(uuid)
            ),
            change,
        )
    }

    /// Add entities: all of them, or none if one can't be. `source` names
    /// where they come from, in the list's history.
    pub fn add_entities(
        &self,
        project: u64,
        list: &str,
        new: &[NewEntity],
        source: &str,
    ) -> Result<()> {
        self.json(
            Method::Post,
            &entities(project, list),
            &serde_json::json!({ "entities": new, "source": { "name": source } }),
        )
    }

    pub fn delete_entity(&self, project: u64, list: &str, uuid: &str) -> Result<()> {
        self.delete(&format!("{}/{}", entities(project, list), segment(uuid)))
    }

    pub fn restore_entity(&self, project: u64, list: &str, uuid: &str) -> Result<()> {
        self.json(
            Method::Post,
            &format!("{}/{}/restore", entities(project, list), segment(uuid)),
            &serde_json::json!({}),
        )
    }
}
