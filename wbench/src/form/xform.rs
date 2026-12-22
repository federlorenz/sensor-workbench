//! Reading an XForm: the primary instance gives the fields and their order,
//! the binds their types, the body their controls, labels and choices, and
//! `itext` the labels' translations.
use super::{Choice, FieldKind, Form, FormField, MediaKind};
use anyhow::{bail, Context, Result};
use quick_xml::events::Event;
use std::collections::{BTreeMap, BTreeSet};

/// An element: its local name, attributes by local name, children and text.
#[derive(Debug, Default)]
struct Element {
    name: String,
    attributes: BTreeMap<String, String>,
    children: Vec<Element>,
    text: String,
}

impl Element {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(String::as_str)
    }

    fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|child| child.name == name)
    }

    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.children.iter().filter(move |child| child.name == name)
    }

    /// The first element named `name` here or below, depth first.
    fn find(&self, name: &str) -> Option<&Element> {
        if self.name == name {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(name))
    }
}

fn local(name: &str) -> String {
    name.rsplit(':').next().unwrap_or_default().to_owned()
}

/// The predefined entities' and character references' text.
fn reference(name: &str) -> Option<String> {
    let text = match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        _ => {
            let code = if let Some(hex) = name.strip_prefix("#x") {
                u32::from_str_radix(hex, 16).ok()
            } else {
                name.strip_prefix('#')
                    .and_then(|decimal| decimal.parse().ok())
            };
            return code.and_then(char::from_u32).map(String::from);
        }
    };
    Some(text.to_owned())
}

