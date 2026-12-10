//! Steps proposed by an assistant: the prompt it is given, how its replies
//! are read and how their steps are checked against the demo.
use sensor_workbench::{
    assistant::{self, StepStatus},
    demo,
    table_view::{Sort, TableEdit, TableHistory, TableLayout},
};

const PM: &str = "particle-monitor_PM2.5";

fn sort(field: &str) -> TableEdit {
    TableEdit::Sort {
        by: Some(Sort {
            field: field.into(),
            descending: true,
        }),
    }
}

#[test]
fn the_reply_format_covers_every_step() -> anyhow::Result<()> {
    let format = serde_json::to_string(&assistant::reply_format())?;
    for operation in [
        "column_values",
        "add_filter",
        "aggregate",
        "sort",
        "plot",
        "add_highlight",
    ] {
        assert!(format.contains(&format!("\"{operation}\"")), "{operation}");
    }
    // Plot sections and map settings come with their descriptions.
    assert!(format.contains("\"components\"") && format.contains("map_marks"));
    assert!(format.contains("How a map shows its readings."));
    Ok(())
}

#[test]
fn replies_are_read_with_or_without_text_around_them() -> anyhow::Result<()> {
    let step = r#"{"operation":"sort","by":{"field":"site","descending":true}}"#;
    let replies = [
        format!(r#"{{"steps":[{step}],"explanation":"Sorts by site."}}"#),
        format!("[{step}]"),
        step.to_owned(),
        format!("Here you go:\n```json\n{{\"steps\": [{step}]}}\n```\nLet me know."),
    ];
    for reply in &replies {
        let parsed = assistant::parse_reply(reply)?;
        assert_eq!(parsed.steps, [sort("site")], "{reply}");
    }
    assert_eq!(
        assistant::parse_reply(&replies[0])?.explanation,
        "Sorts by site."
    );
    // A reply with no steps can explain why.
    let none = assistant::parse_reply(r#"{"explanation":"There is no wind column."}"#)?;
    assert!(none.steps.is_empty() && none.explanation == "There is no wind column.");

    // Each step that cannot be read is reported with its position.
    let error = assistant::parse_reply(&format!(
        r#"{{"steps":[{step},{{"operation":"filter"}},{{"operation":"aggregate"}}]}}"#
    ))
    .unwrap_err()
    .to_string();
    assert!(
        error.starts_with("2 of the reply's steps could not be read."),
        "{error}"
    );
    assert!(
        error.contains("Step 2: unknown variant `filter`"),
        "{error}"
    );
    assert!(
        error.contains("Step 3: missing field `specification`"),
        "{error}"
    );
    let error = assistant::parse_reply("I cannot help with that.").unwrap_err();
    assert!(error.to_string().contains("no JSON"));
    let error = assistant::parse_reply(r#"{"answer": 1}"#).unwrap_err();
    assert!(error.to_string().contains("no \"steps\" list"));
    Ok(())
}

#[test]
fn proposed_steps_are_checked_in_order_against_the_view() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (_document, revision) = demo::open(temp.path())?;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(sort("site"))?;

    let checked = assistant::check(&history, &revision, &[sort(PM), sort("timestamp")]);
    assert!(checked.fits() && checked.problems().is_none());
    assert!(checked
        .steps
        .iter()
        .all(|step| step.status == StepStatus::Fits));
    let next = checked.history.unwrap();
    assert_eq!(next.edits(), [sort("site"), sort(PM), sort("timestamp")]);
    assert_eq!(next.cursor(), 3);

    // A step that does not fit stops the check; the steps after it are not
    // checked, and nothing is ready to apply.
    let checked = assistant::check(
        &history,
        &revision,
        &[sort(PM), sort("wind_speed"), sort("timestamp")],
    );
    assert!(!checked.fits());
    assert_eq!(checked.steps[0].status, StepStatus::Fits);
    assert!(
        matches!(&checked.steps[1].status, StepStatus::Fails(error) if error.contains("wind_speed"))
    );
    assert_eq!(checked.steps[2].status, StepStatus::NotChecked);
    let problems = checked.problems().unwrap();
    assert!(
        problems.starts_with("Step 2 (Sort wind_speed (descending)) does not fit:"),
        "{problems}"
    );

    // Steps that were undone stay after the proposed ones, to redo.
    let mut undone = history.clone();
    undone.push(sort(PM))?;
    undone.undo();
    let next = assistant::check(&undone, &revision, &[sort("timestamp")])
        .history
        .unwrap();
    assert_eq!(next.edits(), [sort("site"), sort("timestamp"), sort(PM)]);
    assert_eq!(next.cursor(), 2);
    Ok(())
}

#[test]
fn the_prompt_describes_the_view_and_its_examples_apply_to_the_demo() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (_document, revision) = demo::open(temp.path())?;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(sort("site"))?;
    let request = "Hourly mean PM2.5 by site";
    let prompt = assistant::prompt(&revision, &history, request)?;
    for expected in [
        "Reply with one JSON object and nothing else",
        "# Reply format (JSON Schema)",
        "# Calculated column expressions",
        "4 sources, by schema: climate-monitor v1 (1), gps-logger v1 (1), particle-monitor v1 (2).",
        "1155 readings, from 2026-01-05 07:00 to 2026-01-06 04:57 UTC.",
        "Columns (17):",
        "- `particle-monitor_PM2.5`: number, in µg/m³\n",
        "- `site`: text; values: site-a, site-b\n",
        "1. Sort site (descending): {\"operation\":\"sort\"",
        "# Request\n\nHourly mean PM2.5 by site\n",
    ] {
        assert!(prompt.contains(expected), "{expected}");
    }
    // The examples are replies in the format, and with the demo's column
    // names, they apply to it.
    let examples: Vec<_> = prompt
        .lines()
        .filter_map(|line| line.strip_prefix("Reply: "))
        .collect();
    assert_eq!(examples.len(), 3);
    for example in examples {
        let reply = assistant::parse_reply(&example.replace("monitor_PM2.5", PM))?;
        let checked = assistant::check(&history, &revision, &reply.steps);
        assert!(checked.fits(), "{example}: {:?}", checked.problems());
        assert!(checked.plot_issues.is_empty(), "{:?}", checked.plot_issues);
    }
    Ok(())
}

#[test]
fn prompts_come_in_styles_that_explain_more_or_less() -> anyhow::Result<()> {
    use assistant::PromptStyle;
    let temp = tempfile::tempdir()?;
    let (_document, revision) = demo::open(temp.path())?;
    let history = TableHistory::new(TableLayout::Full);
    let prompts: Vec<String> = PromptStyle::ALL
        .iter()
        .map(|style| assistant::prompt_in_style(&revision, &history, "Hourly means", *style))
        .collect::<anyhow::Result<_>>()?;
    let [full, bare, compact] = &prompts[..] else {
        unreachable!()
    };
    assert_eq!(
        *full,
        assistant::prompt(&revision, &history, "Hourly means")?
    );
    assert!(compact.len() < full.len() && bare.len() < compact.len());

    // The full format describes the steps, and the guide says what the
    // schema cannot, such as the columns an aggregation leaves.
    assert!(full.contains("# How steps work") && compact.contains("# How steps work"));
    assert!(full.contains("then <value column>_<statistic> for each value"));
    assert!(full.contains("Summarise the table by group and time window"));
    assert!(full.contains("(time basis \"source_local\")"));
    // The bare one has the schema alone.
    assert!(!bare.contains("# How steps work") && !bare.contains("\"description\""));

    for style in PromptStyle::ALL {
        let format = assistant::reply_format_in_style(style);
        let text = serde_json::to_string(&format)?;
        // What only the app makes is not offered.
        for hidden in ["map_background", "map_overlays", "\"Join\"", "JoinTable"] {
            assert!(!text.contains(hidden), "{style:?}: {hidden}");
        }
        // Every definition referred to is there, and every one is used.
        let definitions = format["$defs"].as_object().unwrap();
        for (name, _) in definitions {
            assert!(
                text.contains(&format!("\"#/$defs/{name}\"")),
                "{style:?}: {name} unused"
            );
        }
        for reference in text.split("\"#/$defs/").skip(1) {
            let name = reference.split('"').next().unwrap();
            assert!(definitions.contains_key(name), "{style:?}: {name} missing");
        }
        let sections: Vec<_> = format["$defs"]["PlotEdit"]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|section| section["properties"]["section"]["const"].as_str().unwrap())
            .collect();
        assert_eq!(
            sections.contains(&"style"),
            style != PromptStyle::Compact,
            "{style:?}"
        );
        assert!(sections.contains(&"components") && sections.contains(&"general"));
    }
    // A reply with a step left out of the format still reads.
    let removal = assistant::parse_reply(r#"[{"operation":"remove_filter","index":0}]"#)?;
    assert_eq!(removal.steps.len(), 1);
    Ok(())
}

#[test]
fn plot_settings_a_reply_leaves_out_keep_their_values() -> anyhow::Result<()> {
    use sensor_workbench::plot_view::MapMarks;
    let temp = tempfile::tempdir()?;
    let (_document, revision) = demo::open(temp.path())?;
    let mut history = TableHistory::new(TableLayout::Full);
    let before: Vec<TableEdit> = serde_json::from_str(
        r#"[{"operation":"plot","edit":{"section":"general","settings":{"plot_type":"map","x":["gps-logger_Longitude"],"y":["gps-logger_Latitude"]}}},
            {"operation":"plot","edit":{"section":"components","settings":{"map_marks":"tracks","bins":30}}},
            {"operation":"plot","edit":{"section":"axes","settings":{"x_title":"Longitude"}}}]"#,
    )?;
    for step in before {
        history.push(step)?;
    }
    let reply = assistant::parse_reply(
        r#"[{"operation":"plot","edit":{"section":"components","settings":{"map_scale_bar":true}}},
            {"operation":"plot","edit":{"section":"components","settings":{"bins":10}}},
            {"operation":"plot","edit":{"section":"general","settings":{"plot_type":"map","x":["gps-logger_Longitude"],"y":["gps-logger_Latitude"],"color":["gps-logger_PM2.5"]}}}]"#,
    )?;
    let steps = assistant::steps_for(&history, &reply);
    let next = assistant::check(&history, &revision, &steps)
        .history
        .unwrap();
    let plot = next.plot_settings();
    // Each step changed what it gave, and kept the rest, including what the
    // step before it changed.
    assert!(plot.components.map_scale_bar);
    assert_eq!(plot.components.map_marks, MapMarks::Tracks);
    assert_eq!(plot.components.bins, 10);
    assert_eq!(plot.axes.x_title, "Longitude");
    assert_eq!(plot.general.color, ["gps-logger_PM2.5"]);
    // As read, the steps alone would put the section back to its defaults.
    let alone = assistant::check(&history, &revision, &reply.steps)
        .history
        .unwrap();
    assert_eq!(alone.plot_settings().components.map_marks, MapMarks::Points);
    Ok(())
}
