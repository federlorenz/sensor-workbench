//! Links to other datasets: columns brought into a view by a rule over any
//! columns, read again from the other dataset each time.
use sensor_workbench::{
    assistant::{
        self,
        links::{several_in_words, AssistantLinks},
        PromptStyle,
    },
    dataset::{Condition, Value},
    ingest::{
        table_import::{self, ImportFile, Role},
        ScanCancellation,
    },
    linked::{
        link_matches, linkable,
        pairs::{together, PlacedLink, Together},
        reference, rule_matches,
        shared::{shared, Hop, Kept, Restriction, Shared},
        through::along,
        DatasetLink, LinkColumn, LinkPair, LinkRule, LinkSummary, Several, SeveralMatches, Watch,
    },
    model::{parse_metadata_time, Document, MetadataTime, Revision},
    project::{self, ProjectWorkspace},
    project_versions::{UsedDataset, Versions},
    projects::{collect, Project, ProjectLink, ProjectStep},
    query::ViewIndex,
    table_view::{
        Aggregation, ColumnCast, ColumnEdit, ColumnKind, OwnedFilter, Sort, Statistic, TableEdit,
        TableHistory, TableLayout, WindowOperation,
    },
};
use std::path::{Path, PathBuf};

const HOUSEHOLDS: &str = "\
household,stove,round,members
H1,lpg,1,4
H2,wood,1,6
H4,wood,1,3
";

/// H1 is visited twice, at 08:00 and 10:00; H3 is no household above.
const VISITS: &str = "\
timestamp,home,visit,weight,nurse
2026-01-05 08:00:00,H1,1,60,Ada
2026-01-05 10:00:00,H1,2,62,Ben
2026-01-05 09:00:00,H2,1,70,Ada
2026-01-06 09:00:00,H3,1,80,Ben
";

/// A dataset file of a CSV table, whose datetimes are in `zone`.
fn dataset(path: &Path, csv: &str, zone: Option<chrono_tz::Tz>) -> PathBuf {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("table.csv");
    std::fs::write(&file, csv).unwrap();
    let file = ImportFile {
        path: file,
        sheet: None,
    };
    let (_, mut plan) = table_import::read(&file, None, &ScanCancellation::default()).unwrap();
    for column in &mut plan.columns {
        if column.role != Role::Timestamp {
            column.role = Role::Measurement;
        }
    }
    plan.unprefixed = true;
    plan.time_zone = zone;
    let cache = temp.path().join("cache");
    let revision = table_import::import(&plan, &cache, &ScanCancellation::default()).unwrap();
    let document = Document::new(cache.canonicalize().unwrap(), revision.id.clone());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    project::save(path, &document, &revision).unwrap();
    path.to_owned()
}

struct Open {
    document: Document,
    revision: Revision,
    _workspace: ProjectWorkspace,
}

fn open(path: &Path) -> Open {
    let (document, revision, workspace) = project::open(path).unwrap();
    Open {
        document,
        revision,
        _workspace: workspace,
    }
}

impl Open {
    fn index(&self, history: &TableHistory) -> anyhow::Result<ViewIndex> {
        ViewIndex::new(
            &self.document.workspace,
            &self.revision,
            &history.settings()?,
        )
    }

    fn rows(&self, history: &TableHistory) -> Vec<Vec<Value>> {
        let index = self.index(history).unwrap();
        index
            .read(
                &self.document.workspace,
                &self.revision,
                0..index.row_count(),
            )
            .unwrap()
    }
}

fn pair(other: &str, rule: LinkRule, column: &str) -> LinkPair {
    LinkPair {
        column: column.into(),
        other: other.into(),
        rule,
        within: None,
    }
}

/// A rule between two files, whatever a project calls them.
fn rule(pairs: &[LinkPair], condition: Option<&str>, several: Several) -> ProjectLink {
    ProjectLink {
        from: "these".into(),
        to: "others".into(),
        view: None,
        pairs: pairs.to_vec(),
        condition: condition.map(str::to_owned),
        several,
        once: false,
    }
}

fn bring(column: &str, kind: ColumnKind) -> LinkColumn {
    LinkColumn {
        column: column.into(),
        name: format!("their_{column}"),
        kind,
        summary: None,
    }
}

fn link(dataset: &str, pairs: Vec<LinkPair>, columns: Vec<LinkColumn>) -> DatasetLink {
    DatasetLink {
        dataset: dataset.into(),
        view: None,
        pairs,
        columns,
        condition: None,
        several: Several::Stop,
        once: false,
        through: Vec::new(),
        joined: false,
    }
}

/// A view of the link's columns beside `shown`.
fn linked(link: &DatasetLink, shown: &[&str]) -> TableHistory {
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(step(link)).unwrap();
    let brought = link.columns.iter().map(|column| column.name.clone());
    history
        .push(TableEdit::Columns {
            fields: Some(
                shown
                    .iter()
                    .map(|name| name.to_string())
                    .chain(brought)
                    .collect(),
            ),
        })
        .unwrap();
    history
}

fn step(link: &DatasetLink) -> TableEdit {
    TableEdit::ColumnValues {
        edit: ColumnEdit::Link {
            link: Box::new(link.clone()),
        },
    }
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

fn number(value: f64) -> Value {
    Value::Number(value)
}

fn clock_time(written: &str) -> Value {
    match parse_metadata_time(written).unwrap() {
        MetadataTime::Wall(time) | MetadataTime::Utc(time) => Value::Timestamp(time),
    }
}

/// The households and visits, in one folder.
fn trial(folder: &Path) -> (PathBuf, PathBuf) {
    (
        dataset(&folder.join("households.swb"), HOUSEHOLDS, None),
        dataset(&folder.join("visits.swb"), VISITS, None),
    )
}

#[test]
fn one_match_per_row_links_and_the_rest_stay_blank() {
    let temp = tempfile::tempdir().unwrap();
    let (households, visits) = trial(temp.path());
    let visits = open(&visits);
    let named = reference(&visits.document.workspace, &households).unwrap();
    assert_eq!(named, "households.swb");
    let link = link(
        &named,
        vec![pair("household", LinkRule::Equal, "home")],
        vec![
            bring("stove", ColumnKind::Text),
            bring("members", ColumnKind::Number),
        ],
    );
    let history = linked(&link, &["home"]);
    assert_eq!(
        visits.rows(&history),
        [
            [text("H1"), text("lpg"), number(4.0)],
            [text("H2"), text("wood"), number(6.0)],
            [text("H1"), text("lpg"), number(4.0)],
            [text("H3"), Value::Missing, Value::Missing],
        ]
    );
    let index = visits.index(&history).unwrap();
    let [counts] = index.links() else {
        panic!("one link")
    };
    assert_eq!((counts.rows, counts.matched, counts.unmatched), (4, 3, 1));
    assert_eq!(counts.unmatched_examples, ["H3"]);
    assert_eq!(counts.source, "households");

    // Later steps use the columns brought in, as any other.
    let mut wood = history.clone();
    wood.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "their_stove".into(),
            condition: Condition::Eq(text("wood")),
        },
    })
    .unwrap();
    assert_eq!(visits.rows(&wood).len(), 1);

    // The step keeps the rule, and reads back as it was.
    let saved = serde_json::to_string(&step(&link)).unwrap();
    assert!(!saved.contains("lpg"), "{saved}");
    assert_eq!(
        serde_json::from_str::<TableEdit>(&saved).unwrap(),
        step(&link)
    );
}

#[test]
fn several_matches_stop_the_link_until_something_decides() {
    let temp = tempfile::tempdir().unwrap();
    let (households, _) = trial(temp.path());
    let households = open(&households);
    let mut rule = link(
        "visits.swb",
        vec![pair("home", LinkRule::Equal, "household")],
        vec![bring("weight", ColumnKind::Number)],
    );
    let error = households
        .index(&linked(&rule, &["household"]))
        .err()
        .unwrap();
    assert!(error.is::<SeveralMatches>());
    let message = format!("{error:#}");
    assert!(
        message.starts_with("1 of 3 rows match several rows of visits, such as H1. "),
        "{message}"
    );
    // The check counts them rather than failing.
    let settings = TableHistory::new(TableLayout::Full).settings().unwrap();
    let workspace = &households.document.workspace;
    let counts = link_matches(workspace, &households.revision, &settings, &rule).unwrap();
    assert_eq!(
        (counts.matched, counts.unmatched, counts.several),
        (1, 1, 1)
    );
    assert_eq!(counts.several_examples, ["H1"]);

    let weights = |rule: &DatasetLink| -> Vec<Value> {
        households
            .rows(&linked(rule, &["household"]))
            .into_iter()
            .map(|mut row| row.remove(1))
            .collect()
    };
    // Another pair of columns: the visit of the round.
    let mut both = rule.clone();
    both.pairs.push(pair("visit", LinkRule::Equal, "round"));
    assert_eq!(weights(&both), [number(60.0), number(70.0), Value::Missing]);

    // The first or last by a column.
    rule.several = Several::Last { by: "visit".into() };
    assert_eq!(weights(&rule), [number(62.0), number(70.0), Value::Missing]);
    rule.several = Several::First {
        by: "timestamp".into(),
    };
    assert_eq!(weights(&rule), [number(60.0), number(70.0), Value::Missing]);

    // Summaries, a different one for each column.
    rule.several = Several::Summarise;
    rule.columns = [
        ("weight", ColumnKind::Number, LinkSummary::Mean),
        ("nurse", ColumnKind::Text, LinkSummary::List),
        ("timestamp", ColumnKind::Datetime, LinkSummary::Max),
        ("visit", ColumnKind::Number, LinkSummary::Count),
    ]
    .into_iter()
    .map(|(column, kind, summary)| LinkColumn {
        summary: Some(summary),
        ..bring(column, kind)
    })
    .collect();
    let rows = households.rows(&linked(&rule, &["household"]));
    assert_eq!(
        rows[0],
        [
            text("H1"),
            number(61.0),
            text("Ada, Ben"),
            clock_time("2026-01-05 10:00"),
            number(2.0)
        ]
    );
    assert!(rows[2][1..].iter().all(|value| *value == Value::Missing));
}

/// A column that is the same in several matches does not decide.
#[test]
fn a_tie_is_never_settled_silently() {
    let temp = tempfile::tempdir().unwrap();
    let (households, _) = trial(temp.path());
    dataset(
        &temp.path().join("stoves.swb"),
        "home,bought,fuel\nH1,2020,gas\nH1,2020,coal\nH2,,wood\nH2,2019,gas\n",
        None,
    );
    let households = open(&households);
    let mut rule = link(
        "stoves.swb",
        vec![pair("home", LinkRule::Equal, "household")],
        vec![bring("fuel", ColumnKind::Text)],
    );
    rule.several = Several::First {
        by: "bought".into(),
    };
    let error = households.index(&linked(&rule, &[])).err().unwrap();
    let message = format!("{error:#}");
    assert!(message.contains("bought does not decide"), "{message}");
    // Only H1 is tied: H2's blank is passed over.
    assert!(message.starts_with("1 of 3 rows"), "{message}");
}

