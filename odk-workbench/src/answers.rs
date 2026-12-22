//! Changing answers in a submission's XML.
//!
//! Only the answers asked for change; everything else stays as it was,
//! byte for byte, but for the submission's IDs: the changed version gets a
//! new `instanceID` and names the one it replaces in `deprecatedID`, as
//! ODK's own editing does. Calculations and skips aren't worked out again.
use crate::form::{FieldKind, Form, FormField};
use anyhow::{bail, ensure, Context, Result};
use quick_xml::events::Event;
use std::ops::Range;

/// An element, by where it is in the text.
struct Node {
    /// Its name as written, such as `orx:meta`.
    name: String,
    /// The whole element.
    span: Range<usize>,
    /// What is inside its tags; none for `<name/>`.
    inside: Option<Range<usize>>,
    attributes: Vec<(String, String)>,
    children: Vec<Node>,
}

impl Node {
    fn local(&self) -> &str {
        local(&self.name)
    }

    /// Its `index`th child of a name, counted from 1.
    fn child(&self, name: &str, index: usize) -> Option<&Node> {
        self.children
            .iter()
            .filter(|child| child.local() == name)
            .nth(index.checked_sub(1)?)
    }

    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| local(key) == name)
            .map(|(_, value)| value.as_str())
    }
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn parse(xml: &str) -> Result<Node> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut open: Vec<Node> = Vec::new();
    loop {
        let from = reader.buffer_position() as usize;
        let event = reader
            .read_event()
            .context("The submission's XML can't be read")?;
        let to = reader.buffer_position() as usize;
        let empty = matches!(event, Event::Empty(_));
        let done = match event {
            Event::Start(start) | Event::Empty(start) => {
                let mut attributes = Vec::new();
                for attribute in start.attributes().with_checks(false) {
                    let attribute = attribute?;
                    let key: &str = attribute.key.as_ref();
                    attributes.push((
                        key.to_owned(),
                        attribute
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)?
                            .into_owned(),
                    ));
                }
                let name = start.name();
                let name: &str = name.as_ref();
                let node = Node {
                    name: name.to_owned(),
                    span: from..to,
                    inside: (!empty).then_some(to..to),
                    attributes,
                    children: Vec::new(),
                };
                if empty {
                    Some(node)
                } else {
                    open.push(node);
                    None
                }
            }
            Event::End(_) => {
                let mut node = open.pop().context("The submission's XML is broken")?;
                node.span.end = to;
                if let Some(inside) = &mut node.inside {
                    inside.end = from;
                }
                Some(node)
            }
            Event::Eof => bail!("The submission's XML has no end"),
            _ => None,
        };
        if let Some(node) = done {
            match open.last_mut() {
                Some(parent) => parent.children.push(node),
                None => return Ok(node),
            }
        }
    }
}

fn unescape(text: &str) -> String {
    // Markup in an answer is as entities, or in a CDATA section.
    if let Some(data) = text
        .trim()
        .strip_prefix("<![CDATA[")
        .and_then(|rest| rest.strip_suffix("]]>"))
    {
        return data.to_owned();
    }
    quick_xml::escape::unescape(text).map_or_else(|_| text.to_owned(), |text| text.into_owned())
}

/// `node` written with `text` inside.
fn with_text(xml: &str, node: &Node, text: &str) -> String {
    let text = quick_xml::escape::escape(text);
    match &node.inside {
        Some(inside) => format!("{}{text}{}", &xml[..inside.start], &xml[inside.end..]),
        None => {
            let tag = xml[node.span.clone()]
                .trim_end_matches('>')
                .trim_end_matches('/')
                .trim_end();
            format!(
                "{}{tag}>{text}</{}>{}",
                &xml[..node.span.start],
                node.name,
                &xml[node.span.end..]
            )
        }
    }
}

