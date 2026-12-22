//! Answers to questions and choices taken out of a form in later versions.
use odk_workbench::{
    export::{prepare, Export, Options, Prepared, PreparedTable},
    form::Form,
    versions,
};

/// A form of `version`, from its instance, binds and body.
fn form(version: &str, instance: &str, binds: &[(&str, &str)], body: &str) -> Form {
    let binds: String = binds
        .iter()
        .map(|(path, kind)| format!(r#"<bind nodeset="/data/{path}" type="{kind}"/>"#))
        .collect();
    Form::from_xform(&format!(
        r#"<h:html xmlns="http://www.w3.org/2002/xforms" xmlns:h="http://www.w3.org/1999/xhtml">
<h:head><h:title>Visits</h:title><model><instance><data id="visits" version="{version}">{instance}<meta><instanceID/></meta></data></instance>{binds}</model></h:head>
<h:body>{body}</h:body></h:html>"#
    ))
    .unwrap()
}

fn choices(path: &str, label: &str, items: &[(&str, &str)]) -> String {
    let items: String = items
        .iter()
        .map(|(value, label)| format!("<item><label>{label}</label><value>{value}</value></item>"))
        .collect();
    format!(r#"<select1 ref="/data/{path}"><label>{label}</label>{items}</select1>"#)
}

fn input(path: &str, label: &str) -> String {
    format!(r#"<input ref="/data/{path}"><label>{label}</label></input>"#)
}

/// The first version: with a room count, a place, coal as a fuel, a remark
/// in a group, a question nobody answered and a repeat of pets.
fn first() -> Form {
    form(
        "1",
        "<rooms/><fuel/><place/><g><remark/></g><never/><pet><kind/></pet>",
        &[
            ("rooms", "int"),
            ("fuel", "string"),
            ("place", "geopoint"),
            ("g/remark", "string"),
            ("never", "string"),
            ("pet/kind", "string"),
        ],
        &[
            input("rooms", "How many rooms?"),
            choices(
                "fuel",
                "Fuel",
                &[("1", "Wood"), ("2", "Coal"), ("3", "Dung")],
            ),
            input("place", "Where?"),
            format!(r#"<group ref="/data/g">{}</group>"#, input("g/remark", "Remark")),
            input("never", "Never answered"),
            format!(
                r#"<group ref="/data/pet"><label>Pet</label><repeat nodeset="/data/pet">{}</repeat></group>"#,
                input("pet/kind", "What kind?")
            ),
        ]
        .concat(),
    )
}

/// The current version: the remark is outside its group now.
fn current() -> Form {
    let mut form = form(
        "2",
        "<fuel/><remark/>",
        &[("fuel", "string"), ("remark", "string")],
        &[
            choices("fuel", "Main fuel", &[("1", "Firewood"), ("4", "LPG")]),
            input("remark", "Remark"),
        ]
        .concat(),
    );
    form.older = vec![first()];
    form
}

fn export() -> Export {
    Export::from_files(vec![
        (
            "visits.csv".into(),
            "SubmissionDate,rooms,fuel,place-Latitude,place-Longitude,place-Altitude,\
             place-Accuracy,g-remark,never,remark,meta-instanceID,KEY,FormVersion\n\
             2026-03-02T08:00:00.000Z,,4,,,,,,,new remark,uuid:b,uuid:b,2\n\
             2026-03-01T08:00:00.000Z,3,2,-1.5,36.5,1700,5,old remark,,,uuid:a,uuid:a,1\n"
                .into(),
        ),
        (
            "visits-pet.csv".into(),
            "kind,PARENT_KEY,KEY\ncat,uuid:a,uuid:a/pet[1]\n".into(),
        ),
    ])
    .unwrap()
}

fn made(form: &Form, export: &Export, removed_questions: bool) -> Prepared {
    prepare(
        form,
        export,
        &Options {
            removed_questions,
            ..Options::default()
        },
    )
    .unwrap()
}

fn values<'a>(table: &'a PreparedTable, name: &str) -> Vec<&'a str> {
    let index = table
        .columns
        .iter()
        .position(|column| column.name == name)
        .unwrap_or_else(|| panic!("no {name} among {:?}", names(table)));
    table.rows.iter().map(|row| row[index].as_str()).collect()
}

fn names(table: &PreparedTable) -> Vec<&str> {
    table.columns.iter().map(|c| c.name.as_str()).collect()
}

#[test]
fn removed_questions_keep_their_type_label_and_choices() {
    let prepared = made(&current(), &export(), true);
    assert!(prepared.unknown.is_empty(), "{:?}", prepared.unknown);
    let submissions = &prepared.tables[0];
    assert_eq!(values(submissions, "rooms"), ["", "3"]);
    assert_eq!(values(submissions, "place_latitude"), ["", "-1.5"]);
    let rooms = submissions
        .columns
        .iter()
        .find(|column| column.name == "rooms")
        .unwrap();
    assert_eq!(
        rooms.kind,
        sensor_workbench::ingest::table_import::ColumnType::Number
    );
    assert_eq!(
        rooms.label.as_deref(),
        Some("How many rooms? [no longer asked; last in version 1]")
    );
    // Coal is gone from the form but was answered; dung never was. The
    // current version's own labels stay.
    assert_eq!(values(submissions, "fuel"), ["LPG", "Coal"]);
    let fuel = submissions
        .columns
        .iter()
        .find(|column| column.name == "fuel")
        .unwrap();
    assert_eq!(
        fuel.label.as_deref(),
        Some("Main fuel (1 = Firewood, 4 = LPG, 2 = Coal)")
    );
    // The question that moved keeps its name; the one it was gives way.
    assert_eq!(values(submissions, "remark"), ["new remark", ""]);
    assert_eq!(values(submissions, "remark_before"), ["", "old remark"]);
    // What nobody answered isn't brought back.
    assert!(!names(submissions).contains(&"never"));

    let pets = &prepared.tables[1];
    assert_eq!((pets.name.as_str(), pets.title.as_str()), ("pet", "Pet"));
    assert_eq!(values(pets, "kind"), ["cat"]);
    assert_eq!(
        versions::removed_questions(&current(), &export()),
        ["rooms", "place", "remark", "kind"]
    );
}

#[test]
fn without_them_the_dataset_is_the_current_versions() {
    let prepared = made(&current(), &export(), false);
    // As Central's export without them gives.
    let plain = Export::from_files(vec![(
        "visits.csv".into(),
        "SubmissionDate,fuel,remark,meta-instanceID,KEY,FormVersion\n\
         2026-03-02T08:00:00.000Z,4,new remark,uuid:b,uuid:b,2\n\
         2026-03-01T08:00:00.000Z,2,,uuid:a,uuid:a,1\n"
            .into(),
    )])
    .unwrap();
    let mut form = current();
    form.older.clear();
    assert_eq!(prepared.tables, made(&form, &plain, false).tables);
    assert_eq!(values(&prepared.tables[0], "fuel"), ["LPG", "2"]);
    // A dataset made before there was a choice stays as it was.
    let options: Options = serde_json::from_str(
        r#"{"time":"SubmissionDate","labels":true,"language":null,"time_zone":null}"#,
    )
    .unwrap();
    assert!(!options.removed_questions);
}

#[test]
fn several_versions_give_each_question_once() {
    let mut form = current();
    // Between the two: rooms already asked otherwise, and gone after.
    let middle = self::form(
        "1b",
        "<rooms/><fuel/>",
        &[("rooms", "int"), ("fuel", "string")],
        &[
            input("rooms", "Rooms in the house?"),
            choices("fuel", "Fuel", &[("2", "Charcoal and coal")]),
        ]
        .concat(),
    );
    form.older.insert(0, middle);
    let prepared = made(&form, &export(), true);
    let submissions = &prepared.tables[0];
    let rooms = submissions
        .columns
        .iter()
        .filter(|column| column.name.starts_with("rooms"))
        .collect::<Vec<_>>();
    assert_eq!(rooms.len(), 1);
    assert_eq!(
        rooms[0].label.as_deref(),
        Some("Rooms in the house? [no longer asked; last in version 1b]")
    );
    assert_eq!(values(submissions, "fuel"), ["LPG", "Charcoal and coal"]);
}

#[test]
fn repeats_that_share_a_name_cant_be_told_apart() {
    assert!(versions::fits(&current(), &export()));
    let mut form = current();
    form.older.push(self::form(
        "0",
        "<g><pet><kind/></pet></g>",
        &[("g/pet/kind", "string")],
        &format!(
            r#"<group ref="/data/g"><group ref="/data/g/pet"><repeat nodeset="/data/g/pet">{}</repeat></group></group>"#,
            input("g/pet/kind", "Kind")
        ),
    ));
    assert!(!versions::fits(&form, &export()));
}