fn parse(xml: &str) -> Result<Element> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut stack = vec![Element::default()];
    loop {
        let event = reader.read_event().with_context(|| {
            format!("The XML can't be read at byte {}", reader.buffer_position())
        })?;
        let opens = matches!(event, Event::Start(_));
        match event {
            Event::Start(start) | Event::Empty(start) => {
                let mut element = Element {
                    name: local(start.name().as_ref()),
                    ..Element::default()
                };
                for attribute in start.attributes().with_checks(false) {
                    let attribute = attribute?;
                    let key: &str = attribute.key.as_ref();
                    if key == "xmlns" || key.starts_with("xmlns:") {
                        continue;
                    }
                    let value = attribute
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)?
                        .into_owned();
                    element.attributes.insert(local(key), value);
                }
                if opens {
                    stack.push(element);
                } else {
                    stack.last_mut().expect("root").children.push(element);
                }
            }
            Event::End(_) => {
                let element = stack.pop().expect("an open element");
                let Some(parent) = stack.last_mut() else {
                    bail!("The XML closes more elements than it opens");
                };
                parent.children.push(element);
            }
            Event::Text(text) => {
                let text = quick_xml::escape::unescape(&text.xml10_content())
                    .map(|text| text.into_owned())
                    .unwrap_or_else(|_| text.xml10_content().into_owned());
                stack.last_mut().expect("root").text.push_str(&text);
            }
            Event::CData(data) => {
                let text = data.xml10_content().into_owned();
                stack.last_mut().expect("root").text.push_str(&text);
            }
            Event::GeneralRef(entity) => {
                let name = entity.xml10_content();
                if let Some(text) = reference(&name) {
                    stack.last_mut().expect("root").text.push_str(&text);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    let mut root = stack.pop().expect("root");
    if !stack.is_empty() {
        bail!("The XML ends before all its elements close");
    }
    root.children.pop().context("The XML has no elements")
}

/// A bind's type and properties.
#[derive(Default)]
struct Bind {
    kind: Option<String>,
    readonly: bool,
    calculate: bool,
    saves_to: Option<String>,
    preload: Option<(String, String)>,
}

/// What the body says of a field.
#[derive(Default)]
struct Control {
    /// The control's element: `input`, `select1`, `select`, `upload`,
    /// `trigger`, `range`, `rank`, `group` or `repeat`.
    element: String,
    /// An upload's `mediatype`, such as `image/*`.
    media_type: Option<String>,
    label: Option<Label>,
    choices: Option<Choices>,
}

enum Label {
    /// Text written in the body.
    Text(String),
    /// A translation's ID.
    Itext(String),
}

enum Choices {
    /// The choices written in the control, as `<item>`s.
    Items(Vec<(String, Label)>),
    /// A secondary instance's items, by its ID.
    Instance(String),
}

fn label_of(element: &Element) -> Option<Label> {
    let label = element.child("label")?;
    if let Some(reference) = label.attribute("ref") {
        let id = reference
            .trim()
            .strip_prefix("jr:itext(")
            .and_then(|rest| rest.strip_suffix(')'))?
            .trim()
            .trim_matches(['\'', '"']);
        return Some(Label::Itext(id.to_owned()));
    }
    let text = label.text.trim();
    (!text.is_empty()).then(|| Label::Text(text.to_owned()))
}

/// The instance ID in an itemset's `instance('id')/root/item…`.
fn itemset_instance(nodeset: &str) -> Option<String> {
    let rest = nodeset.trim().strip_prefix("instance(")?;
    let end = rest.find(')')?;
    Some(rest[..end].trim().trim_matches(['\'', '"']).to_owned())
}

/// The body's controls, by the absolute path they refer to.
fn controls(element: &Element, into: &mut BTreeMap<String, Control>) {
    let reference = element
        .attribute("ref")
        .or_else(|| element.attribute("nodeset"));
    let known = [
        "input", "select1", "select", "upload", "trigger", "range", "rank", "group", "repeat",
        "odk:rank",
    ];
    if let Some(reference) = reference.filter(|_| known.contains(&element.name.as_str())) {
        let control = into.entry(reference.trim().to_owned()).or_default();
        // A repeat sits in a group of the same path: the repeat wins.
        if control.element != "repeat" {
            control.element = element.name.clone();
        }
        if let Some(media_type) = element.attribute("mediatype") {
            control.media_type = Some(media_type.to_owned());
        }
        if control.label.is_none() {
            control.label = label_of(element);
        }
        if let Some(itemset) = element.child("itemset") {
            if let Some(instance) = itemset.attribute("nodeset").and_then(itemset_instance) {
                control.choices = Some(Choices::Instance(instance));
            }
        } else if element.child("item").is_some() {
            let items = element
                .children_named("item")
                .filter_map(|item| {
                    let value = item.child("value")?.text.trim().to_owned();
                    let label = label_of(item).unwrap_or_else(|| Label::Text(value.clone()));
                    Some((value, label))
                })
                .collect();
            control.choices = Some(Choices::Items(items));
        }
    }
    for child in &element.children {
        controls(child, into);
    }
}

/// Each text ID's text in each language (`""` without languages).
type Texts = BTreeMap<String, BTreeMap<String, String>>;

/// The translations: the texts, and the languages in order with the default
/// one.
fn translations(itext: Option<&Element>) -> (Texts, Vec<String>, Option<String>) {
    let mut texts = Texts::new();
    let mut languages = Vec::new();
    let mut default = None;
    for translation in itext
        .into_iter()
        .flat_map(|itext| itext.children_named("translation"))
    {
        let language = translation.attribute("lang").unwrap_or_default().to_owned();
        if translation.attribute("default").is_some() {
            default = Some(language.clone());
        }
        if !language.is_empty() && !languages.contains(&language) {
            languages.push(language.clone());
        }
        for text in translation.children_named("text") {
            let Some(id) = text.attribute("id") else {
                continue;
            };
            // The plain value, rather than a short, image or audio form.
            let value = text
                .children_named("value")
                .find(|value| value.attribute("form").is_none())
                .or_else(|| text.child("value"));
            if let Some(value) = value {
                texts
                    .entry(id.to_owned())
                    .or_default()
                    .insert(language.clone(), value.text.trim().to_owned());
            }
        }
    }
    (texts, languages, default)
}

pub(super) fn read(xml: &str) -> Result<Form> {
    let html = parse(xml)?;
    let model = html.find("model").context("The XForm has no model")?;
    let instances: Vec<&Element> = model.children_named("instance").collect();
    let primary = instances
        .iter()
        .find(|instance| instance.attribute("id").is_none())
        .or(instances.first())
        .and_then(|instance| instance.children.first())
        .context("The XForm has no primary instance")?;
    let mut binds: BTreeMap<String, Bind> = BTreeMap::new();
    for bind in model.children_named("bind") {
        let Some(nodeset) = bind.attribute("nodeset") else {
            continue;
        };
        let preload = bind.attribute("preload").map(|preload| {
            (
                preload.to_owned(),
                bind.attribute("preloadParams")
                    .unwrap_or_default()
                    .to_owned(),
            )
        });
        binds.insert(
            nodeset.trim().to_owned(),
            Bind {
                kind: bind.attribute("type").map(str::to_owned),
                readonly: bind
                    .attribute("readonly")
                    .is_some_and(|readonly| readonly.trim() == "true()"),
                calculate: bind.attribute("calculate").is_some(),
                saves_to: bind.attribute("saveto").map(str::to_owned),
                preload,
            },
        );
    }
    let mut body = BTreeMap::new();
    if let Some(element) = html.find("body") {
        controls(element, &mut body);
    }
    let (texts, languages, default_language) = translations(model.child("itext"));
    let translated = |label: &Label| -> BTreeMap<String, String> {
        match label {
            Label::Text(text) => BTreeMap::from([(String::new(), text.clone())]),
            Label::Itext(id) => texts.get(id).cloned().unwrap_or_default(),
        }
    };

    let mut form = Form {
        id: primary.attribute("id").unwrap_or_default().to_owned(),
        title: html
            .find("title")
            .map(|title| title.text.trim().to_owned())
            .unwrap_or_default(),
        version: primary.attribute("version").unwrap_or_default().to_owned(),
        languages,
        default_language,
        ..Form::default()
    };
    let root = format!("/{}", primary.name);
    let mut seen = BTreeSet::new();
    let mut lists = BTreeMap::new();
    walk(primary, &[], &mut |path, element| {
        let absolute = format!("{root}/{}", path.join("/"));
        if !seen.insert(absolute.clone()) {
            return;
        }
        let bind = binds.get(&absolute);
        let control = body.get(&absolute);
        let kind = kind_of(element, bind, control);
        let labels = control
            .and_then(|control| control.label.as_ref())
            .map(&translated)
            .unwrap_or_default();
        let mut choice_list = None;
        if let Some(choices) = control.and_then(|control| control.choices.as_ref()) {
            match choices {
                Choices::Instance(id) => choice_list = Some(id.clone()),
                Choices::Items(items) => {
                    let list = path.last().cloned().unwrap_or_default();
                    let choices = items
                        .iter()
                        .map(|(name, label)| Choice {
                            name: name.clone(),
                            labels: translated(label),
                        })
                        .collect();
                    lists.insert(list.clone(), choices);
                    choice_list = Some(list);
                }
            }
        }
        // An upload says what it takes; a file kept without one, as
        // background audio, is audio.
        let media = (kind == FieldKind::Media).then(|| {
            control
                .and_then(|control| control.media_type.as_deref())
                .map_or(MediaKind::Audio, MediaKind::of_media_type)
        });
        form.fields.push(FormField {
            path: path.to_vec(),
            kind,
            labels,
            choice_list,
            media,
            removed: None,
            saves_to: bind.and_then(|bind| bind.saves_to.clone()),
        });
    });
    // Choice lists in secondary instances, with labels written in them or
    // given by translation.
    for instance in &instances {
        let Some(id) = instance.attribute("id") else {
            continue;
        };
        if !form
            .fields
            .iter()
            .any(|field| field.choice_list.as_deref() == Some(id))
        {
            continue;
        }
        let Some(root) = instance.children.first() else {
            continue;
        };
        let choices = root
            .children_named("item")
            .filter_map(|item| {
                let name = item.child("name").or_else(|| item.child("value"))?;
                let labels = if let Some(itext) = item.child("itextId") {
                    texts.get(itext.text.trim()).cloned().unwrap_or_default()
                } else {
                    item.child("label")
                        .map(|label| {
                            BTreeMap::from([(String::new(), label.text.trim().to_owned())])
                        })
                        .unwrap_or_default()
                };
                Some(Choice {
                    name: name.text.trim().to_owned(),
                    labels,
                })
            })
            .collect();
        lists.insert(id.to_owned(), choices);
    }
    form.choices = lists;
    Ok(form)
}

/// Call `visit` for each element below `element`, depth first, with its
/// path of names below the root.
fn walk(element: &Element, path: &[String], visit: &mut dyn FnMut(&[String], &Element)) {
    for child in &element.children {
        let mut path = path.to_vec();
        path.push(child.name.clone());
        visit(&path, child);
        walk(child, &path, visit);
    }
}

fn kind_of(element: &Element, bind: Option<&Bind>, control: Option<&Control>) -> FieldKind {
    let control_element = control.map(|control| control.element.as_str());
    if control_element == Some("repeat") || element.attribute("template").is_some() {
        return FieldKind::Repeat;
    }
    if !element.children.is_empty() || control_element == Some("group") {
        return FieldKind::Group;
    }
    match control_element {
        Some("select1") => return FieldKind::SelectOne,
        Some("select") | Some("rank") => return FieldKind::SelectMultiple,
        Some("upload") => return FieldKind::Media,
        _ => {}
    }
    let Some(bind) = bind else {
        return FieldKind::Text;
    };
    // A read-only question with nothing to calculate shows text: a note.
    if control_element == Some("input") && bind.readonly && !bind.calculate {
        return FieldKind::Note;
    }
    if let Some((preload, params)) = &bind.preload {
        match (preload.as_str(), params.as_str()) {
            ("timestamp", _) => return FieldKind::DateTime,
            ("date", _) => return FieldKind::Date,
            _ => {}
        }
    }
    match bind
        .kind
        .as_deref()
        .map(|kind| kind.rsplit(':').next().unwrap_or(kind))
    {
        Some("int") | Some("integer") => FieldKind::Integer,
        Some("decimal") => FieldKind::Decimal,
        Some("date") => FieldKind::Date,
        Some("time") => FieldKind::Time,
        Some("dateTime") => FieldKind::DateTime,
        Some("geopoint") => FieldKind::Geopoint,
        Some("geotrace") => FieldKind::Geotrace,
        Some("geoshape") => FieldKind::Geoshape,
        Some("barcode") => FieldKind::Barcode,
        Some("binary") => FieldKind::Media,
        Some("boolean") => FieldKind::Boolean,
        _ => FieldKind::Text,
    }
}