/// `node` with `element` added as its last child.
fn with_child(xml: &str, node: &Node, element: &str) -> String {
    match &node.inside {
        Some(inside) => format!("{}{element}{}", &xml[..inside.end], &xml[inside.end..]),
        None => {
            let tag = xml[node.span.clone()]
                .trim_end_matches('>')
                .trim_end_matches('/')
                .trim_end();
            format!(
                "{}{tag}>{element}</{}>{}",
                &xml[..node.span.start],
                node.name,
                &xml[node.span.end..]
            )
        }
    }
}

/// One step to an answer: an element's name, and for a repeat which of its
/// rows, counted from 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub name: String,
    pub row: Option<usize>,
}

/// The submission a row is of: the first part of its `KEY`.
pub fn submission_of_key(key: &str) -> &str {
    key.split('/').next().unwrap_or(key)
}

/// The way to the question at `path` in the table row with `key`, such as
/// `uuid:…/deploy/sampler[2]`.
pub fn steps(form: &Form, key: &str, path: &[String]) -> Result<Vec<Step>> {
    let of_key: Vec<(&str, Option<usize>)> = key
        .split('/')
        .skip(1)
        .map(
            |part| match part.strip_suffix(']').and_then(|part| part.split_once('[')) {
                Some((name, row)) => (name, row.parse().ok()),
                None => (part, None),
            },
        )
        .collect();
    let mut within = true;
    (1..=path.len())
        .map(|end| {
            let name = &path[end - 1];
            let row = of_key
                .get(end - 1)
                .filter(|(of_key, _)| within && *of_key == name.as_str())
                .map(|(_, row)| *row);
            within = row.is_some();
            let repeat = form
                .field(&path[..end])
                .is_some_and(|field| field.kind == FieldKind::Repeat);
            let row = row.flatten();
            ensure!(
                !repeat || row.is_some(),
                "It is asked in the repeat {name}: choose rows of that repeat's table"
            );
            Ok(Step {
                name: name.clone(),
                row: if repeat { row } else { None },
            })
        })
        .collect()
}

/// A submission's XML being changed.
pub struct Submission {
    xml: String,
}

impl Submission {
    pub fn read(xml: &str) -> Result<Self> {
        let root = parse(xml)?;
        ensure!(
            root.attribute("encrypted") != Some("yes")
                && root.child("base64EncryptedKey", 1).is_none(),
            "It is encrypted, so its answers can't be changed on the server"
        );
        Ok(Self {
            xml: xml.to_owned(),
        })
    }

    /// The version of the form it was made with.
    pub fn form_version(&self) -> Result<String> {
        Ok(parse(&self.xml)?
            .attribute("version")
            .unwrap_or_default()
            .to_owned())
    }

    /// Answer the question at `steps` with `value`; returns the answer
    /// before, blank if there was none. A question that was skipped has no
    /// place in the submission, and gets one.
    pub fn answer(&mut self, steps: &[Step], value: &str) -> Result<String> {
        let root = parse(&self.xml)?;
        let mut node = &root;
        for (index, step) in steps.iter().enumerate() {
            let Some(child) = node.child(&step.name, step.row.unwrap_or(1)) else {
                ensure!(
                    steps[index..].iter().all(|step| step.row.is_none()),
                    "The submission has no such row of {} any more",
                    step.name
                );
                if value.is_empty() {
                    return Ok(String::new());
                }
                let mut element = quick_xml::escape::escape(value).into_owned();
                for step in steps[index..].iter().rev() {
                    element = format!("<{0}>{element}</{0}>", step.name);
                }
                self.xml = with_child(&self.xml, node, &element);
                return Ok(String::new());
            };
            node = child;
        }
        ensure!(
            node.children.is_empty(),
            "{} is a group, not a question",
            node.local()
        );
        let before = node
            .inside
            .clone()
            .map_or_else(String::new, |inside| unescape(&self.xml[inside]));
        if before != value {
            self.xml = with_text(&self.xml, node, value);
        }
        Ok(before)
    }