#[test]
fn before_after_and_nearest_compare_instants_across_time_zones() {
    let temp = tempfile::tempdir().unwrap();
    // Readings on a UTC clock; visits written three hours ahead of it.
    let readings = dataset(
        &temp.path().join("readings.swb"),
        "timestamp,home,pm\n\
         2026-01-05 04:00:00,H1,1\n\
         2026-01-05 05:30:00,H1,2\n\
         2026-01-05 06:00:00,H1,3\n\
         2026-01-05 06:50:00,H1,4\n",
        None,
    );
    dataset(
        &temp.path().join("visits.swb"),
        VISITS,
        Some(chrono_tz::Africa::Dar_es_Salaam),
    );
    let readings = open(&readings);
    let visit = |rule: LinkRule, within: Option<f64>| -> Vec<Value> {
        let mut time = pair("timestamp", rule, "timestamp");
        time.within = within;
        let mut link = link(
            "visits.swb",
            vec![pair("home", LinkRule::Equal, "home"), time],
            vec![bring("visit", ColumnKind::Number)],
        );
        link.several = Several::Last {
            by: "timestamp".into(),
        };
        readings
            .rows(&linked(&link, &["pm"]))
            .into_iter()
            .map(|mut row| row.remove(1))
            .collect()
    };
    let (one, two, none) = (number(1.0), number(2.0), Value::Missing);
    // The visits are at 05:00 and 07:00 UTC.
    let hour = 3_600_000.0;
    assert_eq!(
        visit(LinkRule::AtOrBefore, None),
        [none.clone(), one.clone(), one.clone(), one.clone()]
    );
    assert_eq!(
        visit(LinkRule::AtOrBefore, Some(hour)),
        [none.clone(), one.clone(), one.clone(), none.clone()]
    );
    assert_eq!(
        visit(LinkRule::AtOrAfter, Some(hour)),
        [one.clone(), none.clone(), two.clone(), two.clone()]
    );
    // 06:00 is as far from both: the last by time is taken.
    assert_eq!(
        visit(LinkRule::Nearest, None),
        [one.clone(), one.clone(), two.clone(), two.clone()]
    );
    assert_eq!(
        visit(LinkRule::Nearest, Some(hour / 2.0)),
        [none.clone(), one, none, two]
    );
}

/// Datetimes brought in are the same moments, on the view's own clock.
#[test]
fn datetimes_brought_in_show_on_the_views_clock() {
    let temp = tempfile::tempdir().unwrap();
    let zone = Some(chrono_tz::Africa::Dar_es_Salaam);
    let here = dataset(
        &temp.path().join("here.swb"),
        "timestamp,home\n2026-01-05 12:00:00,H2\n",
        zone,
    );
    dataset(&temp.path().join("visits.swb"), VISITS, None);
    let here = open(&here);
    let rule = link(
        "visits.swb",
        vec![pair("home", LinkRule::Equal, "home")],
        vec![bring("timestamp", ColumnKind::Datetime)],
    );
    // 09:00 UTC is 12:00 there.
    assert_eq!(
        here.rows(&linked(&rule, &["timestamp"])),
        [[
            clock_time("2026-01-05 12:00"),
            clock_time("2026-01-05 12:00")
        ]]
    );
}

#[test]
fn a_period_is_matched_by_its_start_and_end() {
    let temp = tempfile::tempdir().unwrap();
    let readings = dataset(
        &temp.path().join("readings.swb"),
        "home,day\nH1,3\nH1,10\nH1,11\nH1,25\nH2,3\n",
        None,
    );
    dataset(
        &temp.path().join("phases.swb"),
        "home,from,to,phase\nH1,1,10,baseline\nH1,11,20,trial\n",
        None,
    );
    let readings = open(&readings);
    let rule = link(
        "phases.swb",
        vec![
            pair("home", LinkRule::Equal, "home"),
            pair("from", LinkRule::AtOrBefore, "day"),
            pair("to", LinkRule::AtOrAfter, "day"),
        ],
        vec![bring("phase", ColumnKind::Text)],
    );
    let phases: Vec<_> = readings
        .rows(&linked(&rule, &["day"]))
        .into_iter()
        .map(|mut row| row.remove(1))
        .collect();
    assert_eq!(
        phases,
        [
            text("baseline"),
            text("baseline"),
            text("trial"),
            Value::Missing,
            Value::Missing
        ]
    );
}

fn by_household(value: &str) -> TableEdit {
    by("home", value)
}

fn by(group: &str, value: &str) -> TableEdit {
    TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![group.into()],
            values: vec![value.into()],
            statistics: vec![Statistic::Mean],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    }
}

#[test]
fn saved_views_link_and_links_apply_after_an_aggregation() {
    let temp = tempfile::tempdir().unwrap();
    let (households, visits) = trial(temp.path());
    // Mean weight by household, saved as a view of the visits.
    let mut means = TableHistory::new(TableLayout::Full);
    means.push(by_household("weight")).unwrap();
    let mut saved = open(&visits);
    saved
        .document
        .add_saved_table("Mean weight", means.clone())
        .unwrap();
    project::save(&visits, &saved.document, &saved.revision).unwrap();
    let offered = linkable(&visits, Some("Mean weight")).unwrap();
    assert_eq!(offered.views, ["Mean weight"]);
    let names: Vec<_> = offered.columns.iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["home", "weight_mean"]);

    let survey = open(&households);
    let mut rule = link(
        "visits.swb",
        vec![pair("home", LinkRule::Equal, "household")],
        vec![bring("weight_mean", ColumnKind::Number)],
    );
    rule.view = Some("Mean weight".into());
    assert_eq!(
        survey.rows(&linked(&rule, &["household"])),
        [
            [text("H1"), number(61.0)],
            [text("H2"), number(70.0)],
            [text("H4"), Value::Missing],
        ]
    );

    // The other way: households' stoves beside each mean.
    let visits = open(&visits);
    means
        .push(step(&link(
            "households.swb",
            vec![pair("household", LinkRule::Equal, "home")],
            vec![bring("stove", ColumnKind::Text)],
        )))
        .unwrap();
    assert_eq!(
        visits.rows(&means),
        [
            [text("H1"), number(61.0), text("lpg")],
            [text("H2"), number(70.0), text("wood")],
            [text("H3"), number(80.0), Value::Missing],
        ]
    );
    assert_eq!(visits.index(&means).unwrap().links()[0].matched, 2);
}

/// The other dataset is read as last saved, also behind an aggregation that
/// was kept, and a link stops when several matches newly appear.
#[test]
fn changes_in_the_other_dataset_are_followed() {
    let temp = tempfile::tempdir().unwrap();
    let (households, visits_path) = trial(temp.path());
    let mut visits = open(&visits_path);
    let rule = link(
        "households.swb",
        vec![pair("household", LinkRule::Equal, "home")],
        vec![bring("members", ColumnKind::Number)],
    );
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(step(&rule)).unwrap();
    history.push(by_household("their_members")).unwrap();
    let view = visits.document.add_table(TableLayout::Full).unwrap();
    *visits.document.table_history_mut(view).unwrap() = history.clone();
    let mut watch = Watch::default();
    assert!(!watch.changed(&visits.document));

    let index = visits.index(&history).unwrap();
    assert_eq!(visits.rows(&history)[0], [text("H1"), number(4.0)]);
    assert!(index.is_current() && !watch.changed(&visits.document));

    dataset(
        &households,
        &HOUSEHOLDS.replace("H1,lpg,1,4", "H1,lpg,1,14"),
        None,
    );
    assert!(!index.is_current());
    assert!(watch.changed(&visits.document) && !watch.changed(&visits.document));
    assert_eq!(visits.rows(&history)[0], [text("H1"), number(14.0)]);

    dataset(&households, &format!("{HOUSEHOLDS}H1,wood,2,5\n"), None);
    let error = visits.index(&history).err().unwrap();
    assert!(format!("{error:#}").contains("match several"), "{error:#}");

    std::fs::remove_file(&households).unwrap();
    assert!(watch.changed(&visits.document));
    let error = visits.index(&history).err().unwrap();
    assert!(
        format!("{error:#}").contains("Could not find the linked dataset"),
        "{error:#}"
    );
}

#[test]
fn saving_elsewhere_keeps_the_link_and_the_folder_can_move() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("work");
    let (_, visits_path) = trial(&folder);
    let mut visits = open(&visits_path);
    let rule = link(
        "households.swb",
        vec![pair("household", LinkRule::Equal, "home")],
        vec![bring("stove", ColumnKind::Text)],
    );
    visits
        .document
        .add_saved_table("With stoves", linked(&rule, &["home"]))
        .unwrap();
    let results = folder.join("results");
    std::fs::create_dir(&results).unwrap();
    let copy = results.join("visits.swb");
    project::save(&copy, &visits.document, &visits.revision).unwrap();
    drop(visits);

    let moved = temp.path().join("moved");
    std::fs::rename(&folder, &moved).unwrap();
    let visits = open(&moved.join("results/visits.swb"));
    let history = visits.document.table_view_named("With stoves").unwrap();
    let TableEdit::ColumnValues {
        edit: ColumnEdit::Link { link },
    } = &history.edits()[0]
    else {
        panic!("a link")
    };
    assert_eq!(link.dataset, "../households.swb");
    assert_eq!(visits.rows(&history)[0], [text("H1"), text("lpg")]);
}

#[test]
fn links_that_cannot_apply_say_why() {
    let temp = tempfile::tempdir().unwrap();
    let (_, visits) = trial(temp.path());
    let mut saved = open(&visits);
    let good = link(
        "households.swb",
        vec![pair("household", LinkRule::Equal, "home")],
        vec![bring("stove", ColumnKind::Text)],
    );
    let why = |change: &dyn Fn(&mut DatasetLink)| {
        let mut link = good.clone();
        change(&mut link);
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(step(&link)).unwrap();
        format!("{:#}", saved.index(&history).err().expect("no link"))
    };
    let check = |change: &dyn Fn(&mut DatasetLink), expected: &str| {
        let why = why(change);
        assert!(why.contains(expected), "{why}");
    };
    check(
        &|link| link.pairs[0].column = "timestamp".into(),
        "different types",
    );
    check(&|link| link.pairs[0].rule = LinkRule::Nearest, "as equal");
    check(&|link| link.pairs[0].other = "nowhere".into(), "nowhere");
    check(&|link| link.columns[0].name = "nurse".into(), "already has");
    check(
        &|link| link.columns[0].kind = ColumnKind::Number,
        "has changed",
    );
    check(&|link| link.view = Some("Gone".into()), "\"Gone\"");
    check(&|link| link.dataset = "gone.swb".into(), "gone.swb");

    // A view that links to itself, by way of its own dataset file.
    let mut round = good.clone();
    round.dataset = "visits.swb".into();
    round.view = Some("Round".into());
    round.pairs[0].other = "home".into();
    round.columns = vec![bring("nurse", ColumnKind::Text)];
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(step(&round)).unwrap();
    saved
        .document
        .add_saved_table("Round", history.clone())
        .unwrap();
    project::save(&visits, &saved.document, &saved.revision).unwrap();
    let error = format!("{:#}", saved.index(&history).err().unwrap());
    assert!(error.contains("lead back"), "{error}");
}

