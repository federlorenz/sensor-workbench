//! The evaluation set for assistants: its answers apply to the demo, and its
//! checks tell right replies, written any way, from wrong ones.
use sensor_workbench::assistant::eval::{self, EvalSet, Verdict};
use std::{collections::BTreeMap, path::Path};

const SET: &str = "eval/demo.toml";

fn score(replies: &BTreeMap<&str, &str>) -> anyhow::Result<BTreeMap<String, Verdict>> {
    let set = EvalSet::load(Path::new(SET))?;
    let dataset = eval::Dataset::open(&set, Path::new(SET))?;
    let outcomes = eval::score(&set, dataset.workspace(), &dataset.revision, |case| {
        replies.get(case.id.as_str()).map(|reply| reply.to_string())
    })?;
    Ok(outcomes
        .into_iter()
        .map(|outcome| (outcome.id, outcome.verdict))
        .collect())
}

#[test]
fn the_sets_own_answers_are_correct() -> anyhow::Result<()> {
    let set = EvalSet::load(Path::new(SET))?;
    assert!(set.cases.len() >= 50);
    let dataset = eval::Dataset::open(&set, Path::new(SET))?;
    let outcomes = eval::score(&set, dataset.workspace(), &dataset.revision, |case| {
        Some(case.answer.clone())
    })?;
    for outcome in &outcomes {
        assert_eq!(outcome.verdict, Verdict::Correct, "{outcome:?}");
    }
    // Every request has a prompt that ends with it.
    let prompts = eval::prompts(&set, &dataset.revision, Default::default())?;
    assert_eq!(prompts.len(), set.cases.len());
    for ((id, prompt), case) in prompts.iter().zip(&set.cases) {
        assert_eq!(*id, case.id);
        assert!(prompt.ends_with(&format!("# Request\n\n{}\n", case.request)));
    }
    // Requests made after other steps show those steps in their prompt.
    let (_, followup) = prompts
        .iter()
        .find(|(id, _)| id == "followup-remove-filter")
        .unwrap();
    assert!(followup.contains("1. Filter site: "));
    Ok(())
}