    /// The changed submission as a new version, with ID `id`, of the one it
    /// was.
    pub fn new_version(mut self, id: &str) -> Result<String> {
        let current = {
            let root = parse(&self.xml)?;
            let instance = root
                .child("meta", 1)
                .and_then(|meta| meta.child("instanceID", 1))
                .context("The submission has no instanceID, so it can't be changed")?;
            let inside = instance.inside.clone().unwrap_or_default();
            let current = unescape(&self.xml[inside]).trim().to_owned();
            ensure!(
                !current.is_empty(),
                "The submission has no instanceID, so it can't be changed"
            );
            self.xml = with_text(&self.xml, instance, id);
            current
        };
        let root = parse(&self.xml)?;
        let meta = root
            .child("meta", 1)
            .context("The submission has no meta")?;
        self.xml = match meta.child("deprecatedID", 1) {
            Some(deprecated) => with_text(&self.xml, deprecated, &current),
            None => {
                // In the namespace instanceID is in.
                let prefix = meta
                    .child("instanceID", 1)
                    .and_then(|instance| instance.name.split_once(':'))
                    .map_or(String::new(), |(prefix, _)| format!("{prefix}:"));
                let current = quick_xml::escape::escape(current.as_str());
                with_child(
                    &self.xml,
                    meta,
                    &format!("<{prefix}deprecatedID>{current}</{prefix}deprecatedID>"),
                )
            }
        };
        Ok(self.xml)
    }
}

/// Whether answers to a question can be changed here: not to those whose
/// answer is a file or a shape.
pub fn can_change(field: &FormField) -> bool {
    field.kind.holds_answers()
        && !matches!(
            field.kind,
            FieldKind::Media | FieldKind::Geotrace | FieldKind::Geoshape
        )
}

/// The question a dataset's column holds the answers of, if they can be
/// changed: a choice's or a location part's column is of its question.
pub fn question_of_column<'a>(form: &'a Form, column: &str) -> Option<&'a FormField> {
    let questions = || form.fields.iter().filter(|field| can_change(field));
    questions()
        .find(|field| crate::export::unreserved(field.name()) == column)
        .or_else(|| {
            questions()
                .filter(|field| {
                    matches!(field.kind, FieldKind::SelectMultiple | FieldKind::Geopoint)
                        && column
                            .strip_prefix(field.name())
                            .is_some_and(|rest| rest.starts_with('_'))
                })
                .max_by_key(|field| field.name().len())
        })
}

