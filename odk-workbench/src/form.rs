//! An ODK form's definition: its questions, their types, labels and
//! choices, and the groups and repeats they sit in. Read from the XForm
//! XML that ODK Central serves for every form ([`Form::from_xform`]), or from
//! the XLSForm it was written in ([`Form::from_xlsform`]).
use crate::workbook::Workbook;
use anyhow::{bail, Context, Result};
use std::{collections::BTreeMap, path::Path};

mod xform;
mod xlsform;
pub(crate) use xlsform::text as cell_text;

/// A form: its fields in order, depth first, and its choice lists.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Form {
    /// The form ID, as `sample_tracking`: the name of its export's files.
    pub id: String,
    pub title: String,
    pub version: String,
    /// The label languages, as `English (en)`, in the form's order. Empty
    /// when labels have no language.
    pub languages: Vec<String>,
    /// The language labels are shown in by default.
    pub default_language: Option<String>,
    pub fields: Vec<FormField>,
    /// Each choice list's choices, by list name.
    pub choices: BTreeMap<String, Vec<Choice>>,
    /// The form's earlier versions, the latest first, when they are known.
    pub older: Vec<Form>,
    /// The Excel file it was written in, when that is known.
    pub workbook: Option<Workbook>,
}

/// A question, group or repeat.
#[derive(Clone, Debug, PartialEq)]
pub struct FormField {
    /// The names from the form's root to the field, as `["deploy",
    /// "sampler", "sampler_id"]`.
    pub path: Vec<String>,
    pub kind: FieldKind,
    /// The label in each language; under `""` without languages.
    pub labels: BTreeMap<String, String>,
    /// The choice list of a select question.
    pub choice_list: Option<String>,
    /// What a media question takes.
    pub media: Option<MediaKind>,
    /// For a question since taken out of the form, the last version that
    /// had it.
    pub removed: Option<String>,
    /// The entity property its answer is saved to.
    pub saves_to: Option<String>,
}

/// What a media question takes: its answer is a file's name, the file
/// coming with the submission.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Image,
    Audio,
    Video,
    /// Any other file.
    File,
}

impl MediaKind {
    /// What an XForm upload's `mediatype` takes, such as `image/*`.
    pub fn of_media_type(media_type: &str) -> Self {
        match media_type.split('/').next().unwrap_or_default() {
            "image" => Self::Image,
            "audio" => Self::Audio,
            "video" => Self::Video,
            _ => Self::File,
        }
    }

    /// What a file is by its name's extension, for a file that came without
    /// its question's kind.
    pub fn of_file_name(name: &str) -> Self {
        let extension = name
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_lowercase());
        match extension.as_deref() {
            Some("jpg" | "jpeg" | "png" | "gif" | "bmp" | "tif" | "tiff" | "webp") => Self::Image,
            Some("m4a" | "aac" | "mp3" | "wav" | "ogg" | "oga" | "opus" | "flac" | "amr") => {
                Self::Audio
            }
            Some("mp4" | "3gp" | "3gpp" | "webm" | "mkv" | "mov" | "avi") => Self::Video,
            _ => Self::File,
        }
    }
}

/// What a field records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Integer,
    Decimal,
    Date,
    Time,
    DateTime,
    SelectOne,
    SelectMultiple,
    Geopoint,
    Geotrace,
    Geoshape,
    Barcode,
    /// A photo, recording or other file; the export has its file name.
    Media,
    Boolean,
    /// Text shown to the person filling the form: it holds no answer.
    Note,
    Group,
    Repeat,
}

impl FieldKind {
    /// Whether answers to the field are kept: not for notes, groups and
    /// repeats.
    pub fn holds_answers(self) -> bool {
        !matches!(self, Self::Note | Self::Group | Self::Repeat)
    }
}

/// One of a choice list's choices.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The value recorded, as `1` or `battery`.
    pub name: String,
    /// The label in each language; under `""` without languages.
    pub labels: BTreeMap<String, String>,
}