/// A project's datasets from elsewhere are copied into its folder, with the
/// links between them going to the copies.
#[test]
fn a_collected_project_is_complete_in_its_folder() {
    let temp = tempfile::tempdir().unwrap();
    let away = temp.path().join("away");
    let (households, visits) = trial(&away);
    let folder = temp.path().join("project");
    let mut project = Project::create(&folder).unwrap();
    // One in the folder, which links to one that is not, and so does a
    // dataset beside that one.
    let inside = dataset(&folder.join("visits.swb"), VISITS, None);
    let stray = dataset(&temp.path().join("stray.swb"), HOUSEHOLDS, None);
    let with_link = |path: &Path, to: &[&Path]| {
        let mut open = open(path);
        for (index, to) in to.iter().enumerate() {
            let rule = link(
                &reference(&open.document.workspace, to).unwrap(),
                vec![pair("household", LinkRule::Equal, "home")],
                vec![bring("stove", ColumnKind::Text)],
            );
            open.document
                .add_saved_table(&format!("Link {index}"), linked(&rule, &["home"]))
                .unwrap();
        }
        project::save(path, &open.document, &open.revision).unwrap();
    };
    with_link(&inside, &[&households]);
    with_link(&visits, &[&households, &stray]);
    for path in [&inside, &households, &visits] {
        let step = project.adding(path).unwrap();
        project.push(step).unwrap();
    }
    let original = std::fs::read(&visits).unwrap();

    let datasets: Vec<_> = project
        .datasets()
        .iter()
        .map(|dataset| (dataset.name.clone(), project.path(dataset)))
        .collect();
    let collected = collect(project.folder(), &datasets).unwrap();
    assert_eq!(
        collected.files.iter().collect::<Vec<_>>(),
        [
            (&"households".into(), &"datasets/households.swb".into()),
            (&"visits 2".into(), &"datasets/visits.swb".into()),
        ]
    );
    assert_eq!(collected.relinked, [inside.canonicalize().unwrap()]);
    let stray = stray.canonicalize().unwrap().display().to_string();
    assert_eq!(collected.lacking.iter().collect::<Vec<_>>(), [&stray]);
    assert_eq!(std::fs::read(&visits).unwrap(), original);
    project
        .push(ProjectStep::Collect {
            files: collected.files,
        })
        .unwrap();

    // Without the originals, and elsewhere.
    std::fs::remove_dir_all(&away).unwrap();
    let sent = temp.path().join("sent");
    std::fs::rename(&folder, &sent).unwrap();
    let project = Project::open(&sent).unwrap();
    for (name, to) in [
        ("visits", "datasets/households.swb"),
        ("visits 2", "households.swb"),
    ] {
        let visits = open(&project.path_of(name).unwrap());
        let history = visits.document.table_view_named("Link 0").unwrap();
        let TableEdit::ColumnValues {
            edit: ColumnEdit::Link { link },
        } = &history.edits()[0]
        else {
            panic!("a link")
        };
        assert_eq!(link.dataset, to);
        assert_eq!(visits.rows(&history)[0], [text("H1"), text("lpg")]);
    }
    // All is there already.
    let datasets: Vec<_> = project
        .datasets()
        .iter()
        .map(|dataset| (dataset.name.clone(), project.path(dataset)))
        .collect();
    assert!(collect(project.folder(), &datasets)
        .unwrap()
        .files
        .is_empty());
}

#[test]
fn a_rule_is_checked_between_two_files() {
    let temp = tempfile::tempdir().unwrap();
    let (households, visits) = trial(temp.path());
    let pairs = [pair("home", LinkRule::Equal, "household")];
    let counts = |several: Several| {
        let counts = rule_matches(&households, &visits, &rule(&pairs, None, several)).unwrap();
        (counts.matched, counts.unmatched, counts.several)
    };
    assert_eq!(counts(Several::Stop), (1, 1, 1));
    assert_eq!(counts(Several::Summarise), (2, 1, 0));
    assert_eq!(counts(Several::Last { by: "visit".into() }), (2, 1, 0));
}

/// A project's view names datasets as the project does, so it follows them
/// when they are renamed, moved and collected.
#[test]
fn a_projects_view_follows_its_datasets() {
    let temp = tempfile::tempdir().unwrap();
    let (households, visits) = trial(&temp.path().join("away"));
    let mut project = Project::create(&temp.path().join("project")).unwrap();
    for path in [&visits, &households] {
        let step = project.adding(path).unwrap();
        project.push(step).unwrap();
    }
    let rule = link(
        "households.swb",
        vec![pair("household", LinkRule::Equal, "home")],
        vec![bring("stove", ColumnKind::Text)],
    );
    let history = linked(&rule, &["home"]);
    let base = open(&visits);
    let view = project
        .view_of("visits", &base.document.workspace, &history)
        .unwrap();
    assert_eq!(
        view.linked().into_iter().collect::<Vec<_>>(),
        ["households"]
    );
    project
        .push(ProjectStep::SetView {
            name: "Stoves".into(),
            view,
        })
        .unwrap();
    // Neither dataset can go while the view uses it.
    for name in ["visits", "households"] {
        let step = ProjectStep::RemoveDataset { name: name.into() };
        let error = project.push(step).unwrap_err();
        assert!(format!("{error:#}").contains("Stoves"), "{error:#}");
    }
    project
        .push(ProjectStep::RenameDataset {
            name: "households".into(),
            to: "Homes".into(),
        })
        .unwrap();
    let datasets: Vec<_> = project
        .datasets()
        .iter()
        .map(|dataset| (dataset.name.clone(), project.path(dataset)))
        .collect();
    let files = collect(project.folder(), &datasets).unwrap().files;
    project.push(ProjectStep::Collect { files }).unwrap();
    drop(base);
    std::fs::remove_dir_all(temp.path().join("away")).unwrap();

    let project = Project::open(project.folder()).unwrap();
    let base = open(&project.path_of("visits").unwrap());
    let kept = project.view("Stoves").unwrap();
    assert_eq!(kept.linked().into_iter().collect::<Vec<_>>(), ["Homes"]);
    let opened = project.open_view(kept, &base.document.workspace, &base.revision);
    assert!(opened.is_complete());
    assert_eq!(base.rows(&opened.history)[0], [text("H1"), text("lpg")]);
    // Unchanged, it is the view that is kept.
    let again = |history: &TableHistory| {
        project
            .view_of("visits", &base.document.workspace, history)
            .unwrap()
    };
    let mut history = opened.history;
    assert_eq!(&again(&history), kept);
    history.undo();
    assert_ne!(&again(&history), kept);
}

/// Every kind of step in the demo's views reads back from a project.
#[test]
fn a_project_keeps_every_kind_of_step() {
    let temp = tempfile::tempdir().unwrap();
    let (document, revision) = sensor_workbench::demo::open(&temp.path().join("demo")).unwrap();
    let file = temp.path().join("demo.swb");
    project::save(&file, &document, &revision).unwrap();
    let mut project = Project::create(&temp.path().join("project")).unwrap();
    let step = project.adding(&file).unwrap();
    project.push(step).unwrap();
    let mut kept = 0;
    for name in document.saved_table_names() {
        let Some(history) = document.table_view_named(name) else {
            continue;
        };
        let view = project
            .view_of("demo", &document.workspace, &history)
            .unwrap();
        project
            .push(ProjectStep::SetView {
                name: name.into(),
                view,
            })
            .unwrap();
        kept += 1;
    }
    assert!(kept > 5);
    let read = Project::open(project.folder()).unwrap();
    assert_eq!(read.views(), project.views());
    for (name, view) in read.views() {
        let opened = read.open_view(view, &document.workspace, &revision);
        assert!(opened.is_complete(), "{name}: {}", opened.summary());
    }
}

/// Save a view in the dataset at `path` under `name`.
fn save_in(path: &Path, name: &str, history: TableHistory) {
    let mut base = open(path);
    let id = base.document.add_named_table(name, history).unwrap();
    base.document.save_view(id, name, true).unwrap();
    project::save(path, &base.document, &base.revision).unwrap();
}

/// A project's view tells of a change to any dataset it reads, itself or
/// through the saved views it links to, until it is checked.
#[test]
fn a_projects_view_tells_when_its_datasets_changed() {
    let temp = tempfile::tempdir().unwrap();
    let away = temp.path().join("away");
    let (households, visits) = trial(&away);
    // Households by way of a view that itself links a third dataset.
    const VILLAGES: &str = "home,village\nH1,Kia\nH2,Kia\n";
    let villages = dataset(&away.join("villages.swb"), VILLAGES, None);
    let through = link(
        "villages.swb",
        vec![pair("home", LinkRule::Equal, "household")],
        vec![bring("village", ColumnKind::Text)],
    );
    save_in(&households, "Placed", linked(&through, &["household"]));
    let mut project = Project::create(&temp.path().join("project")).unwrap();
    for path in [&visits, &households] {
        let step = project.adding(path).unwrap();
        project.push(step).unwrap();
    }
    let mut rule = link(
        "households.swb",
        vec![pair("household", LinkRule::Equal, "home")],
        vec![bring("village", ColumnKind::Text)],
    );
    rule.view = Some("Placed".into());
    let mut versions = Versions::default();
    let mut view = {
        let base = open(&visits);
        let history = linked(&rule, &["home"]);
        project
            .view_of("visits", &base.document.workspace, &history)
            .unwrap()
    };
    view.used = versions.used(&project, &view, None, &[]);
    let used: Vec<_> = view.used.iter().map(|used| used.dataset.as_str()).collect();
    assert_eq!(
        used,
        [
            "project:visits",
            "project:households",
            "../away/villages.swb"
        ]
    );
    let set = |project: &mut Project, view| {
        let name = "Villages".to_owned();
        project.push(ProjectStep::SetView { name, view }).unwrap();
    };
    set(&mut project, view);
    let mut changes = |project: &Project| {
        let view = project.view("Villages").unwrap();
        versions.changes(project, view, None)
    };
    assert!(changes(&project).is_empty());

    // The same data read again, or what the view does not read, is no
    // change, nor is a new name or place.
    dataset(&visits, VISITS, None);
    assert!(changes(&project).is_empty(), "{:?}", changes(&project));
    save_in(&households, "Other", TableHistory::new(TableLayout::Full));
    assert!(changes(&project).is_empty(), "{:?}", changes(&project));
    project
        .push(ProjectStep::RenameDataset {
            name: "households".into(),
            to: "Homes".into(),
        })
        .unwrap();
    assert!(changes(&project).is_empty(), "{:?}", changes(&project));

    // More visits, other steps in the saved view, fewer villages.
    dataset(
        &visits,
        &format!("{VISITS}2026-01-07 09:00:00,H2,2,71,Ada\n"),
        None,
    );
    assert_eq!(changes(&project), ["visits has changed: 5 rows, was 4."]);
    let mut placed = linked(&through, &["household"]);
    placed
        .push(TableEdit::AddFilter {
            filter: OwnedFilter {
                field: "household".into(),
                condition: Condition::Eq(text("H1")),
            },
        })
        .unwrap();
    save_in(&households, "Placed", placed);
    std::fs::remove_file(&villages).unwrap();
    let said = changes(&project);
    assert_eq!(said.len(), 3, "{said:?}");
    assert_eq!(said[1], "The view “Placed” saved in Homes has other steps.");
    assert!(said[2].contains("villages.swb can't be read"), "{said:?}");

    // Saving steps does not pass over the changes; checking it does, but
    // for the one that can't be read.
    let view = project.view("Villages").unwrap().clone();
    assert_eq!(versions.used(&project, &view, None, &view.used), view.used);
    let used: Vec<UsedDataset> = versions.checked(&project, &view, None);
    assert_eq!(used[2], view.used[2]);
    let name = "Villages".to_owned();
    project.push(ProjectStep::CheckView { name, used }).unwrap();
    let mut changes = |project: &Project| {
        let view = project.view("Villages").unwrap();
        versions.changes(project, view, None).len()
    };
    assert_eq!(changes(&project), 1);
    dataset(&villages, VILLAGES, None);
    assert_eq!(changes(&project), 0);
    // It is a step like any other, kept in the file.
    let mut project = Project::open(project.folder()).unwrap();
    assert_eq!(changes(&project), 0);
    project.undo().unwrap();
    assert_eq!(changes(&project), 2);
}

