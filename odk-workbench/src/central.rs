//! ODK Central's API: sign in with an email and password, then
//! list projects and forms and download a form's definition and its
//! submissions. See <https://docs.getodk.org/central-api/>.
//!
//! A [`Session`] holds the token Central gives at sign-in, in memory only:
//! the password is sent once and kept nowhere. Everything a session does is a
//! read. Changes to the server are requests of their own, kept apart, which
//! [`crate::edits`] makes after showing what they will do.
use crate::{entities::EntityList, export::Export, form::Form, workbook::Workbook};
use anyhow::{bail, ensure, Context, Result};
use sensor_workbench::ingest::ScanCancellation;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fmt,
    io::{Read, Write},
    path::Path,
    sync::atomic::AtomicU64,
    time::Duration,
};

pub(crate) mod editor;
pub use editor::Unsure;

/// The largest form definition or JSON reply read.
const JSON_LIMIT: u64 = 64 * 1024 * 1024;
/// The largest list of a form's submissions read.
const LIST_LIMIT: u64 = 1024 * 1024 * 1024;
/// The largest export ZIP downloaded.
const EXPORT_LIMIT: u64 = 8 * 1024 * 1024 * 1024;

/// A Central server's address: its scheme, host and port, such as
/// `https://central.example.org`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    url: String,
}

impl Server {
    /// The server at `address`, which may be pasted from the browser: a
    /// missing scheme means https, and a path, such as `/#/projects/3`, is
    /// dropped. Plain http is refused except on this computer, since the
    /// password would cross the network readable.
    pub fn parse(address: &str) -> Result<Self> {
        let address = address.trim();
        ensure!(!address.is_empty(), "Write the server's address");
        let (scheme, rest) = match address.split_once("://") {
            Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
            None => ("https".to_owned(), address),
        };
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        ensure!(
            !host.is_empty() && !host.contains('@') && !host.contains(char::is_whitespace),
            "{address:?} is not a server address, such as https://central.example.org"
        );
        match scheme.as_str() {
            "https" => {}
            "http" => {
                let name = host
                    .rsplit_once(':')
                    .filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit()))
                    .map_or(host, |(name, _)| name);
                ensure!(
                    matches!(name, "localhost" | "127.0.0.1" | "[::1]"),
                    "Central is reached over https: plain http would send the password \
                     where others can read it"
                );
            }
            _ => bail!("{address:?} is not an http or https address"),
        }
        Ok(Self {
            url: format!("{scheme}://{}", host.to_ascii_lowercase()),
        })
    }

    /// Its address, such as `https://central.example.org`.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Its host, such as `central.example.org`.
    pub fn host(&self) -> &str {
        self.url
            .split_once("://")
            .map_or(&self.url, |(_, host)| host)
    }

    /// Sign in with a web user's email and password.
    pub fn sign_in(&self, email: &str, password: &str) -> Result<Session> {
        ensure!(!email.trim().is_empty(), "Write your email");
        ensure!(!password.is_empty(), "Write your password");
        let agent = agent();
        let body = serde_json::json!({ "email": email.trim(), "password": password });
        let response = agent
            .post(format!("{}/v1/sessions", self.url))
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .map_err(|error| unreachable(self, error))?;
        let token: Token = match read_json(response) {
            Ok(token) => token,
            Err(Failure::Status(401, _)) => bail!(
                "Central didn't accept that email and password. If your server signs in \
                 through single sign-on (OIDC), password sign-in is turned off on it."
            ),
            Err(failure) => return Err(failure.into_error(self)),
        };
        Ok(Session {
            server: self.clone(),
            token: token.token,
            expires_at: token.expires_at,
            agent,
        })
    }
}

impl fmt::Display for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url)
    }
}

/// A signed-in session on a server. Its token stays in memory; it ends when
/// signed out, and on its own a day after sign-in unless the server says
/// otherwise.
#[derive(Clone)]
pub struct Session {
    server: Server,
    token: String,
    expires_at: String,
    agent: ureq::Agent,
}