impl FormField {
    /// The field's own name, the last of its path.
    pub fn name(&self) -> &str {
        self.path.last().map_or("", String::as_str)
    }
}

/// The label for `language` among `labels`: that language's, else the only
/// one or the first.
pub(crate) fn label_in<'a>(
    labels: &'a BTreeMap<String, String>,
    language: Option<&str>,
) -> Option<&'a str> {
    language
        .and_then(|language| labels.get(language))
        .or_else(|| labels.get(""))
        .or_else(|| labels.values().next())
        .map(String::as_str)
        .filter(|label| !label.trim().is_empty())
}

impl Form {
    /// Read a form definition: an XForm (`.xml`) or an XLSForm (`.xlsx`).
    pub fn read(path: &Path) -> Result<Self> {
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_lowercase();
        match extension.as_str() {
            "xml" => {
                let xml = std::fs::read_to_string(path)
                    .with_context(|| format!("Reading {}", path.display()))?;
                Self::from_xform(&xml).with_context(|| format!("Reading {}", path.display()))
            }
            "xlsx" | "xls" => {
                let mut form = Self::from_xlsform(path)
                    .with_context(|| format!("Reading {}", path.display()))?;
                form.workbook = Some(Workbook::new(std::fs::read(path)?));
                Ok(form)
            }
            _ => bail!(
                "{} is not a form definition: choose the form's XML (.xml) or XLSForm (.xlsx)",
                path.display()
            ),
        }
    }

    /// Read the XForm XML that ODK Central serves for a form.
    pub fn from_xform(xml: &str) -> Result<Self> {
        xform::read(xml)
    }

    /// Read an XLSForm workbook.
    pub fn from_xlsform(path: &Path) -> Result<Self> {
        xlsform::read(path)
    }

    /// The language to show labels in: `language` if the form has it, else
    /// its default, else its first.
    pub fn language<'a>(&'a self, language: Option<&'a str>) -> Option<&'a str> {
        language
            .filter(|language| self.languages.iter().any(|known| known == language))
            .or(self.default_language.as_deref())
            .or_else(|| self.languages.first().map(String::as_str))
    }

    /// The field at `path`.
    pub fn field(&self, path: &[String]) -> Option<&FormField> {
        self.fields.iter().find(|field| field.path == path)
    }

    /// The repeats, in order.
    pub fn repeats(&self) -> impl Iterator<Item = &FormField> {
        self.fields
            .iter()
            .filter(|field| field.kind == FieldKind::Repeat)
    }

    /// The innermost repeat that holds `path`, if any.
    pub fn repeat_of(&self, path: &[String]) -> Option<&FormField> {
        (1..path.len())
            .rev()
            .filter_map(|end| self.field(&path[..end]))
            .find(|field| field.kind == FieldKind::Repeat)
    }