/// An assistant uses a project's links by name, and no other file.
#[test]
fn an_assistant_uses_a_projects_links() {
    let temp = tempfile::tempdir().unwrap();
    let (households, visits) = trial(temp.path());
    let rule = ProjectLink {
        from: "visits".into(),
        to: "households".into(),
        view: None,
        pairs: vec![pair("household", LinkRule::Equal, "home")],
        condition: None,
        several: Several::Summarise,
        once: false,
    };
    let base = open(&visits);
    let read = |base: &Open, path: &Path, rule: ProjectLink, proposes| {
        let offers = [("visited".to_owned(), path.to_owned(), rule)];
        AssistantLinks::read(&base.document.workspace, &offers, proposes)
    };
    let links = read(&base, &households, rule.clone(), true);
    let history = TableHistory::new(TableLayout::Full);
    let prompt = |base: &Open, links: &AssistantLinks| {
        let style = PromptStyle::Full;
        assistant::prompt_with(&base.revision, &history, "Stoves", style, links).unwrap()
    };
    let asked = prompt(&base, &links);
    for expected in [
        "\"const\":\"use_link\"",
        "Link \"visited\": a row of households matches where its `household` equals this table's \
         `home`. Several matches are summarised",
        "- `stove`: text\n",
    ] {
        assert!(asked.contains(expected), "{expected}");
    }
    assert!(!asked.contains("households.swb"));
    assert!(!prompt(&base, &AssistantLinks::default()).contains("use_link"));

    // Its step becomes an ordinary link step.
    let reply = r#"{"steps":[{"operation":"use_link","link":"visited","columns":[
        {"column":"stove","summary":"list"},
        {"column":"members","name":"people","summary":"mean"}]},
        {"operation":"columns","fields":["home","stove","people"]}],"explanation":"Stoves."}"#;
    let steps = assistant::parse_reply_with(reply, &links).unwrap().steps;
    assert_eq!(
        several_in_words(&steps[0]).unwrap(),
        "It summarises several matches: stove (list of values), people (mean)."
    );
    let checked = assistant::check(&history, &base.revision, &steps);
    let made = checked.history.clone().unwrap();
    assert_eq!(base.rows(&made)[0], [text("H1"), text("lpg"), number(4.0)]);
    // A later prompt tells of it without the file.
    let style = PromptStyle::Full;
    let later = assistant::prompt_with(&base.revision, &made, "Sort", style, &links).unwrap();
    assert!(later.contains("adds [\"stove\",\"people\"]"));
    assert!(!later.contains("households.swb"));

    // What it gets wrong is told, for it to correct.
    let problem = |links: &AssistantLinks, step: &str| {
        let error = assistant::parse_reply_with(&format!("[{step}]"), links).unwrap_err();
        format!("{error:#}")
    };
    let used = |link: &str, rest: &str| {
        format!(r#"{{"operation":"use_link","link":"{link}","columns":[{rest}}}"#)
    };
    for (step, expected) in [
        (
            used("nurses", r#"{"column":"stove"}]"#),
            "there is no link \"nurses\"; there are \"visited\"",
        ),
        (
            used("visited", r#"{"column":"fuel","summary":"list"}]"#),
            "households has no column \"fuel\"",
        ),
        (
            used("visited", r#"{"column":"stove"}]"#),
            "give \"stove\" a summary",
        ),
        (
            used(
                "visited",
                r#"{"column":"stove"}],"several":{"first":{"by":"round"}}"#,
            ),
            "already says what to do",
        ),
    ] {
        let said = problem(&links, &step);
        assert!(said.contains(expected), "{said}");
    }
    let own = serde_json::to_string(&step(&link(
        "households.swb",
        vec![pair("household", LinkRule::Equal, "home")],
        vec![bring("stove", ColumnKind::Text)],
    )))
    .unwrap();
    assert!(problem(&links, &own).contains("use_link"));
    let none = AssistantLinks::default();
    assert!(problem(&none, &used("visited", r#"{"column":"stove"}]"#)).contains("no links to use"));

    // From the households, several visits match one, which the link leaves
    // open: an answer may be proposed only where the user sees it first.
    let survey = open(&households);
    let links = read(&survey, &visits, rule.reversed(), true);
    assert!(prompt(&survey, &links).contains("the user will be asked to agree to"));
    let latest = used(
        "visited",
        r#"{"column":"weight"}],"several":{"last":{"by":"visit"}}"#,
    );
    let steps = assistant::parse_reply_with(&latest, &links).unwrap().steps;
    let checked = assistant::check(&history, &survey.revision, &steps);
    let made = survey.rows(&checked.history.clone().unwrap());
    assert_eq!(made[0].last(), Some(&number(62.0)));
    let unseen = read(&survey, &visits, rule.reversed(), false);
    assert!(!prompt(&survey, &unseen).contains("the user will be asked to agree to"));
    assert!(problem(&unseen, &latest).contains("for the user to decide"));
    let left = used("visited", r#"{"column":"weight"}]"#);
    let steps = assistant::parse_reply_with(&left, &unseen).unwrap().steps;
    let checked = assistant::check(&history, &survey.revision, &steps);
    assert!(survey.index(&checked.history.clone().unwrap()).is_err());
}

/// Monitors and visits, one row each, whose homes repeat and whose times
/// differ a little.
#[test]
fn a_link_says_which_rows_it_uses_more_than_once_or_never() {
    let temp = tempfile::tempdir().unwrap();
    let monitors = dataset(
        &temp.path().join("monitors.swb"),
        "timestamp,hhid,pm\n\
         2026-01-05 08:03:00,H1,10\n\
         2026-01-05 15:40:00,H1,20\n\
         2026-02-10 09:12:00,H1,30\n\
         2026-02-11 23:58:00,H2,50\n",
        None,
    );
    let visits = dataset(
        &temp.path().join("visits.swb"),
        "timestamp,home,stove\n\
         2026-01-05 08:21:00,H1,lpg\n\
         2026-02-10 08:55:00,H1,wood\n\
         2026-02-12 00:09:00,H2,lpg\n\
         2026-05-01 09:00:00,H3,wood\n",
        None,
    );
    let hour = 3_600_000.0;
    let within = |hours: f64| {
        let mut near = pair("timestamp", LinkRule::Nearest, "timestamp");
        near.within = Some(hours * hour);
        vec![pair("home", LinkRule::Equal, "hhid"), near]
    };
    let check = |pairs: &[LinkPair], several, once| {
        let rule = ProjectLink {
            once,
            ..rule(pairs, None, several)
        };
        rule_matches(&monitors, &visits, &rule).unwrap()
    };
    // Within two hours, each monitor has its own visit, or none.
    let counts = check(&within(2.0), Several::Stop, true);
    assert_eq!((counts.matched, counts.unmatched), (3, 1));
    assert_eq!((counts.shared, counts.unused), (0, 1));
    assert_eq!(counts.unused_examples, ["H3 · 2026-05-01 09:00:00.000"]);
    // Side by side, those furthest apart first.
    let apart: Vec<_> = counts.pairs.iter().map(|pair| pair.apart.clone()).collect();
    let minutes = |minutes: i64| Some(Value::Duration(minutes * 60_000));
    assert_eq!(apart, [minutes(18), minutes(-17), minutes(11)]);
    assert_eq!(counts.pairs[2].here[0], text("H2"));
    assert_eq!(
        (&counts.here[0], &counts.there[0]),
        (&"hhid".into(), &"home".into())
    );

    // Within eight, two monitors take one visit: told, and refused when
    // each is to be used only once.
    let counts = check(&within(8.0), Several::Stop, false);
    assert_eq!((counts.matched, counts.shared, counts.unused), (4, 1, 1));
    assert_eq!(
        counts.shared_examples,
        ["H1 · 2026-01-05 08:21:00.000 (by 2 rows)"]
    );
    assert_eq!(check(&within(8.0), Several::Stop, true).shared, 1);
    let base = open(&monitors);
    let mut rule = link(
        "visits.swb",
        within(8.0),
        vec![bring("stove", ColumnKind::Text)],
    );
    assert_eq!(base.rows(&linked(&rule, &["hhid"])).len(), 4);
    rule.once = true;
    let error = base.index(&linked(&rule, &["hhid"])).err().unwrap();
    assert!(error.is::<SeveralMatches>());
    assert!(
        error.to_string().starts_with(
            "1 row of visits is matched by several rows, such as H1 · 2026-01-05 08:21:00.000 \
             (by 2 rows)."
        ),
        "{error}"
    );

    // Summarised, every match of a row counts as a use.
    let home = [pair("home", LinkRule::Equal, "hhid")];
    let counts = check(&home, Several::Summarise, true);
    assert_eq!((counts.shared, counts.unused), (2, 1));
    let counts = check(&home, Several::Summarise, false);
    assert_eq!((counts.shared, counts.unused), (0, 1));
    assert!(counts.pairs.is_empty());
}

fn calculated(target: &str, expression: &str, kind: ColumnKind) -> TableEdit {
    TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: target.into(),
            expression: expression.into(),
            kind,
        },
    }
}

/// Datetimes that differ a little and ids written differently match by a
/// date and an id worked out on each side, each on its own clock.
#[test]
fn calculated_dates_and_ids_match() {
    let temp = tempfile::tempdir().unwrap();
    let nairobi = Some(chrono_tz::Africa::Nairobi);
    let monitors = dataset(
        &temp.path().join("monitors.swb"),
        "timestamp,hhid,pm\n\
         2026-01-05 00:30:00,hh-007,10\n\
         2026-01-06 23:58:00,HH012,20\n",
        nairobi,
    );
    let visits = dataset(
        &temp.path().join("visits.swb"),
        "timestamp,home,stove\n\
         2026-01-05 08:21:00,HH007,lpg\n\
         2026-01-06 09:00:00, hh_12 ,wood\n\
         2026-01-07 09:00:00,HH012,wood\n",
        None,
    );
    let number = |column: &str| format!("number(extract({column}, '[0-9]+'))");
    let keys = |column: &str| {
        let mut history = TableHistory::new(TableLayout::Full);
        for (name, expression, kind) in [
            ("day", "date(timestamp)", ColumnKind::Text),
            ("house", number(column).as_str(), ColumnKind::Number),
        ] {
            history.push(calculated(name, expression, kind)).unwrap();
        }
        history
    };
    let mut saved = open(&visits);
    saved
        .document
        .add_saved_table("Keyed", keys("home"))
        .unwrap();
    project::save(&visits, &saved.document, &saved.revision).unwrap();
    let mut rule = link(
        "visits.swb",
        vec![
            pair("house", LinkRule::Equal, "house"),
            pair("day", LinkRule::Equal, "day"),
        ],
        vec![bring("stove", ColumnKind::Text)],
    );
    rule.view = Some("Keyed".into());
    let base = open(&monitors);
    let mut history = keys("hhid");
    history
        .push(calculated(
            "utc day",
            "date(timestamp_utc)",
            ColumnKind::Text,
        ))
        .unwrap();
    history
        .push(calculated(
            "late",
            "hour(timestamp) - mean(hour(timestamp))",
            ColumnKind::Number,
        ))
        .unwrap();
    history.push(step(&rule)).unwrap();
    let show = |history: &TableHistory, fields: &[&str]| {
        let mut shown = history.clone();
        shown
            .push(TableEdit::Columns {
                fields: Some(fields.iter().map(|name| name.to_string()).collect()),
            })
            .unwrap();
        base.rows(&shown)
    };
    // Half past midnight in Nairobi is still the day before in UTC.
    assert_eq!(
        show(
            &history,
            &["day", "utc day", "late", "house", "their_stove"]
        ),
        [
            [
                text("2026-01-05"),
                text("2026-01-04"),
                Value::Number(-11.5),
                Value::Number(7.0),
                text("lpg")
            ],
            [
                text("2026-01-06"),
                text("2026-01-06"),
                Value::Number(11.5),
                Value::Number(12.0),
                text("wood")
            ],
        ]
    );
    // The text made is a column like any other: filtered and grouped by.
    history
        .push(TableEdit::AddFilter {
            filter: OwnedFilter {
                field: "day".into(),
                condition: Condition::Eq(text("2026-01-06")),
            },
        })
        .unwrap();
    assert_eq!(show(&history, &["day"]), [[text("2026-01-06")]]);
    let mut grouped = keys("hhid");
    grouped.push(by("day", "pm")).unwrap();
    grouped
        .push(calculated(
            "month",
            "extract(day, '^[0-9]+-[0-9]+')",
            ColumnKind::Text,
        ))
        .unwrap();
    assert_eq!(
        show(&grouped, &["month", "pm_mean"]),
        [
            [text("2026-01"), Value::Number(10.0)],
            [text("2026-01"), Value::Number(20.0)]
        ]
    );
}

/// Rows match by formulas over the two, alone or with pairs of columns.
#[test]
fn rows_match_by_a_formula() {
    let temp = tempfile::tempdir().unwrap();
    let nairobi = Some(chrono_tz::Africa::Nairobi);
    let monitors = dataset(
        &temp.path().join("monitors.swb"),
        "timestamp,hhid,pm\n\
         2026-01-05 00:30:00,hh-007,10\n\
         2026-01-05 15:40:00,HH007,20\n\
         2026-02-11 23:58:00,HH012,50\n\
         2026-03-01 09:00:00,HH012,60\n",
        nairobi,
    );
    let visits = dataset(
        &temp.path().join("visits.swb"),
        "timestamp,home,stove\n\
         2026-01-05 08:21:00,7,lpg\n\
         2026-01-05 16:00:00,7,wood\n\
         2026-02-12 00:09:00,12,lpg\n\
         2026-05-01 09:00:00,12,wood\n",
        nairobi,
    );
    let check = |pairs: &[LinkPair], condition: &str, several| {
        rule_matches(&monitors, &visits, &rule(pairs, Some(condition), several))
    };
    let ids = "number(extract(this.hhid, '[0-9]+')) == other.home";
    let day = "date(this.timestamp) == date(other.timestamp)";
    let near = "abs(this.timestamp - other.timestamp) < hours(3)";

    // The same household and day, on the clock there: two visits a day are
    // told of. Just before midnight and just after are different days.
    let counts = check(&[], &format!("{ids} & {day}"), Several::Stop).unwrap();
    assert_eq!(
        (counts.matched, counts.several, counts.unmatched),
        (0, 2, 2)
    );
    assert_eq!(counts.here, ["hhid", "timestamp"]);
    assert_eq!(counts.there, ["home", "timestamp"]);

    // Or a few hours apart, whatever the day.
    let either = format!("{ids} & ({day} | {near})");
    let counts = check(&[], &either, Several::Stop).unwrap();
    assert_eq!(
        (counts.matched, counts.several, counts.unmatched),
        (1, 2, 1)
    );

    // Of several, the one with the smallest of a formula.
    let apart = "abs(this.timestamp - other.timestamp)";
    let smallest = |of: &str| Several::Smallest { of: of.into() };
    let counts = check(&[], &either, smallest(apart)).unwrap();
    assert_eq!((counts.matched, counts.several, counts.shared), (3, 0, 0));
    assert_eq!(counts.measure.as_deref(), Some(apart));
    let minutes = |minutes: i64| Some(Value::Duration(minutes * 60_000));
    let found: Vec<_> = counts.pairs.iter().map(|pair| pair.apart.clone()).collect();
    assert_eq!(found, [minutes(471), minutes(20), minutes(11)]);
    // One that does not decide is told of.
    let counts = check(&[], &either, smallest("other.home * 1")).unwrap();
    assert_eq!(counts.several, 2);

    // With a pair, both must hold; nearest is of the rows the formula
    // leaves, so a nearer visit it refuses is passed over.
    let mut nearest = pair("timestamp", LinkRule::Nearest, "timestamp");
    let wood = format!("{ids} & other.stove == 'wood'");
    let counts = check(&[nearest.clone()], &wood, Several::Stop).unwrap();
    assert_eq!((counts.matched, counts.shared), (4, 2));
    nearest.within = Some(3_600_000.0);
    let counts = check(&[nearest], &wood, Several::Stop).unwrap();
    assert_eq!((counts.matched, counts.unmatched), (1, 3));

    // The other way round, the same rows match.
    let forth = rule(&[], Some(&either), Several::Summarise);
    let back = ProjectLink {
        several: Several::Summarise,
        ..forth.reversed()
    };
    let counts = rule_matches(&visits, &monitors, &back).unwrap();
    assert_eq!((counts.matched, counts.unmatched), (3, 1));

    // In a view, as a step that is written out and read again.
    let mut step_of = link(
        "visits.swb",
        Vec::new(),
        vec![bring("stove", ColumnKind::Text)],
    );
    step_of.condition = Some(either.clone());
    step_of.several = smallest(apart);
    let text = serde_json::to_string(&step(&step_of)).unwrap();
    let read: TableEdit = serde_json::from_str(&text).unwrap();
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(read).unwrap();
    history
        .push(TableEdit::Columns {
            fields: Some(vec!["pm".into(), "their_stove".into()]),
        })
        .unwrap();
    let base = open(&monitors);
    let rows = base.rows(&history);
    let stoves: Vec<_> = rows.iter().map(|row| row[1].clone()).collect();
    assert_eq!(
        stoves,
        [
            text_of("lpg"),
            text_of("wood"),
            text_of("lpg"),
            Value::Missing
        ]
    );

    // What is wrong with a formula is said.
    for (formula, message) in [
        ("this.hhid == other.home", "The formula to match by"),
        ("this.hhid == other.house", "house"),
        ("this.house == other.home", "house"),
        ("hhid == home", "The formula"),
    ] {
        let error = format!("{:#}", check(&[], formula, Several::Stop).err().unwrap());
        assert!(error.contains(message), "{formula}: {error}");
    }
}

fn text_of(value: &str) -> Value {
    Value::Text(value.into())
}

fn only(field: &str, condition: Condition) -> TableEdit {
    TableEdit::AddFilter {
        filter: OwnedFilter {
            field: field.into(),
            condition,
        },
    }
}

fn window(target: &str, column: &str, operation: WindowOperation) -> TableEdit {
    TableEdit::ColumnValues {
        edit: ColumnEdit::Window {
            target: target.into(),
            column: column.into(),
            operation,
            time: "timestamp".into(),
            span_ms: 0,
            centred: false,
            readings: 1,
        },
    }
}

/// The visits, a row once for each of the household's stoves.
fn stoves_of_visits(folder: &Path) -> (Open, DatasetLink) {
    let (_, visits) = trial(folder);
    dataset(
        &folder.join("stoves.swb"),
        "home,fuel,power\nH2,wood,3\nH1,gas,1\nH9,coal,9\nH1,wood,2\n",
        None,
    );
    let mut rule = link(
        "stoves.swb",
        vec![pair("home", LinkRule::Equal, "home")],
        vec![
            bring("fuel", ColumnKind::Text),
            bring("power", ColumnKind::Number),
        ],
    );
    rule.several = Several::Repeat;
    (open(&visits), rule)
}

/// A row that matches several is there once for each, next to each other and
/// in the other dataset's order, and it is said how many rows that makes.
#[test]
fn a_row_can_be_repeated_for_each_match() {
    let temp = tempfile::tempdir().unwrap();
    let (visits, rule) = stoves_of_visits(temp.path());
    let history = linked(&rule, &["home", "visit"]);
    let all = [
        [text("H1"), number(1.0), text("gas"), number(1.0)],
        [text("H1"), number(1.0), text("wood"), number(2.0)],
        [text("H2"), number(1.0), text("wood"), number(3.0)],
        [text("H1"), number(2.0), text("gas"), number(1.0)],
        [text("H1"), number(2.0), text("wood"), number(2.0)],
        [text("H3"), number(1.0), Value::Missing, Value::Missing],
    ];
    assert_eq!(visits.rows(&history), all);
    let index = visits.index(&history).unwrap();
    let counts = &index.links()[0];
    assert_eq!(
        (counts.rows, counts.matched, counts.unmatched, counts.made),
        (4, 3, 1, 6)
    );
    assert_eq!((counts.repeated, counts.shared, counts.unused), (2, 2, 1));
    assert_eq!(
        counts.repeated_in_words().unwrap(),
        "2 match several and are repeated: 4 rows become 6"
    );
    // Any part of it reads the same as the whole.
    for start in 0..all.len() {
        for end in start..=all.len() {
            let rows = index.read(&visits.document.workspace, &visits.revision, start..end);
            assert_eq!(rows.unwrap(), all[start..end], "{start}..{end}");
        }
    }
    // The rows are as many whichever columns are shown.
    let mut hidden = history.clone();
    hidden
        .push(TableEdit::Columns {
            fields: Some(vec!["visit".into()]),
        })
        .unwrap();
    assert_eq!(visits.rows(&hidden).len(), 6);

    // Each of the other's rows only once: here two are used twice.
    let mut once = rule.clone();
    once.once = true;
    let error = visits.index(&linked(&once, &["home"])).err().unwrap();
    assert!(error.downcast_ref::<SeveralMatches>().is_some(), "{error}");

    // It is saved, and said to the user before applying it.
    let saved = serde_json::to_string(&step(&rule)).unwrap();
    assert!(saved.contains(r#""several":"repeat""#), "{saved}");
    assert_eq!(
        serde_json::from_str::<TableEdit>(&saved).unwrap(),
        step(&rule)
    );
    assert_eq!(
        several_in_words(&step(&rule)).unwrap(),
        "It repeats a row that matches several, once for each: the table gets longer."
    );
}

/// Steps before the link are worked out on the rows as they were, and steps
/// after it on the longer table.
#[test]
fn steps_before_and_after_a_repeated_row_apply() {
    let temp = tempfile::tempdir().unwrap();
    let (visits, rule) = stoves_of_visits(temp.path());
    // The visits in time order: H1 60, H2 70, H1 62, H3 80.
    let mut history = TableHistory::new(TableLayout::Full);
    for edit in [
        window("before", "weight", WindowOperation::Previous),
        only("weight", Condition::Ne(number(70.0))),
        step(&rule),
        window("after", "weight", WindowOperation::Previous),
        calculated("double", "their_power * 2 + visit", ColumnKind::Number),
    ] {
        history.push(edit).unwrap();
    }
    let shown = |history: &TableHistory| {
        let mut history = history.clone();
        let fields = ["weight", "their_fuel", "before", "after", "double"];
        history
            .push(TableEdit::Columns {
                fields: Some(fields.map(str::to_owned).to_vec()),
            })
            .unwrap();
        history
    };
    let blank = || Value::Missing;
    let mut rows = vec![
        [number(60.0), text("gas"), blank(), blank(), number(3.0)],
        [
            number(60.0),
            text("wood"),
            blank(),
            number(60.0),
            number(5.0),
        ],
        [
            number(62.0),
            text("gas"),
            number(70.0),
            number(60.0),
            number(4.0),
        ],
        [
            number(62.0),
            text("wood"),
            number(70.0),
            number(62.0),
            number(6.0),
        ],
        [number(80.0), blank(), number(62.0), number(62.0), blank()],
    ];
    assert_eq!(visits.rows(&shown(&history)), rows);

    // A second link repeats the repeated rows, and keeps the first one's.
    let mut twice = rule.clone();
    for column in &mut twice.columns {
        column.name = format!("again_{}", column.column);
    }
    let mut second = history.clone();
    second.push(step(&twice)).unwrap();
    second
        .push(TableEdit::Columns {
            fields: Some(
                ["before", "after", "their_fuel", "again_fuel"]
                    .map(str::to_owned)
                    .to_vec(),
            ),
        })
        .unwrap();
    let read = visits.rows(&second);
    assert_eq!(read.len(), 9);
    assert_eq!(read[3], [blank(), number(60.0), text("wood"), text("wood")]);
    assert_eq!(
        read[6],
        [number(70.0), number(62.0), text("wood"), text("gas")]
    );
    let made: Vec<_> = visits
        .index(&second)
        .unwrap()
        .links()
        .iter()
        .map(|counts| (counts.rows, counts.made))
        .collect();
    assert_eq!(made, [(3, 5), (5, 9)]);

    // A filter after it takes single copies; a sort keeps the rest in order.
    let mut wood = history.clone();
    wood.push(only("their_fuel", Condition::Eq(text("wood"))))
        .unwrap();
    assert_eq!(
        visits.rows(&shown(&wood)),
        [rows[1].clone(), rows[3].clone()]
    );
    let index = visits.index(&wood).unwrap();
    let values = index
        .set_variable(&visits.document.workspace, &visits.revision, "double")
        .unwrap();
    assert_eq!(
        values.into_iter().collect::<Vec<_>>(),
        [5.0, 6.0].map(number)
    );
    let mut sorted = shown(&history);
    sorted
        .push(TableEdit::Sort {
            by: Some(Sort {
                field: "weight".into(),
                descending: true,
            }),
        })
        .unwrap();
    rows.sort_by(|a, b| b[0].cmp(&a[0]));
    assert_eq!(visits.rows(&sorted), rows);

    // An aggregation takes each copy.
    let mut means = history.clone();
    means.push(by("their_fuel", "weight")).unwrap();
    assert_eq!(
        visits.rows(&means),
        [
            [blank(), number(80.0)],
            [text("gas"), number(61.0)],
            [text("wood"), number(61.0)],
        ]
    );

    // So does an export.
    let file = temp.path().join("table.csv");
    visits
        .index(&shown(&wood))
        .unwrap()
        .export_csv(&visits.document.workspace, &visits.revision, &file)
        .unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    assert_eq!(written.lines().count(), 3, "{written}");
}

/// After an aggregation too, and never into more rows than can be handled.
#[test]
fn an_aggregations_rows_can_be_repeated() {
    let temp = tempfile::tempdir().unwrap();
    let (visits, rule) = stoves_of_visits(temp.path());
    let mut means = TableHistory::new(TableLayout::Full);
    means.push(by_household("weight")).unwrap();
    means.push(step(&rule)).unwrap();
    means
        .push(only("their_power", Condition::Ne(number(1.0))))
        .unwrap();
    assert_eq!(
        visits.rows(&means),
        [
            [text("H1"), number(61.0), text("wood"), number(2.0)],
            [text("H2"), number(70.0), text("wood"), number(3.0)],
        ]
    );
    let counts = visits.index(&means).unwrap().links()[0].clone();
    assert_eq!((counts.rows, counts.made), (3, 4));

    let same = |header: &str| header.to_owned() + &"H1,1\n".repeat(5_000);
    let here = dataset(&temp.path().join("here.swb"), &same("home,a\n"), None);
    dataset(&temp.path().join("there.swb"), &same("home,b\n"), None);
    let mut rule = link(
        "there.swb",
        vec![pair("home", LinkRule::Equal, "home")],
        vec![bring("b", ColumnKind::Number)],
    );
    rule.several = Several::Repeat;
    let error = open(&here).index(&linked(&rule, &["home"])).err().unwrap();
    assert!(
        format!("{error:#}").contains("would make more than 20000000"),
        "{error:#}"
    );
}

fn truth(expression: &str) -> [TableEdit; 2] {
    [
        calculated("kept", expression, ColumnKind::Boolean),
        only("kept", Condition::Eq(Value::Bool(true))),
    ]
}

fn history(edits: impl IntoIterator<Item = TableEdit>, shown: &[&str]) -> TableHistory {
    let mut history = TableHistory::new(TableLayout::Full);
    let shown = (!shown.is_empty()).then(|| TableEdit::Columns {
        fields: Some(shown.iter().map(|name| name.to_string()).collect()),
    });
    for edit in edits.into_iter().chain(shown) {
        history.push(edit).unwrap();
    }
    history
}

/// The examples of help/linking-examples.md that link a dataset to itself.
#[test]
fn a_dataset_links_to_itself() {
    let temp = tempfile::tempdir().unwrap();
    let visits = dataset(
        &temp.path().join("visits.swb"),
        "timestamp,hhid,round,weight\n\
         2026-01-05 08:00:00,H1,1,60\n\
         2026-02-05 08:00:00,H1,2,63\n\
         2026-03-05 08:00:00,H1,3,61\n",
        None,
    );
    let mut before = link(
        "visits.swb",
        vec![pair("hhid", LinkRule::Equal, "hhid")],
        vec![bring("weight", ColumnKind::Number)],
    );
    let weights = |link: &DatasetLink| -> Vec<Value> {
        let rows = open(&visits).rows(&linked(link, &[]));
        rows.into_iter().map(|mut row| row.remove(0)).collect()
    };
    before.condition = Some("other.timestamp < this.timestamp".into());
    before.several = Several::Last {
        by: "timestamp".into(),
    };
    assert_eq!(
        weights(&before),
        [Value::Missing, number(60.0), number(63.0)]
    );
    before.condition = Some("other.round == 1 & other.timestamp <= this.timestamp".into());
    assert_eq!(weights(&before), [60.0, 60.0, 60.0].map(number));

    // A repeated visit in place of the original.
    let readings = dataset(
        &temp.path().join("readings.swb"),
        "hhid,remonitoring,pm\nH1,,100\nH2,,200\nH2,,210\nH2,yes,150\nH2,yes,160\n",
        None,
    );
    let mut again = truth("~is_missing(remonitoring)").to_vec();
    again.push(by("hhid", "pm"));
    save_in(&readings, "Again", history(again, &[]));
    let mut rule = link(
        "readings.swb",
        vec![pair("hhid", LinkRule::Equal, "hhid")],
        vec![bring("pm_mean", ColumnKind::Number)],
    );
    rule.view = Some("Again".into());
    let kept = truth("is_missing(their_pm_mean) | ~is_missing(remonitoring)");
    assert_eq!(
        open(&readings).rows(&history(
            [step(&rule)].into_iter().chain(kept),
            &["hhid", "pm"]
        )),
        [
            [text("H1"), number(100.0)],
            [text("H2"), number(150.0)],
            [text("H2"), number(160.0)],
        ]
    );
}

/// Others of its examples: sessions, stations, and one link after another.
#[test]
fn the_helps_examples_work() {
    let temp = tempfile::tempdir().unwrap();
    let file = |name: &str, csv: &str| dataset(&temp.path().join(name), csv, None);
    let hhid = || pair("hhid", LinkRule::Equal, "hhid");
    let sessions = file(
        "sessions.swb",
        "timestamp,hhid,finished,fuel\n\
         2026-01-05 07:00:00,H1,2026-01-05 08:00:00,wood\n\
         2026-01-05 18:00:00,H1,2026-01-05 19:00:00,LPG\n",
    );
    let readings = file(
        "readings.swb",
        "timestamp,hhid,pm\n\
         2026-01-05 06:50:00,H1,20\n\
         2026-01-05 07:20:00,H1,300\n\
         2026-01-05 07:50:00,H1,200\n\
         2026-01-05 18:30:00,H1,45\n",
    );
    let cast = || TableEdit::ColumnValues {
        edit: ColumnEdit::Cast {
            target: "finished".into(),
            to: ColumnCast::Datetime,
        },
    };
    save_in(&sessions, "Sessions", history([cast()], &[]));
    let mut during = link(
        "sessions.swb",
        vec![
            hhid(),
            pair("timestamp", LinkRule::AtOrBefore, "timestamp"),
            pair("finished", LinkRule::AtOrAfter, "timestamp"),
        ],
        vec![bring("fuel", ColumnKind::Text)],
    );
    during.view = Some("Sessions".into());
    assert_eq!(
        open(&readings).rows(&linked(&during, &["pm"])),
        [
            [number(20.0), Value::Missing],
            [number(300.0), text("wood")],
            [number(200.0), text("wood")],
            [number(45.0), text("LPG")],
        ]
    );
    let mut mean = link(
        "readings.swb",
        vec![hhid()],
        vec![bring("pm", ColumnKind::Number)],
    );
    mean.several = Several::Summarise;
    mean.columns[0].summary = Some(LinkSummary::Mean);
    for (condition, means) in [
        (
            "other.timestamp >= this.timestamp & other.timestamp <= this.finished",
            [number(250.0), number(45.0)],
        ),
        (
            "other.timestamp >= this.timestamp - minutes(30) & other.timestamp < this.timestamp",
            [number(20.0), Value::Missing],
        ),
    ] {
        mean.condition = Some(condition.into());
        let rows = open(&sessions).rows(&history([cast(), step(&mean)], &["their_pm"]));
        assert_eq!(rows, means.map(|mean| [mean]), "{condition}");
    }

    let homes = file(
        "homes.swb",
        "hhid,lat,lon\nH1,0.51,35.21\nH2,0.59,35.38\nH3,5.0,40.0\n",
    );
    file(
        "stations.swb",
        "station,lat,lon\nS1,0.50,35.20\nS2,0.60,35.40\n",
    );
    file("sites.swb", "site,price\nS1,5\nS2,8\n");
    let mut nearest = link(
        "stations.swb",
        vec![],
        vec![bring("station", ColumnKind::Text)],
    );
    nearest.condition =
        Some("abs(this.lat - other.lat) < 0.5 & abs(this.lon - other.lon) < 0.5".into());
    nearest.several = Several::Smallest {
        of: "(this.lat - other.lat)**2 + (this.lon - other.lon)**2".into(),
    };
    let price = link(
        "sites.swb",
        vec![pair("site", LinkRule::Equal, "their_station")],
        vec![bring("price", ColumnKind::Number)],
    );
    assert_eq!(
        open(&homes).rows(&history(
            [step(&nearest), step(&price)],
            &["their_station", "their_price"]
        )),
        [
            [text("S1"), number(5.0)],
            [text("S2"), number(8.0)],
            [Value::Missing, Value::Missing],
        ]
    );
}

fn placed(folder: &Path, from: &str, to: &str, link: DatasetLink) -> PlacedLink {
    PlacedLink {
        from: folder.join(format!("{from}.swb")),
        to: folder.join(format!("{to}.swb")),
        rule: ProjectLink {
            from: from.into(),
            to: to.into(),
            view: link.view,
            pairs: link.pairs,
            condition: link.condition,
            several: link.several,
            once: link.once,
        },
    }
}

fn labels(together: &Together) -> Vec<&str> {
    let shapes = together.shapes.iter();
    shapes
        .map(|shape| shape.as_ref().unwrap().label())
        .collect()
}

/// Which ends of a link have many is told from the data, and so is which of
/// several links between two datasets says the most.
#[test]
fn links_between_two_datasets_are_told_apart() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let file = |name: &str, csv: &str| dataset(&folder.join(name), csv, None);
    // H1 has a reading in February, when nobody visited, and H9 no visit.
    file(
        "monitors.swb",
        "timestamp,hhid,site,pm\n\
         2026-01-05 09:10:00,H1,1,40\n\
         2026-02-05 09:10:00,H1,1,50\n\
         2026-03-02 14:05:00,H1,1,100\n\
         2026-01-06 08:30:00,H2,1,210\n\
         2026-01-07 08:30:00,H9,1,90\n",
    );
    file(
        "visits.swb",
        "timestamp,hhid,site,seen,again\n\
         2026-01-05 08:52:00,H1,1,Ada,Ben\n\
         2026-03-02 14:20:00,H1,1,Ben,Ada\n\
         2026-01-06 08:41:00,H2,1,Ada,Ben\n\
         2026-01-20 08:41:00,H3,1,Ben,Ada\n",
    );
    file("homes.swb", "hhid,members\nH1,4\nH2,3\nH3,6\n");
    file("staff.swb", "name\nAda\nBen\n");
    let hhid = || pair("hhid", LinkRule::Equal, "hhid");
    let nearest = || LinkPair {
        within: Some(6.0 * 3_600_000.0),
        ..pair("timestamp", LinkRule::Nearest, "timestamp")
    };
    let between = |from: &str, to: &str, pairs: Vec<LinkPair>| {
        placed(folder, from, to, link("", pairs, Vec::new()))
    };

    // By household it is many to many; by visit, one to one.
    let household = between("monitors", "visits", vec![hhid()]);
    let visit = between("monitors", "visits", vec![hhid(), nearest()]);
    let all = together(&[household.clone(), visit.clone()]).unwrap();
    assert_eq!(labels(&all), ["many to many", "one to one"]);
    let shape = all.shapes[0].as_ref().unwrap();
    assert_eq!((shape.rows, shape.matched), ([5, 4], [4, 3]));
    assert_eq!(shape.matches, 7);
    // Every visit's match is one of its household, and not the reverse. The
    // reading of February matches by household alone.
    assert_eq!(all.precise, Some(1));
    assert_eq!(all.left_out, [Some([0, 0]), Some([1, 0])]);
    assert!(all.is_current());

    // The same from the other side, and with a looser link yet.
    let mut turned = visit.clone();
    std::mem::swap(&mut turned.from, &mut turned.to);
    turned.rule = turned.rule.reversed();
    let site = between(
        "monitors",
        "visits",
        vec![pair("site", LinkRule::Equal, "site")],
    );
    let all = together(&[site, turned, household.clone()]).unwrap();
    assert_eq!(labels(&all), ["many to many", "one to one", "many to many"]);
    assert_eq!(all.precise, Some(1));
    assert_eq!(all.left_out[1], Some([2, 1]));

    // Many to one, and one to many from the other side.
    let home = between("monitors", "homes", vec![hhid()]);
    let mut back = home.clone();
    std::mem::swap(&mut back.from, &mut back.to);
    back.rule = back.rule.reversed();
    let all = together(&[home, back]).unwrap();
    assert_eq!(labels(&all), ["many to one", "one to many"]);
    // They make the same matches, so the first will do.
    assert_eq!(all.precise, Some(0));

    // Two that are about different things: neither says all the other does.
    let seen = between(
        "visits",
        "staff",
        vec![pair("name", LinkRule::Equal, "seen")],
    );
    let again = between(
        "visits",
        "staff",
        vec![pair("name", LinkRule::Equal, "again")],
    );
    let all = together(&[seen, again]).unwrap();
    assert_eq!(labels(&all), ["many to one", "many to one"]);
    assert_eq!(all.precise, None);

    // One that takes the last of several has one match for each row, and is
    // told from a link that can't be worked out and one without matches.
    let mut last = household.clone();
    last.rule.several = Several::Last {
        by: "timestamp".into(),
    };
    let gone = between(
        "monitors",
        "visits",
        vec![pair("gone", LinkRule::Equal, "hhid")],
    );
    let none = between(
        "monitors",
        "visits",
        vec![pair("seen", LinkRule::Equal, "hhid")],
    );
    let all = together(&[last, gone, none]).unwrap();
    assert_eq!(all.shapes[0].as_ref().unwrap().label(), "many to one");
    assert!(all.shapes[1].as_ref().unwrap_err().contains("gone"));
    assert_eq!(all.shapes[2].as_ref().unwrap().label(), "no matches");
    assert_eq!(all.precise, Some(0));

    // Rows of a view are not those of the whole table.
    let mut homes = TableHistory::new(TableLayout::Full);
    homes.push(by("hhid", "members")).unwrap();
    save_in(&folder.join("homes.swb"), "Each", homes);
    let whole = between("monitors", "homes", vec![hhid()]);
    let mut view = whole.clone();
    view.rule.view = Some("Each".into());
    let all = together(&[whole, view]).unwrap();
    assert_eq!(labels(&all), ["many to one", "many to one"]);
    assert_eq!((all.precise, &all.left_out[0]), (None, &None));
}

/// The map's counts are those that checking the link gives.
#[test]
fn the_shape_of_a_link_agrees_with_its_check() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let mut here = "timestamp,h,v\n".to_owned();
    let mut there = "timestamp,h,w\n".to_owned();
    for at in 0..700_i64 {
        let time = |minutes: i64| {
            format!(
                "2026-01-{:02} {:02}:{:02}:00",
                1 + minutes / 1440,
                minutes / 60 % 24,
                minutes % 60
            )
        };
        here += &format!("{},{},{}\n", time(at * 53), at * 7 % 61, at % 13);
        there += &format!("{},{},{}\n", time(at * 41), at * 5 % 71, at % 11);
    }
    dataset(&folder.join("here.swb"), &here, None);
    dataset(&folder.join("there.swb"), &there, None);
    let equal = || pair("h", LinkRule::Equal, "h");
    let before = LinkPair {
        within: Some(50.0 * 3_600_000.0),
        ..pair("timestamp", LinkRule::AtOrBefore, "timestamp")
    };
    for (pairs, condition) in [
        (vec![equal()], None),
        (vec![before.clone()], None),
        (vec![equal(), before], None),
        (vec![equal()], Some("other.w > this.v")),
    ] {
        let mut link = link("", pairs, Vec::new());
        link.condition = condition.map(str::to_owned);
        link.several = Several::Repeat;
        let link = placed(folder, "here", "there", link);
        let counts = rule_matches(&link.from, &link.to, &link.rule).unwrap();
        let shape = together(&[link]).unwrap().shapes[0].clone().unwrap();
        assert_eq!(
            (shape.rows[0], shape.matched[0], shape.matches),
            (counts.rows, counts.matched, counts.made - counts.unmatched)
        );
        assert_eq!(
            (shape.rows[1], shape.rows[1] - shape.matched[1]),
            (counts.other_rows, counts.unused)
        );
        assert_eq!(shape.many, [counts.shared > 0, counts.repeated > 0]);
        assert!(counts.repeated > 0);
    }
}

fn way(link: &PlacedLink, forward: bool) -> Hop {
    Hop {
        link: link.clone(),
        forward,
    }
}

fn restriction(file: &Path, filters: &[(&str, Condition)], way: Vec<Hop>) -> Restriction {
    Restriction {
        file: file.to_owned(),
        filters: filters
            .iter()
            .map(|(field, condition)| OwnedFilter {
                field: (*field).into(),
                condition: condition.clone(),
            })
            .collect(),
        way,
    }
}

/// A filter on one dataset keeps the rows of another that match a row it
/// keeps, through one link or several, and views start from those alone.
#[test]
fn filters_pass_through_links() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path();
    let file = |name: &str, csv: &str| dataset(&folder.join(name), csv, None);
    // H3 was never visited.
    let monitors = file(
        "monitors.swb",
        "timestamp,hhid,pm\n\
         2026-01-05 09:10:00,H1,40\n\
         2026-03-02 14:05:00,H1,100\n\
         2026-01-06 08:30:00,H2,210\n\
         2026-01-07 08:30:00,H3,90\n",
    );
    let visits = file(
        "visits.swb",
        "timestamp,hhid,fuel,round\n\
         2026-01-05 08:52:00,H1,LPG,1\n\
         2026-03-02 14:20:00,H1,Wood,2\n\
         2026-01-06 08:41:00,H2,Wood,1\n",
    );
    let homes = file("homes.swb", "hhid,village\nH1,V1\nH2,V2\nH3,V1\n");
    let hhid = || pair("hhid", LinkRule::Equal, "hhid");
    let nearest = LinkPair {
        within: Some(6.0 * 3_600_000.0),
        ..pair("timestamp", LinkRule::Nearest, "timestamp")
    };
    let between = |from: &str, to: &str, pairs: Vec<LinkPair>| {
        placed(folder, from, to, link("", pairs, Vec::new()))
    };
    let household = between("monitors", "visits", vec![hhid()]);
    let visit = between("monitors", "visits", vec![hhid(), nearest]);
    let home = between("visits", "homes", vec![hhid()]);
    let wood = ("fuel", Condition::Eq(text("Wood")));

    let kept = |file: &Path, by: &[Restriction], keep_unmatched: bool| -> (Vec<Value>, Shared) {
        let shared = shared(file, by, keep_unmatched).unwrap();
        let mut history = TableHistory::new(TableLayout::Full);
        history.keep_rows(shared.kept.clone());
        let column = if file.ends_with("homes.swb") {
            "hhid"
        } else if file.ends_with("visits.swb") {
            "round"
        } else {
            "pm"
        };
        history
            .push(TableEdit::Columns {
                fields: Some(vec![column.into()]),
            })
            .unwrap();
        let rows = open(file).rows(&history);
        assert_eq!(rows.len(), shared.shown);
        (rows.into_iter().flatten().collect(), shared)
    };

    // By household, wood keeps both readings of H1; by visit, only the one
    // taken with wood. H3 matches no visit at all.
    let by = |link: &PlacedLink| {
        [restriction(
            &visits,
            std::slice::from_ref(&wood),
            vec![way(link, false)],
        )]
    };
    let (rows, shared_rows) = kept(&monitors, &by(&household), false);
    assert_eq!(rows, [40.0, 210.0, 100.0].map(number));
    assert_eq!(
        (
            shared_rows.rows,
            shared_rows.shown,
            shared_rows.without_match
        ),
        (4, 3, 1)
    );
    assert!(shared_rows.is_current());
    let (rows, _) = kept(&monitors, &by(&visit), false);
    assert_eq!(rows, [210.0, 100.0].map(number));
    let (rows, shared_rows) = kept(&monitors, &by(&visit), true);
    assert_eq!(rows, [210.0, 90.0, 100.0].map(number));
    assert_eq!(shared_rows.without_match, 0);

    // Filters on one dataset count together: a visit both with wood and of
    // round 1 is H2's alone, though H1 had each once.
    let both = [wood.clone(), ("round", Condition::Eq(number(1.0)))];
    let (rows, _) = kept(
        &monitors,
        &[restriction(&visits, &both, vec![way(&household, false)])],
        false,
    );
    assert_eq!(rows, [number(210.0)]);

    // The other way round, and on the dataset itself as well.
    let high = ("pm", Condition::Gt(number(50.0)));
    let (rows, _) = kept(
        &visits,
        &[
            restriction(
                &monitors,
                std::slice::from_ref(&high),
                vec![way(&visit, true)],
            ),
            restriction(&visits, &[("round", Condition::Eq(number(2.0)))], vec![]),
        ],
        false,
    );
    assert_eq!(rows, [number(2.0)]);

    // Through the visits to the homes, and back.
    let to_homes = vec![way(&visit, true), way(&home, true)];
    let (rows, _) = kept(&homes, &[restriction(&monitors, &[high], to_homes)], false);
    assert_eq!(rows, [text("H1"), text("H2")]);
    let village = ("village", Condition::Eq(text("V1")));
    let to_monitors = vec![way(&home, false), way(&visit, false)];
    let (rows, shared_rows) = kept(
        &monitors,
        &[restriction(&homes, &[village], to_monitors)],
        false,
    );
    assert_eq!(rows, [40.0, 100.0].map(number));
    assert_eq!(shared_rows.without_match, 1);

    // A link to a saved view, whose rows are others, passes none.
    let mut view = household.clone();
    view.rule.view = Some("Any".into());
    let error = shared(&monitors, &by(&view), false).unwrap_err();
    assert!(format!("{error:#}").contains("saved view"), "{error:#}");
    let error = shared(
        &monitors,
        &[restriction(
            &visits,
            &[("gone", Condition::IsMissing)],
            vec![way(&visit, false)],
        )],
        false,
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("gone"), "{error:#}");
}

/// Whatever a view does, it works out each row's values from the whole
/// dataset, and counts, sorts and averages only the rows kept.
#[test]
fn every_view_starts_from_the_rows_kept() {
    let temp = tempfile::tempdir().unwrap();
    let (visits, stoves) = stoves_of_visits(temp.path());
    let file = temp.path().join("visits.swb");
    // All but the second visit: weights 60, 62 and 80 of 60, 70, 62, 80.
    let by = [restriction(
        &file,
        &[("weight", Condition::Ne(number(70.0)))],
        vec![],
    )];
    let kept = shared(&file, &by, false).unwrap().kept;
    let rows = |edits: Vec<TableEdit>, shown: &[&str]| {
        let mut all = history(edits.clone(), shown);
        all.keep_rows(kept.clone());
        let read = visits.rows(&all);
        // A filter put last would keep the same rows, unless they are gone.
        if !edits
            .iter()
            .any(|edit| matches!(edit, TableEdit::Aggregate { .. }))
        {
            let mut filtered = edits;
            filtered.push(only("weight", Condition::Ne(number(70.0))));
            assert_eq!(visits.rows(&history(filtered, shown)), read);
        }
        let index = visits.index(&all).unwrap();
        assert_eq!(index.row_count(), read.len());
        read
    };
    let sort = |field: &str| TableEdit::Sort {
        by: Some(Sort {
            field: field.into(),
            descending: true,
        }),
    };
    let weights = |all: Vec<Vec<Value>>| all.into_iter().map(|row| row[0].clone());
    let plain = rows(vec![], &["weight"]);
    assert_eq!(
        weights(plain).collect::<Vec<_>>(),
        [60.0, 62.0, 80.0].map(number)
    );
    let sorted = rows(vec![sort("weight")], &["weight"]);
    assert_eq!(
        weights(sorted).collect::<Vec<_>>(),
        [80.0, 62.0, 60.0].map(number)
    );
    // The reading before 62 is still the 70 that is not shown.
    let before = window("before", "weight", WindowOperation::Previous);
    assert_eq!(
        rows(vec![before.clone(), sort("before")], &["weight", "before"]),
        [
            [number(62.0), number(70.0)],
            [number(80.0), number(62.0)],
            [number(60.0), Value::Missing],
        ]
    );
    // Repeated rows go together.
    assert_eq!(
        rows(vec![step(&stoves)], &["weight", "their_fuel"]),
        [
            [number(60.0), text("gas")],
            [number(60.0), text("wood")],
            [number(62.0), text("gas")],
            [number(62.0), text("wood")],
            [number(80.0), Value::Missing],
        ]
    );
    // Averages are of the rows kept, with and without steps before them.
    for edits in [vec![], vec![before]] {
        let mut edits = edits;
        edits.push(by_household("weight"));
        assert_eq!(
            rows(edits, &[]),
            [[text("H1"), number(61.0)], [text("H3"), number(80.0)]]
        );
    }

    // So do plots.
    let mut plot = sensor_workbench::plot_view::PlotSettings::default();
    plot.general.x = vec!["timestamp".into()];
    plot.general.y = vec!["weight".into()];
    let points = |table: &TableHistory| {
        let lines = sensor_workbench::line_plot::prepare_plot(
            &visits.document.workspace,
            &visits.revision,
            &table.settings().unwrap(),
            &plot,
        );
        let mut values: Vec<_> = lines
            .unwrap()
            .iter()
            .flat_map(|line| line.paths().iter().flatten())
            .filter_map(|point| point.1)
            .collect();
        values.sort_by(f64::total_cmp);
        values
    };
    let mut plotted = history(vec![], &[]);
    assert_eq!(points(&plotted), [60.0, 62.0, 70.0, 80.0]);
    plotted.keep_rows(kept.clone());
    assert_eq!(points(&plotted), [60.0, 62.0, 80.0]);

    // It is no part of the view's steps.
    let mut all = history(vec![], &["weight"]);
    let saved = serde_json::to_string(&all).unwrap();
    all.keep_rows(kept);
    assert_eq!(serde_json::to_string(&all).unwrap(), saved);
}

/// Villages, their households, and monitors in these: H1 has two.
fn villages(folder: &Path) -> [PathBuf; 3] {
    [
        dataset(
            &folder.join("villages.swb"),
            "village,district,people\nV1,North,90\nV2,South,50\nV3,South,70\n",
            None,
        ),
        dataset(
            &folder.join("homes.swb"),
            "home,village,fuel\nH1,V1,wood\nH2,V1,gas\nH3,V2,gas\nH4,V9,gas\n",
            None,
        ),
        dataset(
            &folder.join("monitors.swb"),
            "monitor,home,room,pm\nM1,H1,kitchen,10\nM2,H1,porch,100\nM3,H2,kitchen,70\n\
             M4,H3,kitchen,5\n",
            None,
        ),
    ]
}

fn matched(from: &Path, to: &Path, pairs: &[(&str, &str)]) -> PlacedLink {
    let pairs: Vec<_> = pairs
        .iter()
        .map(|(column, other)| pair(other, LinkRule::Equal, column))
        .collect();
    PlacedLink {
        from: from.to_owned(),
        to: to.to_owned(),
        rule: rule(&pairs, None, Several::Stop),
    }
}

/// `column` from the end of `way`, for a view of `view`.
fn brought(view: &Open, way: &[Hop], column: LinkColumn, several: Several) -> DatasetLink {
    let workspace = &view.document.workspace;
    along(way, vec![column], several, |file| {
        reference(workspace, file)
    })
    .unwrap()
}

fn summary(column: &str, kind: ColumnKind, summary: LinkSummary) -> LinkColumn {
    LinkColumn {
        summary: Some(summary),
        ..bring(column, kind)
    }
}

#[test]
fn columns_come_through_other_datasets() {
    let temp = tempfile::tempdir().unwrap();
    let [villages, homes, monitors] = villages(temp.path());
    let in_village = matched(&homes, &villages, &[("village", "village")]);
    let in_home = matched(&monitors, &homes, &[("home", "home")]);
    let (villages, monitors) = (open(&villages), open(&monitors));

    // From many to one, twice: each monitor's district.
    let there = [way(&in_home, true), way(&in_village, true)];
    let district = bring("district", ColumnKind::Text);
    let link = brought(&monitors, &there, district, Several::Stop);
    assert_eq!(link.inputs(), ["home"]);
    let history = history([step(&link)], &["monitor", "their_district"]);
    assert_eq!(
        monitors.rows(&history),
        [
            [text("M1"), text("North")],
            [text("M2"), text("North")],
            [text("M3"), text("North")],
            [text("M4"), text("South")],
        ]
    );
    assert_eq!(
        history.edits()[0].label(),
        "Link their_district from villages through homes"
    );

    // Back, from one to many twice: a village's average is of its monitors,
    // not of its households' averages, which would be 62.5.
    let back = [way(&in_village, false), way(&in_home, false)];
    let mean = summary("pm", ColumnKind::Number, LinkSummary::Mean);
    let link = brought(&villages, &back, mean, Several::Summarise);
    let shown = ["village", "their_pm"];
    assert_eq!(
        villages.rows(&self::history([step(&link)], &shown)),
        [
            [text("V1"), number(60.0)],
            [text("V2"), number(5.0)],
            [text("V3"), Value::Missing],
        ]
    );
    // Without a choice, it stops, as any link does.
    let pm = bring("pm", ColumnKind::Number);
    let stops = brought(&villages, &back, pm, Several::Stop);
    let error = villages.index(&self::history([step(&stops)], &shown));
    let error = format!("{:#}", error.err().unwrap());
    assert!(error.contains("match several rows of monitors"), "{error}");

    // It is read back as it was written.
    let written = serde_json::to_string(&link).unwrap();
    assert_eq!(serde_json::from_str::<DatasetLink>(&written).unwrap(), link);
    // It follows an aggregation that keeps what it matches by.
    let averaged = self::history([by("village", "people"), step(&link)], &shown);
    assert_eq!(villages.rows(&averaged)[0], [text("V1"), number(60.0)]);
    let without = self::history([by("district", "people"), step(&link)], &[]);
    let error = format!("{:#}", villages.index(&without).err().unwrap());
    assert!(error.contains("village"), "{error}");

    // The average is only of the monitors that shared filters keep.
    let kitchens = restriction(
        &temp.path().join("monitors.swb"),
        &[("room", Condition::Eq(text("kitchen")))],
        vec![],
    );
    let kitchens = shared(&temp.path().join("monitors.swb"), &[kitchens], false).unwrap();
    let limited_to = |kept| {
        let others = [(temp.path().join("monitors.swb"), kept)];
        Kept::default().with_others(others.into_iter())
    };
    let kept = limited_to(&kitchens.kept);
    assert!(kept == limited_to(&kitchens.kept) && kept != Kept::default());
    assert!(limited_to(&Kept::default()) == Kept::default());
    let mut limited = self::history([step(&link)], &shown);
    limited.keep_rows(kept);
    assert_eq!(
        villages.rows(&limited),
        [
            [text("V1"), number(40.0)],
            [text("V2"), number(5.0)],
            [text("V3"), Value::Missing],
        ]
    );
}

#[test]
fn a_row_reached_in_several_ways_counts_once() {
    let temp = tempfile::tempdir().unwrap();
    let (homes, visits) = trial(temp.path());
    let nurses = dataset(
        &temp.path().join("nurses.swb"),
        "nurse,years,town\nAda,10,Accra\nBen,2,Tema\n",
        None,
    );
    // Ada visits H2 twice, and H1 once.
    let again = VISITS.to_owned() + "2026-01-07 09:00:00,H2,2,71,Ada\n";
    dataset(&visits, &again, None);
    let of_home = matched(&visits, &homes, &[("home", "household")]);
    let of_nurse = matched(&visits, &nurses, &[("nurse", "nurse")]);
    let homes = open(&homes);
    let there = [way(&of_home, false), way(&of_nurse, true)];
    let years = |how| {
        let column = summary("years", ColumnKind::Number, how);
        let link = brought(&homes, &there, column, Several::Summarise);
        homes.rows(&history([step(&link)], &["household", "their_years"]))
    };
    let all = [
        [text("H1"), number(12.0)],
        [text("H2"), number(10.0)],
        [text("H4"), Value::Missing],
    ];
    assert_eq!(years(LinkSummary::Sum), all);
    assert_eq!(years(LinkSummary::Count)[0][1], number(2.0));

    // Repeated for each nurse, a row gets all of a nurse's columns, however
    // many steps bring them in.
    let repeat = |column, kind| {
        let link = brought(&homes, &there, bring(column, kind), Several::Repeat);
        step(&link)
    };
    let edits = [
        repeat("town", ColumnKind::Text),
        repeat("years", ColumnKind::Number),
    ];
    let fields = ["household", "their_town", "their_years"];
    let both = [
        [text("H1"), text("Accra"), number(10.0)],
        [text("H1"), text("Tema"), number(2.0)],
        [text("H2"), text("Accra"), number(10.0)],
        [text("H4"), Value::Missing, Value::Missing],
    ];
    assert_eq!(homes.rows(&history(edits.clone(), &fields)), both);
    // Undoing the second leaves the first.
    let mut undone = history(edits, &[]);
    undone.undo();
    assert_eq!(homes.index(&undone).unwrap().row_count(), 4);

    // A rule that takes one match says nothing of the other way round.
    let mut latest = of_home.clone();
    latest.rule.several = Several::Last { by: "stove".into() };
    let turned = along(
        &[way(&latest, false)],
        vec![bring("nurse", ColumnKind::Text)],
        Several::Repeat,
        |_| Ok("visits.swb".into()),
    );
    let error = turned.unwrap_err().to_string();
    assert!(error.contains("Use Link dataset"), "{error}");
}

/// A project's view names every dataset on the way of its links, and
/// follows them when they are renamed.
#[test]
fn a_projects_view_keeps_the_way_between_datasets() {
    let temp = tempfile::tempdir().unwrap();
    let files = villages(temp.path());
    let mut project = Project::create(&temp.path().join("trial")).unwrap();
    for file in &files {
        let step = project.adding(file).unwrap();
        project.push(step).unwrap();
    }
    let [villages, homes, monitors] = &files;
    let there = [
        way(&matched(monitors, homes, &[("home", "home")]), true),
        way(&matched(homes, villages, &[("village", "village")]), true),
    ];
    let monitors = open(monitors);
    let district = bring("district", ColumnKind::Text);
    let link = brought(&monitors, &there, district, Several::Stop);
    let made = history([step(&link)], &["their_district"]);
    let workspace = &monitors.document.workspace;
    let view = project.view_of("monitors", workspace, &made).unwrap();
    let linked: Vec<_> = view.linked().into_iter().map(str::to_owned).collect();
    assert_eq!(linked, ["homes", "villages"]);
    let used = Versions::default().used(&project, &view, None, &[]);
    assert_eq!(used.len(), 3, "{used:?}");
    let name = "Districts".to_owned();
    let set = ProjectStep::SetView {
        name: name.clone(),
        view,
    };
    project.push(set).unwrap();
    let rename = ProjectStep::RenameDataset {
        name: "homes".into(),
        to: "Households".into(),
    };
    project.push(rename).unwrap();
    let view = project.view(&name).unwrap();
    assert!(view.linked().contains("Households"));
    // A dataset on the way can't be taken out while the view needs it.
    let remove = ProjectStep::RemoveDataset {
        name: "Households".into(),
    };
    assert!(project.push(remove).is_err());
    let view = project.view(&name).unwrap();
    let opened = project.open_view(view, workspace, &monitors.revision);
    assert_eq!(monitors.rows(&opened.history), monitors.rows(&made));
}