/// Signals that the server no longer takes the session's token: sign in
/// again. Find it with `error.is::<SessionEnded>()`.
#[derive(Debug)]
pub struct SessionEnded;

impl fmt::Display for SessionEnded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The session on the server has ended: sign in again")
    }
}

impl std::error::Error for SessionEnded {}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("server", &self.server)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// The signed-in user.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub display_name: String,
    #[serde(default)]
    pub email: String,
}

/// A project, as listed.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: u64,
    pub name: String,
    #[serde(default)]
    pub archived: Option<bool>,
    /// How many forms it has.
    #[serde(default)]
    pub forms: Option<u64>,
    /// When its latest submission arrived, as ISO 8601.
    #[serde(default)]
    pub last_submission: Option<String>,
}

/// A form, as listed.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FormSummary {
    pub project_id: u64,
    pub xml_form_id: String,
    /// Its title; Central allows none.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: String,
    /// `open`, `closing` or `closed`.
    #[serde(default)]
    pub state: String,
    /// When it was published, as ISO 8601: none while it is only a draft.
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub submissions: Option<u64>,
    #[serde(default)]
    pub last_submission: Option<String>,
}

impl FormSummary {
    /// Its title, else its ID.
    pub fn title(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.xml_form_id)
    }
}

/// What an export holds, besides each submission's answers. These are
/// Central's own export choices; the defaults are the Download dialog's.
#[derive(Clone, Default, PartialEq)]
pub struct ExportQuery {
    /// Only the submissions this OData `$filter` matches, such as
    /// `__system/submissionDate gt 2026-03-01T00:00:00Z`.
    pub filter: Option<String>,
    /// Answers to questions taken out of the form in earlier versions.
    pub deleted_fields: bool,
    /// The passphrase of each managed encryption key, by key ID, for Central
    /// to decrypt submissions with. Sent in the request's body, never its
    /// address, and shown nowhere.
    pub passphrases: BTreeMap<u64, String>,
}

impl fmt::Debug for ExportQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportQuery")
            .field("filter", &self.filter)
            .field("deleted_fields", &self.deleted_fields)
            .field("passphrases", &self.passphrases.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// A published version of a form, as listed.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FormVersion {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub published_at: Option<String>,
}

/// A form's published definition and its earlier versions', as XForm XML.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Definition {
    pub xml: String,
    /// The latest first.
    pub older: Vec<(FormVersion, String)>,
}

impl Definition {
    /// The form, with its earlier versions.
    pub fn form(&self) -> Result<Form> {
        let mut form =
            Form::from_xform(&self.xml).context("Could not read the form's definition")?;
        // One that can't be read is no reason not to open the form: its
        // answers are then as in an export without it.
        form.older = self
            .older
            .iter()
            .filter_map(|(_, xml)| Form::from_xform(xml).ok())
            .collect();
        Ok(form)
    }
}

/// An entity list of a project, as listed.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EntityListSummary {
    pub name: String,
    pub project_id: u64,
    #[serde(default)]
    pub entities: Option<u64>,
    /// When its latest entity was made, as ISO 8601.
    #[serde(default)]
    pub last_entity: Option<String>,
    /// How many entities have conflicting updates to settle.
    #[serde(default)]
    pub conflicts: Option<u64>,
}

/// An entity, as it is now.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Entity {
    pub uuid: String,
    #[serde(default)]
    pub deleted_at: Option<String>,
    pub current_version: EntityVersion,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EntityVersion {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub version: u64,
    /// Its properties; not in lists of entities.
    #[serde(default)]
    pub data: BTreeMap<String, Option<String>>,
}

/// An entity to add.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NewEntity {
    /// Given here, so sending it twice can't add it twice.
    pub uuid: String,
    pub label: String,
    pub data: BTreeMap<String, String>,
}

/// The forms that fill a list, from its own details.
#[derive(Deserialize)]
struct ListDetails {
    #[serde(default)]
    properties: Vec<ListProperty>,
}