    /// The label of `choice` in list `list`, in `language`.
    pub fn choice_label(&self, list: &str, choice: &str, language: Option<&str>) -> Option<&str> {
        let choice = self
            .choices
            .get(list)?
            .iter()
            .find(|item| item.name == choice)?;
        label_in(&choice.labels, self.language(language))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    fn path(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    /// The XForm and the XLSForm it was made from read the same.
    #[test]
    fn xforms_and_xlsforms_read_alike() -> Result<()> {
        let xform = Form::read(&fixture("sample_tracking.xml"))?;
        let xlsform = Form::read(&fixture("sample_tracking.xlsx"))?;
        for form in [&xform, &xlsform] {
            assert_eq!(form.id, "sample_tracking");
            assert_eq!(form.title, "Sample tracking");
            assert_eq!(form.version, "2026010101");
            assert_eq!(form.languages, ["English (en)", "Français (fr)"]);
            assert_eq!(form.default_language.as_deref(), Some("English (en)"));
            let kind = |names: &[&str]| form.field(&path(names)).map(|field| field.kind);
            assert_eq!(kind(&["start"]), Some(FieldKind::DateTime));
            assert_eq!(kind(&["today"]), Some(FieldKind::Date));
            assert_eq!(kind(&["deviceid"]), Some(FieldKind::Text));
            assert_eq!(kind(&["visit_time"]), Some(FieldKind::DateTime));
            assert_eq!(kind(&["visit_type"]), Some(FieldKind::SelectOne));
            assert_eq!(kind(&["deploy"]), Some(FieldKind::Group));
            assert_eq!(kind(&["deploy", "deploy_note"]), Some(FieldKind::Note));
            assert_eq!(kind(&["deploy", "deploy_count"]), Some(FieldKind::Integer));
            assert_eq!(kind(&["deploy", "sampler"]), Some(FieldKind::Repeat));
            let sampler = |name: &str| kind(&["deploy", "sampler", name]);
            assert_eq!(sampler("sampler_id"), Some(FieldKind::Text));
            assert_eq!(sampler("cartridge"), Some(FieldKind::Barcode));
            assert_eq!(sampler("sampler_note"), Some(FieldKind::Note));
            assert_eq!(sampler("sampler_checks"), Some(FieldKind::SelectMultiple));
            assert_eq!(sampler("location"), Some(FieldKind::Geopoint));
            assert_eq!(sampler("reading"), Some(FieldKind::Repeat));
            assert_eq!(
                kind(&["deploy", "sampler", "reading", "flow"]),
                Some(FieldKind::Decimal)
            );
            assert_eq!(
                kind(&["deploy", "sampler", "reading", "read_time"]),
                Some(FieldKind::Time)
            );
            assert_eq!(kind(&["next_visit"]), Some(FieldKind::Date));

            // Labels in each language, and choices with theirs.
            let visit = form.field(&path(&["visit_type"])).unwrap();
            assert_eq!(visit.choice_list.as_deref(), Some("visit"));
            assert_eq!(
                label_in(&visit.labels, form.language(None)),
                Some("What is this visit for?")
            );
            assert_eq!(
                label_in(&visit.labels, Some("Français (fr)")),
                Some("À quoi sert cette visite ?")
            );
            assert_eq!(form.choice_label("visit", "1", None), Some("Deployment"));
            assert_eq!(
                form.choice_label("visit", "1", Some("Français (fr)")),
                Some("Déploiement")
            );
            let checks = form
                .field(&path(&["deploy", "sampler", "sampler_checks"]))
                .unwrap();
            assert_eq!(checks.choice_list.as_deref(), Some("checks"));
            assert_eq!(
                form.choices["checks"]
                    .iter()
                    .map(|choice| choice.name.as_str())
                    .collect::<Vec<_>>(),
                ["battery", "seal", "clean"]
            );

            // The nested repeat's innermost repeat.
            let reading = path(&["deploy", "sampler", "reading", "flow"]);
            assert_eq!(form.repeat_of(&reading).unwrap().name(), "reading");
            let sampler_id = path(&["deploy", "sampler", "sampler_id"]);
            assert_eq!(form.repeat_of(&sampler_id).unwrap().name(), "sampler");
            assert!(form.repeat_of(&path(&["visit_time"])).is_none());
            assert_eq!(
                form.repeats().map(FormField::name).collect::<Vec<_>>(),
                ["sampler", "reading", "collected"]
            );
        }
        // Each field once, in the same order, from either file.
        let names = |form: &Form| {
            form.fields
                .iter()
                .map(|field| field.path.join("/"))
                .collect::<Vec<_>>()
        };
        let from_xform: Vec<_> = names(&xform)
            .into_iter()
            .filter(|name| name != "meta" && name != "meta/instanceID")
            .collect();
        assert_eq!(from_xform, names(&xlsform));
        Ok(())
    }

    #[test]
    fn other_files_are_refused() {
        let error = Form::read(Path::new("form.csv")).unwrap_err();
        assert!(
            error.to_string().contains("not a form definition"),
            "{error}"
        );
    }
}