#[test]
fn replies_are_judged_by_what_they_make() -> anyhow::Result<()> {
    let replies = BTreeMap::from([
        // Right, but written differently from the answers.
        (
            "filter-site",
            r#"{"steps":[{"operation":"add_filter","filter":{"field":"site","condition":{"SelectedCategories":[{"Text":"site-b"}]}}}],"explanation":"Only site-b."}"#,
        ),
        (
            "calc-mg",
            r#"```json
[{"operation":"column_values","edit":{"Calculate":{"target":"PM mg","expression":"col('particle-monitor_PM2.5') * 0.001","kind":"number"}}}]
```"#,
        ),
        (
            "agg-hourly",
            r#"[{"operation":"aggregate","specification":{"group_by":["site"],"values":["particle-monitor_PM2.5"],"statistics":["mean","max"],"time":{"field":"timestamp","amount":60,"unit":"minute"},"time_basis":"source_local"}}]"#,
        ),
        (
            "highlight-high",
            r#"[{"operation":"add_highlight","highlight":{"field":"particle-monitor_PM2.5","color":[255,0,0],"condition":{"Ge":{"Number":25}}}}]"#,
        ),
        (
            "followup-remove-filter",
            r#"[{"operation":"clear_filters"}]"#,
        ),
        (
            "plot-line",
            r#"[{"operation":"plot","edit":{"section":"grouping","columns":["site"]}},{"operation":"plot","edit":{"section":"general","settings":{"plot_type":"line","x":["timestamp"],"y":["particle-monitor_PM2.5"]}}}]"#,
        ),
        (
            "none-wind",
            r#"{"steps":[],"explanation":"There is no wind speed column."}"#,
        ),
        // Only the setting asked for: the map keeps its tracks.
        (
            "followup-scale-bar",
            r#"[{"operation":"plot","edit":{"section":"components","settings":{"map_scale_bar":true}}}]"#,
        ),
        // Wrong.
        (
            "filter-date",
            r#"[{"operation":"add_filter","filter":{"field":"timestamp","condition":{"Ge":{"Timestamp":1767700000000}}}}]"#,
        ),
        (
            "sort-pm",
            r#"[{"operation":"sort","by":{"field":"particle-monitor_PM2.5","descending":false}}]"#,
        ),
        (
            "plot-scatter",
            r#"[{"operation":"plot","edit":{"section":"general","settings":{"plot_type":"scatter","x":["particle-monitor_Temperature"],"y":["particle-monitor_PM2.5"]}}}]"#,
        ),
        (
            "calc-fahrenheit",
            r#"[{"operation":"column_values","edit":{"Calculate":{"target":"f","expression":"col('climate-monitor_Temperature') * 9 / 5","kind":"number"}}}]"#,
        ),
        (
            "map-tracks",
            r#"[{"operation":"plot","edit":{"section":"general","settings":{"plot_type":"map","x":["gps-logger_Longitude"],"y":["gps-logger_Latitude"],"color":["gps-logger_PM2.5"]}}}]"#,
        ),
        (
            "none-co",
            r#"[{"operation":"add_filter","filter":{"field":"particle-monitor_PM2.5","condition":{"Gt":{"Number":9}}}}]"#,
        ),
        ("agg-count", r#"{"steps": []}"#),
        // Steps that do not fit, and replies that cannot be read.
        (
            "sort-temperature",
            r#"[{"operation":"sort","by":{"field":"temperature","descending":false}}]"#,
        ),
        ("columns-pick", "Sure! Use the Columns section."),
        ("window-mean", r#"[{"operation":"running_mean"}]"#),
    ]);
    let verdicts = score(&replies)?;
    let expect = |ids: &[&str], verdict: Verdict| {
        for id in ids {
            assert_eq!(verdicts[*id], verdict, "{id}");
        }
    };
    expect(
        &[
            "filter-site",
            "calc-mg",
            "agg-hourly",
            "highlight-high",
            "followup-remove-filter",
            "plot-line",
            "none-wind",
            "followup-scale-bar",
        ],
        Verdict::Correct,
    );
    expect(
        &[
            "filter-date",
            "sort-pm",
            "plot-scatter",
            "calc-fahrenheit",
            "map-tracks",
            "none-co",
            "agg-count",
        ],
        Verdict::Wrong,
    );
    expect(&["sort-temperature"], Verdict::DoesNotFit);
    expect(&["columns-pick", "window-mean"], Verdict::Unreadable);
    expect(&["plot-box"], Verdict::Missing);
    Ok(())
}

#[test]
fn the_report_sums_up_by_category() -> anyhow::Result<()> {
    let replies = BTreeMap::from([
        (
            "sort-pm",
            r#"[{"operation":"sort","by":{"field":"particle-monitor_PM2.5","descending":true}}]"#,
        ),
        (
            "sort-newest",
            r#"[{"operation":"sort","by":{"field":"timestamp","descending":false}}]"#,
        ),
        ("sort-temperature", "no JSON here"),
    ]);
    let set = EvalSet::load(Path::new(SET))?;
    let dataset = eval::Dataset::open(&set, Path::new(SET))?;
    let outcomes = eval::score(&set, dataset.workspace(), &dataset.revision, |case| {
        replies.get(case.id.as_str()).map(|reply| reply.to_string())
    })?;
    let report = eval::report(&outcomes);
    assert!(
        report.contains("| sort | 3 | 3 | 67% | 33% | 33% |"),
        "{report}"
    );
    assert!(
        report.contains("| filters | 8 | 0 | – | – | 0% |"),
        "{report}"
    );
    assert!(report.contains(
        "| sort-newest | sort | wrong | Column \"timestamp\" has other values or order. |"
    ));
    assert!(report.contains("| sort-temperature | sort | unreadable | The reply has no JSON"));
    Ok(())
}