#[derive(Deserialize)]
struct ListProperty {
    #[serde(default)]
    name: String,
    #[serde(default)]
    forms: Vec<ListForm>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListForm {
    xml_form_id: String,
}

/// A key a form's submissions are encrypted with.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EncryptionKey {
    pub id: u64,
    /// Whether Central made it, for a project's managed encryption, and so
    /// can decrypt with its passphrase. Central can't decrypt submissions
    /// encrypted with a key of the form's own.
    #[serde(default)]
    pub managed: bool,
    /// The reminder of its passphrase, if given.
    #[serde(default)]
    pub hint: Option<String>,
}

/// A submission as listed: what tells whether it changed.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionSummary {
    pub instance_id: String,
    /// When the server received it, as ISO 8601.
    pub created_at: String,
    /// When it was last edited or reviewed; none if never.
    #[serde(default)]
    pub updated_at: Option<String>,
    /// When it was deleted, for one listed among the deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
    #[serde(default)]
    pub review_state: Option<String>,
    #[serde(default)]
    pub submitter: Option<Submitter>,
    #[serde(default)]
    pub current_version: Option<SubmissionVersion>,
}

/// Who sent a submission.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Submitter {
    #[serde(default)]
    pub display_name: Option<String>,
}

/// A submission's current version, which each edit replaces.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionVersion {
    pub instance_id: String,
}

/// A media file a submission names.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Attachment {
    pub name: String,
    /// Whether the server has received it.
    pub exists: bool,
}

/// A form's definition and its submissions, as downloaded.
#[derive(Clone, Debug)]
pub struct Download {
    pub form: Form,
    pub export: Export,
}

impl Session {
    pub fn server(&self) -> &Server {
        &self.server
    }

    /// When the token stops working, as ISO 8601.
    pub fn expires_at(&self) -> &str {
        &self.expires_at
    }

    /// Who is signed in.
    pub fn user(&self) -> Result<User> {
        self.get_json("/v1/users/current", false)
    }

    /// The projects the user can see, with their form counts and latest
    /// submissions.
    pub fn projects(&self) -> Result<Vec<Project>> {
        self.get_json("/v1/projects", true)
    }

    /// Project `project`'s published forms, with their submission counts.
    /// Forms that are only drafts are left out.
    pub fn forms(&self, project: u64) -> Result<Vec<FormSummary>> {
        let forms: Vec<FormSummary> =
            self.get_json(&format!("/v1/projects/{project}/forms"), true)?;
        Ok(forms
            .into_iter()
            .filter(|form| form.published_at.is_some())
            .collect())
    }

    /// The published version of a form's definition, as XForm XML.
    pub fn form_xml(&self, project: u64, form: &str) -> Result<String> {
        let path = format!("/v1/projects/{project}/forms/{}.xml", segment(form));
        let bytes = self.get_bytes(&path, &[], JSON_LIMIT, &ScanCancellation::default())?;
        String::from_utf8(bytes).context("The form's definition is not UTF-8 text")
    }