/// Check that `value` is an answer `field` takes, or say what it takes.
/// Blank takes the answer out.
pub fn check(form: &Form, field: &FormField, value: &str) -> Result<()> {
    if value.is_empty() {
        return Ok(());
    }
    let name = field.name();
    let choices = field
        .choice_list
        .as_ref()
        .and_then(|list| form.choices.get(list))
        .filter(|choices| !choices.is_empty());
    let known = |value: &str| {
        choices.is_none_or(|choices| choices.iter().any(|choice| choice.name == value))
    };
    match field.kind {
        FieldKind::Integer => ensure!(
            value.parse::<i32>().is_ok(),
            "{name} takes a whole number, such as 12"
        ),
        FieldKind::Decimal => ensure!(
            value.parse::<f64>().is_ok_and(f64::is_finite),
            "{name} takes a number, such as 12.5"
        ),
        FieldKind::Date => ensure!(
            chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok(),
            "{name} takes a date, such as 2026-03-09"
        ),
        FieldKind::DateTime => ensure!(
            chrono::DateTime::parse_from_rfc3339(value).is_ok(),
            "{name} takes a date and time with its offset, such as 2026-03-09T14:02:00.000+03:00"
        ),
        FieldKind::Time => ensure!(
            chrono::DateTime::parse_from_rfc3339(&format!("2026-01-01T{value}")).is_ok(),
            "{name} takes a time with its offset, such as 14:02:00.000+03:00"
        ),
        FieldKind::Boolean => ensure!(
            matches!(value, "true" | "false"),
            "{name} takes true or false"
        ),
        FieldKind::SelectOne => ensure!(known(value), "{name} has no choice {value:?}"),
        FieldKind::SelectMultiple => {
            for value in value.split(' ') {
                ensure!(
                    !value.is_empty() && known(value),
                    "{name} has no choice {value:?}: write choices with one space between"
                );
            }
        }
        FieldKind::Geopoint => {
            let parts: Vec<f64> = value
                .split(' ')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .unwrap_or_default();
            ensure!(
                (2..=4).contains(&parts.len())
                    && parts.iter().all(|part| part.is_finite())
                    && parts[0].abs() <= 90.0
                    && parts[1].abs() <= 180.0,
                "{name} takes a location: latitude, longitude, altitude and accuracy, such as \
                 -1.2921 36.8219 1795 4.5"
            );
        }
        FieldKind::Text | FieldKind::Barcode => {}
        _ => bail!("Answers to {name} can't be changed here"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0"?>
<data id="f" version="2" xmlns:orx="http://openrosa.org/xforms">
  <!-- kept -->
  <name>Tom &amp; Ann</name><note/>
  <g><sampler><id>1</id></sampler><sampler><id>2</id><n  a="x" /></sampler></g>
  <orx:meta><orx:instanceID>uuid:one</orx:instanceID></orx:meta>
</data>"#;

    fn step(name: &str) -> Step {
        Step {
            name: name.into(),
            row: None,
        }
    }

    fn row(name: &str, row: usize) -> Step {
        Step {
            name: name.into(),
            row: Some(row),
        }
    }

    #[test]
    fn only_what_is_asked_changes() -> Result<()> {
        let mut submission = Submission::read(XML)?;
        assert_eq!(submission.form_version()?, "2");
        assert_eq!(submission.answer(&[step("name")], "<Zoë>")?, "Tom & Ann");
        assert_eq!(submission.answer(&[step("note")], "seen")?, "");
        let second = [step("g"), row("sampler", 2), step("id")];
        assert_eq!(submission.answer(&second, "22")?, "2");
        let empty = [step("g"), row("sampler", 2), step("n")];
        assert_eq!(submission.answer(&empty, "5")?, "");
        // A question that was skipped, in a group that was too.
        assert_eq!(submission.answer(&[step("h"), step("late")], "a")?, "");
        assert_eq!(submission.answer(&[step("h"), step("more")], "b")?, "");
        assert_eq!(
            submission.new_version("uuid:two")?,
            XML.replace("Tom &amp; Ann", "&lt;Zoë&gt;")
                .replace("<note/>", "<note>seen</note>")
                .replace("<id>2</id><n  a=\"x\" />", "<id>22</id><n  a=\"x\">5</n>")
                .replace(
                    "uuid:one</orx:instanceID></orx:meta>\n",
                    "uuid:two</orx:instanceID><orx:deprecatedID>uuid:one</orx:deprecatedID>\
                     </orx:meta>\n<h><late>a</late><more>b</more></h>"
                )
        );
        Ok(())
    }

    #[test]
    fn a_later_version_replaces_the_one_before() -> Result<()> {
        let once = Submission::read(XML)?.new_version("uuid:two")?;
        let twice = Submission::read(&once)?.new_version("uuid:three")?;
        assert!(twice.contains("<orx:instanceID>uuid:three</orx:instanceID>"));
        assert!(twice.contains("<orx:deprecatedID>uuid:two</orx:deprecatedID>"));
        assert_eq!(twice.matches("deprecatedID>").count(), 2);
        Ok(())
    }

    #[test]
    fn what_cant_be_changed_is_refused() -> Result<()> {
        let mut submission = Submission::read(XML)?;
        let gone = [step("g"), row("sampler", 3), step("id")];
        assert!(submission.answer(&gone, "x").is_err());
        assert!(submission.answer(&[step("g")], "x").is_err());
        assert!(Submission::read(r#"<data encrypted="yes"><x/></data>"#).is_err());
        assert!(Submission::read("<data><a></data>").is_err());
        let bare = Submission::read("<data><a/></data>")?;
        assert!(bare.new_version("uuid:x").is_err());
        Ok(())
    }
}