    /// The Excel file a form's published version was made from; none for a
    /// form that wasn't.
    pub fn form_workbook(
        &self,
        project: u64,
        form: &str,
        cancellation: &ScanCancellation,
    ) -> Result<Option<Workbook>> {
        // Central keeps the file under the extension it came with.
        for extension in ["xlsx", "xls"] {
            let path = format!("/v1/projects/{project}/forms/{}.{extension}", segment(form));
            match self.get_bytes(&path, &[], JSON_LIMIT, cancellation) {
                Ok(bytes) => {
                    let workbook = Workbook::new(bytes);
                    if workbook.sheets().is_ok() {
                        return Ok(Some(workbook));
                    }
                }
                Err(error) if error.is::<Unavailable>() => {}
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    /// Give `form` its Excel file. Without it the form is as good, so only
    /// a stop or an ended session is an error.
    pub(crate) fn add_workbook(
        &self,
        project: u64,
        form: &mut Form,
        cancellation: &ScanCancellation,
    ) -> Result<()> {
        match self.form_workbook(project, &form.id, cancellation) {
            Ok(workbook) => form.workbook = workbook,
            Err(error) if error.is::<Stopped>() || error.is::<SessionEnded>() => return Err(error),
            Err(_) => {}
        }
        Ok(())
    }

    /// A form's published versions, the current one among them.
    pub fn form_versions(&self, project: u64, form: &str) -> Result<Vec<FormVersion>> {
        self.get_json(
            &format!("/v1/projects/{project}/forms/{}/versions", segment(form)),
            false,
        )
    }

    /// A form's definition with its earlier versions'. Those in `known`
    /// aren't downloaded again: a published version doesn't change.
    pub fn definition(
        &self,
        project: u64,
        form: &str,
        known: &[(FormVersion, String)],
        cancellation: &ScanCancellation,
    ) -> Result<Definition> {
        let xml = self.form_xml(project, form)?;
        let mut versions = self.form_versions(project, form)?;
        versions.retain(|version| version.published_at.is_some());
        versions.sort_by(|a, b| b.published_at.cmp(&a.published_at));
        if versions.len() < 2 {
            return Ok(Definition {
                xml,
                older: Vec::new(),
            });
        }
        let current = Form::from_xform(&xml)
            .context("Could not read the form's definition")?
            .version;
        let mut older = Vec::new();
        for version in versions {
            if version.version == current {
                continue;
            }
            ensure!(!cancellation.requested(), Stopped);
            let xml = match known.iter().find(|(known, _)| *known == version) {
                Some((_, xml)) => xml.clone(),
                None => {
                    // Central's name for a blank version.
                    let name = match version.version.as_str() {
                        "" => "___".to_owned(),
                        name => segment(name),
                    };
                    let path = format!(
                        "/v1/projects/{project}/forms/{}/versions/{name}.xml",
                        segment(form)
                    );
                    let bytes = self.get_bytes(&path, &[], JSON_LIMIT, cancellation)?;
                    String::from_utf8(bytes)
                        .context("An earlier version of the form is not UTF-8 text")?
                }
            };
            older.push((version, xml));
        }
        Ok(Definition { xml, older })
    }

    /// Project `project`'s entity lists, with how many entities each has.
    pub fn entity_lists(&self, project: u64) -> Result<Vec<EntityListSummary>> {
        self.get_json(&format!("/v1/projects/{project}/datasets"), true)
    }

    /// An entity list with all its entities, and what the forms that fill
    /// it ask for each property. Stops when `cancellation` asks.
    pub fn entity_list(
        &self,
        project: u64,
        name: &str,
        cancellation: &ScanCancellation,
    ) -> Result<EntityList> {
        let path = format!("/v1/projects/{project}/datasets/{}", segment(name));
        let csv = self.get_bytes(
            &format!("{path}/entities.csv"),
            &[],
            EXPORT_LIMIT,
            cancellation,
        )?;
        let mut list = EntityList::from_csv(name, &csv)?;
        let details: ListDetails = self.get_json(&path, false)?;
        let ids: std::collections::BTreeSet<String> = details
            .properties
            .into_iter()
            .flat_map(|property| property.forms)
            .map(|form| form.xml_form_id)
            .collect();
        let mut forms = Vec::new();
        for id in ids {
            ensure!(!cancellation.requested(), Stopped);
            match self.form_xml(project, &id) {
                Ok(xml) => forms.extend(Form::from_xform(&xml).ok()),
                // A form since deleted, or hidden from the account, only
                // says less about the properties.
                Err(error) if error.is::<Unavailable>() => {}
                Err(error) => return Err(error),
            }
        }
        list.take_kinds(&forms);
        Ok(list)
    }

    /// The keys a form's submissions are encrypted with; none for a form
    /// that isn't encrypted.
    pub fn encryption_keys(&self, project: u64, form: &str) -> Result<Vec<EncryptionKey>> {
        self.get_json(
            &format!(
                "/v1/projects/{project}/forms/{}/submissions/keys",
                segment(form)
            ),
            false,
        )
    }

    /// A form's submissions, as the CSV export ZIP that Central's Download
    /// gives, without attachments. Stops when `cancellation` asks.
    pub fn submissions_zip(
        &self,
        project: u64,
        form: &str,
        query: &ExportQuery,
        cancellation: &ScanCancellation,
    ) -> Result<Vec<u8>> {
        let mut zip = Vec::new();
        self.export(project, form, query, false, &mut zip, cancellation, None)?;
        Ok(zip)
    }

    /// A form's submissions with their media files, as the export ZIP that
    /// Central's Download gives with media, written to `path`: the files
    /// can be large. `progress` counts the bytes written as they come.
    pub fn export_with_media(
        &self,
        project: u64,
        form: &str,
        query: &ExportQuery,
        path: &Path,
        cancellation: &ScanCancellation,
        progress: &AtomicU64,
    ) -> Result<()> {
        let mut file = std::io::BufWriter::new(
            std::fs::File::create(path)
                .with_context(|| format!("Could not write {}", path.display()))?,
        );
        self.export(
            project,
            form,
            query,
            true,
            &mut file,
            cancellation,
            Some(progress),
        )?;
        file.flush()?;
        Ok(())
    }

    /// The export, with or without its media, written to `out`.
    #[allow(clippy::too_many_arguments)]
    fn export(
        &self,
        project: u64,
        form: &str,
        query: &ExportQuery,
        attachments: bool,
        out: &mut dyn Write,
        cancellation: &ScanCancellation,
        progress: Option<&AtomicU64>,
    ) -> Result<()> {
        let path = format!(
            "/v1/projects/{project}/forms/{}/submissions.csv.zip",
            segment(form)
        );
        let mut parameters = vec![
            ("attachments", attachments.to_string()),
            ("groupPaths", "true".to_owned()),
            ("splitSelectMultiples", "false".to_owned()),
            ("deletedFields", query.deleted_fields.to_string()),
        ];
        if let Some(filter) = &query.filter {
            parameters.push(("$filter", filter.clone()));
        }
        let limit = Limit {
            bytes: EXPORT_LIMIT,
            cancellation: Some(cancellation),
            progress,
        };
        if query.passphrases.is_empty() {
            let mut request = self.get(&path);
            for (name, value) in &parameters {
                request = request.query(*name, value);
            }
            let response = request
                .call()
                .map_err(|error| unreachable(&self.server, error))?;
            return read_into(response, limit, out).map_err(|failure| self.failure(failure));
        }
        // Passphrases go in the body, keyed by key ID, so no address or log
        // holds them.
        let body: serde_json::Map<String, serde_json::Value> = query
            .passphrases
            .iter()
            .map(|(key, passphrase)| (key.to_string(), passphrase.clone().into()))
            .collect();
        let mut request = self
            .agent
            .post(format!("{}{path}", self.server.url))
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Content-Type", "application/json");
        for (name, value) in &parameters {
            request = request.query(*name, value);
        }
        let response = request
            .send(serde_json::Value::Object(body).to_string())
            .map_err(|error| unreachable(&self.server, error))?;
        read_into(response, limit, out).map_err(|failure| match failure {
            Failure::Status(400, reason) => anyhow::anyhow!(
                "Central could not decrypt the submissions: check the passphrase{}",
                reason
                    .map(|reason| format!(" ({reason})"))
                    .unwrap_or_default()
            ),
            failure => self.failure(failure),
        })
    }

    /// A form's submissions as listed, without their answers. Stops when
    /// `cancellation` asks.
    pub fn submissions(
        &self,
        project: u64,
        form: &str,
        cancellation: &ScanCancellation,
    ) -> Result<Vec<SubmissionSummary>> {
        self.list_submissions(project, form, false, cancellation)
    }

    /// A form's deleted submissions, which can still be restored.
    pub fn deleted_submissions(
        &self,
        project: u64,
        form: &str,
        cancellation: &ScanCancellation,
    ) -> Result<Vec<SubmissionSummary>> {
        self.list_submissions(project, form, true, cancellation)
    }

    fn list_submissions(
        &self,
        project: u64,
        form: &str,
        deleted: bool,
        cancellation: &ScanCancellation,
    ) -> Result<Vec<SubmissionSummary>> {
        let path = format!("/v1/projects/{project}/forms/{}/submissions", segment(form));
        let mut request = self.get(&path).header("X-Extended-Metadata", "true");
        if deleted {
            request = request.query("deleted", "true");
        }
        let response = request
            .call()
            .map_err(|error| unreachable(&self.server, error))?;
        let body = read_body(response, LIST_LIMIT, Some(cancellation))
            .map_err(|failure| self.failure(failure))?;
        serde_json::from_slice(&body).context("The server's reply is not what Central sends")
    }

    /// A submission's current version, as XML.
    pub fn submission_xml(
        &self,
        project: u64,
        form: &str,
        instance: &str,
        cancellation: &ScanCancellation,
    ) -> Result<String> {
        let path = format!(
            "/v1/projects/{project}/forms/{}/submissions/{}.xml",
            segment(form),
            segment(instance)
        );
        String::from_utf8(self.get_bytes(&path, &[], JSON_LIMIT, cancellation)?)
            .context("The submission is not UTF-8 text")
    }

    /// An entity as it is now.
    pub fn entity(&self, project: u64, list: &str, uuid: &str) -> Result<Entity> {
        self.get_json(
            &format!(
                "/v1/projects/{project}/datasets/{}/entities/{}",
                segment(list),
                segment(uuid)
            ),
            false,
        )
    }

    /// A list's deleted entities, which can still be restored.
    pub fn deleted_entities(&self, project: u64, list: &str) -> Result<Vec<Entity>> {
        self.get_json(
            &format!(
                "/v1/projects/{project}/datasets/{}/entities?deleted=true",
                segment(list)
            ),
            false,
        )
    }

    /// The names of a list's properties.
    pub fn entity_properties(&self, project: u64, list: &str) -> Result<Vec<String>> {
        let details: ListDetails = self.get_json(
            &format!("/v1/projects/{project}/datasets/{}", segment(list)),
            false,
        )?;
        Ok(details
            .properties
            .into_iter()
            .map(|property| property.name)
            .collect())
    }

    /// The media files a submission names, and whether they have arrived.
    pub fn attachments(&self, project: u64, form: &str, instance: &str) -> Result<Vec<Attachment>> {
        self.get_json(
            &format!(
                "/v1/projects/{project}/forms/{}/submissions/{}/attachments",
                segment(form),
                segment(instance)
            ),
            false,
        )
    }

    /// One file of a submission, by its name, as `1717000000001.jpg`.
    /// Central gives the files of encrypted submissions only in a decrypting
    /// export: download the form's media with its passphrase instead.
    pub fn attachment(
        &self,
        project: u64,
        form: &str,
        instance: &str,
        name: &str,
        cancellation: &ScanCancellation,
    ) -> Result<Vec<u8>> {
        let path = format!(
            "/v1/projects/{project}/forms/{}/submissions/{}/attachments/{}",
            segment(form),
            segment(instance),
            segment(name)
        );
        self.get_bytes(&path, &[], EXPORT_LIMIT, cancellation)
            .with_context(|| format!("Could not download {name}"))
    }

    /// A form's definition and submissions, read and ready for a dataset.
    /// Stops when `cancellation` asks.
    pub fn download(
        &self,
        project: u64,
        form: &str,
        query: &ExportQuery,
        cancellation: &ScanCancellation,
    ) -> Result<Download> {
        let definition = self.definition(project, form, &[], cancellation)?;
        let mut definition = definition.form()?;
        self.add_workbook(project, &mut definition, cancellation)?;
        self.export_of(project, form, definition, query, cancellation)
    }

    /// The submissions of `definition`, with the answers to questions taken
    /// out of the form when its earlier versions are known. When those
    /// can't be told apart, without them, and the form without its versions.
    pub(crate) fn export_of(
        &self,
        project: u64,
        form: &str,
        mut definition: Form,
        query: &ExportQuery,
        cancellation: &ScanCancellation,
    ) -> Result<Download> {
        let export = |query: &ExportQuery| -> Result<Export> {
            let zip = self.submissions_zip(project, form, query, cancellation)?;
            Export::from_zip(&zip).context("Could not read the submissions' export")
        };
        if !definition.older.is_empty() {
            let all = export(&ExportQuery {
                deleted_fields: true,
                ..query.clone()
            })?;
            if crate::versions::fits(&definition, &all) {
                return Ok(Download {
                    form: definition,
                    export: all,
                });
            }
            definition.older = Vec::new();
        }
        Ok(Download {
            form: definition,
            export: export(query)?,
        })
    }

    /// End the session on the server, so its token stops working.
    pub fn sign_out(self) -> Result<()> {
        let response = self
            .agent
            .delete(format!("{}/v1/sessions/current", self.server.url))
            .header("Authorization", format!("Bearer {}", self.token))
            .call()
            .map_err(|error| unreachable(&self.server, error))?;
        match read_body(response, JSON_LIMIT, None) {
            // Already ended counts as signed out.
            Ok(_) | Err(Failure::Status(401 | 403 | 404, _)) => Ok(()),
            Err(failure) => Err(failure.into_error(&self.server)),
        }
    }

    fn get_json<T: DeserializeOwned>(&self, path: &str, extended: bool) -> Result<T> {
        let mut request = self.get(path);
        if extended {
            request = request.header("X-Extended-Metadata", "true");
        }
        let response = request
            .call()
            .map_err(|error| unreachable(&self.server, error))?;
        read_json(response).map_err(|failure| self.failure(failure))
    }

    fn get_bytes(
        &self,
        path: &str,
        parameters: &[(&str, String)],
        limit: u64,
        cancellation: &ScanCancellation,
    ) -> Result<Vec<u8>> {
        let mut request = self.get(path);
        for (name, value) in parameters {
            request = request.query(*name, value);
        }
        let response = request
            .call()
            .map_err(|error| unreachable(&self.server, error))?;
        read_body(response, limit, Some(cancellation)).map_err(|failure| self.failure(failure))
    }

    fn get(&self, path: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        self.agent
            .get(format!("{}{path}", self.server.url))
            .header("Authorization", format!("Bearer {}", self.token))
    }

    fn failure(&self, failure: Failure) -> anyhow::Error {
        match failure {
            Failure::Status(401, _) => anyhow::Error::new(SessionEnded),
            failure => failure.into_error(&self.server),
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        // Read status codes rather than fail on them, for Central's reasons.
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(30)))
        // Central builds an export before its first byte.
        .timeout_recv_response(Some(Duration::from_secs(600)))
        .user_agent(concat!(
            "odk-workbench/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/federlorenz/sensor-workbench)"
        ))
        .build()
        .new_agent()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Token {
    token: String,
    #[serde(default)]
    expires_at: String,
}

/// A reply that isn't what was asked for.
enum Failure {
    /// An error status, with Central's reason if it gave one.
    Status(u16, Option<String>),
    Other(anyhow::Error),
}

impl Failure {
    fn into_error(self, server: &Server) -> anyhow::Error {
        match self {
            Failure::Status(status, reason) => {
                let what = match status {
                    403 => "Your account can't see this on the server".to_owned(),
                    404 => "The server has no such project or form".to_owned(),
                    status => format!("{} answered with error {status}", server.host()),
                };
                let what = match reason {
                    Some(reason) => format!("{what}: {reason}"),
                    None => what,
                };
                match status {
                    403 | 404 => anyhow::Error::new(Unavailable(what)),
                    _ => anyhow::anyhow!(what),
                }
            }
            Failure::Other(error) => error,
        }
    }
}

/// Signals that the server has no such thing, or the account can't see it.
#[derive(Debug)]
pub struct Unavailable(String);

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unavailable {}

/// The signal that a download was stopped when asked.
#[derive(Debug)]
pub struct Stopped;

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("The download was stopped")
    }
}

impl std::error::Error for Stopped {}

/// How a reply's body is read: at most `bytes`, stopping when
/// `cancellation` asks, counting into `progress`.
#[derive(Clone, Copy)]
struct Limit<'a> {
    bytes: u64,
    cancellation: Option<&'a ScanCancellation>,
    progress: Option<&'a AtomicU64>,
}

fn read_body(
    response: ureq::http::Response<ureq::Body>,
    limit: u64,
    cancellation: Option<&ScanCancellation>,
) -> Result<Vec<u8>, Failure> {
    let mut body = Vec::new();
    let limit = Limit {
        bytes: limit,
        cancellation,
        progress: None,
    };
    read_into(response, limit, &mut body)?;
    Ok(body)
}

/// Write a reply's body to `out`; an error status's body is Central's
/// reason instead.
fn read_into(
    mut response: ureq::http::Response<ureq::Body>,
    limit: Limit<'_>,
    out: &mut dyn Write,
) -> Result<(), Failure> {
    let status = response.status().as_u16();
    let stopped = || limit.cancellation.is_some_and(ScanCancellation::requested);
    if stopped() {
        return Err(Failure::Other(anyhow::Error::new(Stopped)));
    }
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(limit.bytes)
        .reader();
    if !(200..300).contains(&status) {
        // Central explains its errors as `{"code": …, "message": …}`.
        let mut body = Vec::new();
        let reason = reader
            .take(JSON_LIMIT)
            .read_to_end(&mut body)
            .ok()
            .and_then(|_| serde_json::from_slice::<serde_json::Value>(&body).ok())
            .and_then(|value| value.get("message")?.as_str().map(str::to_owned));
        return Err(Failure::Status(status, reason));
    }
    // Read in pieces, so a stop is seen while a large export comes in.
    let mut piece = vec![0; 256 * 1024];
    loop {
        let read = match reader.read(&mut piece) {
            Ok(0) => return Ok(()),
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => {
                return Err(Failure::Other(
                    anyhow::Error::new(error).context("The download stopped before its end"),
                ))
            }
        };
        out.write_all(&piece[..read])
            .context("Could not keep what was downloaded")
            .map_err(Failure::Other)?;
        if let Some(progress) = limit.progress {
            progress.fetch_add(read as u64, std::sync::atomic::Ordering::Relaxed);
        }
        if stopped() {
            return Err(Failure::Other(anyhow::Error::new(Stopped)));
        }
    }
}

fn read_json<T: DeserializeOwned>(
    response: ureq::http::Response<ureq::Body>,
) -> Result<T, Failure> {
    let body = read_body(response, JSON_LIMIT, None)?;
    serde_json::from_slice(&body)
        .context("The server's reply is not what Central sends")
        .map_err(Failure::Other)
}

fn unreachable(server: &Server, error: ureq::Error) -> anyhow::Error {
    anyhow::Error::new(error).context(format!("Could not reach {}", server.host()))
}

/// `text` as one path segment, with everything but letters, digits and
/// `-._~` percent-encoded.
fn segment(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_read_as_servers() {
        for (address, url) in [
            ("central.example.org", "https://central.example.org"),
            (
                "https://Central.Example.org/",
                "https://central.example.org",
            ),
            (
                "https://central.example.org/#/projects/3/forms/x/submissions",
                "https://central.example.org",
            ),
            (
                "https://central.example.org:8443",
                "https://central.example.org:8443",
            ),
            ("http://localhost:8383", "http://localhost:8383"),
            ("http://127.0.0.1", "http://127.0.0.1"),
        ] {
            assert_eq!(Server::parse(address).unwrap().url(), url, "{address}");
        }
        for address in [
            "",
            "http://central.example.org",
            "ftp://central.example.org",
            "https://",
            "https://user@central.example.org",
        ] {
            assert!(Server::parse(address).is_err(), "{address}");
        }
    }

    #[test]
    fn form_ids_are_one_segment() {
        assert_eq!(segment("sample_tracking"), "sample_tracking");
        assert_eq!(segment("a b/c?d"), "a%20b%2Fc%3Fd");
        assert_eq!(segment("café"), "caf%C3%A9");
    }
}
