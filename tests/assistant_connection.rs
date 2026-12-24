//! Asking models for steps, against a server on this computer that answers
//! as an OpenAI-compatible server or Anthropic's API would.
use sensor_workbench::assistant::links::AssistantLinks;
use sensor_workbench::{
    assistant::{
        connection::{ask_for_steps, Connection, Provider},
        eval, PromptStyle,
    },
    demo,
    table_view::{TableHistory, TableLayout},
};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    sync::{Arc, Mutex},
};

/// A request the server received: its path, headers (lower-case names) and
/// JSON body.
#[derive(Clone, Debug)]
struct Received {
    path: String,
    headers: BTreeMap<String, String>,
    body: serde_json::Value,
}

type Answerer = dyn Fn(&Received) -> (u16, String) + Send + Sync;

/// A server answering each request with `answer`; returns its address and
/// the requests it received.
fn serve(answer: Arc<Answerer>) -> (String, Arc<Mutex<Vec<Received>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let received = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&received);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut headers = BTreeMap::new();
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
                }
            }
            let length: usize = headers
                .get("content-length")
                .and_then(|length| length.parse().ok())
                .unwrap_or(0);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request = Received {
                path: line.split_whitespace().nth(1).unwrap_or("").to_owned(),
                headers,
                body: serde_json::from_slice(&body).unwrap_or_default(),
            };
            seen.lock().unwrap().push(request.clone());
            let (status, reply) = answer(&request);
            let mut stream = stream;
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    (format!("http://{address}/v1"), received)
}

/// An OpenAI-style reply holding `content`.
fn openai(content: &str, prompt_tokens: u64) -> String {
    serde_json::json!({
        "choices": [{"message": {"role": "assistant", "content": content}}],
        "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": 50},
    })
    .to_string()
}

const SORT: &str = r#"{"steps":[{"operation":"sort","by":{"field":"particle-monitor_PM2.5","descending":true}}],"explanation":"Highest first."}"#;

#[test]
fn replies_that_do_not_fit_are_sent_back_to_be_corrected() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (_document, revision) = demo::open(temp.path())?;
    let history = TableHistory::new(TableLayout::Full);
    let replies = Arc::new(Mutex::new(vec![
        "I would sort it.".to_owned(),
        r#"[{"operation":"sort","by":{"field":"pm25","descending":true}}]"#.to_owned(),
        SORT.to_owned(),
    ]));
    let (url, received) = serve(Arc::new(move |_| {
        (200, openai(&replies.lock().unwrap().remove(0), 15_000))
    }));
    let connection = Connection {
        url,
        model: "small-model".into(),
        ..Connection::default()
    };
    let attempt = ask_for_steps(
        &connection,
        None,
        &revision,
        &history,
        "Sort by PM2.5, highest first",
        PromptStyle::Full,
        &AssistantLinks::default(),
        &|| false,
    )?;
    assert_eq!(attempt.rounds.len(), 3);
    assert!(attempt.rounds[0]
        .problems
        .as_ref()
        .unwrap()
        .contains("no JSON"));
    assert!(attempt.rounds[1]
        .problems
        .as_ref()
        .unwrap()
        .contains("pm25"));
    assert_eq!(attempt.rounds[2].problems, None);
    let (reply, checked) = attempt.reply.as_ref().unwrap();
    assert!(checked.fits() && reply.explanation == "Highest first.");
    assert_eq!(attempt.text(), SORT);
    assert_eq!(attempt.tokens(), (Some(45_000), Some(150)));
    assert!(attempt.cut_prompt(58_000).is_none());

    let received = received.lock().unwrap();
    assert!(received
        .iter()
        .all(|request| request.path == "/v1/chat/completions"));
    let first = &received[0].body;
    assert_eq!(first["model"], "small-model");
    assert_eq!(first["temperature"], 0);
    // The part every request shares comes first, as a system message, so a
    // server can keep it from one request to the next.
    let messages = first["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert!(messages[0]["content"]
        .as_str()
        .unwrap()
        .contains("# Reply format"));
    assert!(messages[1]["content"]
        .as_str()
        .unwrap()
        .ends_with("# Request\n\nSort by PM2.5, highest first\n"));
    // The server is asked to keep to the format.
    assert_eq!(first["response_format"]["type"], "json_schema");
    assert!(first["response_format"]["json_schema"]["schema"]["$defs"]["TableEdit"].is_object());
    // Corrections carry the conversation so far.
    let third = received[2].body["messages"].as_array().unwrap();
    assert_eq!(third.len(), 6);
    assert_eq!(third[2]["content"], "I would sort it.");
    let correction = third[5]["content"].as_str().unwrap();
    assert!(correction.starts_with("SWBench could not apply your steps:\nStep 1 (Sort pm25"));
    assert!(!received[0].headers.contains_key("authorization"));
    Ok(())
}

#[test]
fn corrections_stop_at_the_connections_limit() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (_document, revision) = demo::open(temp.path())?;
    let history = TableHistory::new(TableLayout::Full);
    let (url, received) = serve(Arc::new(|_| (200, openai("No idea.", 100))));
    let connection = Connection {
        url,
        model: "m".into(),
        corrections: 1,
        constrain: false,
        key_variable: "SWB_TEST_KEY_THAT_IS_SET".into(),
        ..Connection::default()
    };
    std::env::set_var("SWB_TEST_KEY_THAT_IS_SET", "secret");
    let key = connection.key_from_environment();
    let attempt = ask_for_steps(
        &connection,
        key.as_deref(),
        &revision,
        &history,
        "Sort",
        PromptStyle::Compact,
        &AssistantLinks::default(),
        &|| false,
    )?;
    assert_eq!(attempt.rounds.len(), 2);
    assert!(attempt.reply.is_none());
    // A server that read far less than the prompt probably cut it.
    let warning = attempt.cut_prompt(45_000).unwrap();
    assert!(warning.starts_with("The model read 100 tokens of a prompt of about 11250"));
    let received = received.lock().unwrap();
    assert_eq!(received[0].headers["authorization"], "Bearer secret");
    assert!(received[0].body.get("response_format").is_none());
    Ok(())
}

#[test]
fn anthropic_is_asked_with_its_key_and_a_cached_system_prompt() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (_document, revision) = demo::open(temp.path())?;
    let history = TableHistory::new(TableLayout::Full);
    let (url, received) = serve(Arc::new(|request| {
        if request.headers.get("x-api-key").map(String::as_str) != Some("key-1") {
            return (
                401,
                r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#
                    .into(),
            );
        }
        (
            200,
            serde_json::json!({
                "content": [{"type": "text", "text": SORT}],
                "usage": {"input_tokens": 2000, "cache_read_input_tokens": 12000, "output_tokens": 40},
            })
            .to_string(),
        )
    }));
    let connection = Connection {
        provider: Provider::Anthropic,
        url,
        model: "claude-model".into(),
        ..Connection::default()
    };
    let ask = |key: Option<&str>| {
        ask_for_steps(
            &connection,
            key,
            &revision,
            &history,
            "Sort by PM2.5",
            PromptStyle::Full,
            &AssistantLinks::default(),
            &|| false,
        )
    };
    let error = ask(None).unwrap_err().to_string();
    assert!(error.starts_with("Anthropic's API needs a key"), "{error}");
    let error = ask(Some("wrong")).unwrap_err().to_string();
    assert!(
        error.ends_with("answered 401: invalid x-api-key"),
        "{error}"
    );
    let attempt = ask(Some("key-1"))?;
    assert_eq!(attempt.rounds.len(), 1);
    assert_eq!(attempt.tokens(), (Some(14_000), Some(40)));

    let received = received.lock().unwrap();
    let request = received.last().unwrap();
    assert_eq!(request.path, "/v1/messages");
    assert_eq!(request.headers["anthropic-version"], "2023-06-01");
    assert_eq!(request.body["model"], "claude-model");
    assert_eq!(
        request.body["system"][0]["cache_control"]["type"],
        "ephemeral"
    );
    let messages = request.body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    assert!(request.body.get("response_format").is_none());
    Ok(())
}

#[test]
fn a_run_asks_each_request_and_reports_rounds_and_time() -> anyhow::Result<()> {
    let set_path = Path::new("eval/demo.toml");
    let set = eval::EvalSet::load(set_path)?;
    // A model that knows the answers: it replies to each request with the
    // set's answer, but to the first only after a correction.
    let answers: BTreeMap<String, String> = set
        .cases
        .iter()
        .map(|case| (case.request.clone(), case.answer.clone()))
        .collect();
    let (url, _) = serve(Arc::new(move |request| {
        let messages = request.body["messages"].as_array().unwrap();
        let view = messages[1]["content"].as_str().unwrap();
        let asked = view.rsplit("# Request\n\n").next().unwrap().trim_end();
        let content = if asked == "Show only the readings from site-b." && messages.len() == 2 {
            "Use a filter.".to_owned()
        } else {
            answers[asked].clone()
        };
        (200, openai(&content, 15_000))
    }));
    let connection = Connection {
        url,
        model: "oracle".into(),
        ..Connection::default()
    };
    let dataset = eval::Dataset::open(&set, set_path)?;
    let folder = tempfile::tempdir()?;
    let mut lines = Vec::new();
    eval::run(
        &set,
        &dataset.revision,
        &connection,
        None,
        PromptStyle::Full,
        folder.path(),
        false,
        |line| lines.push(line.to_owned()),
    )?;
    assert_eq!(lines.len(), set.cases.len());
    assert!(
        lines[0].starts_with("filter-site: 2 rounds, "),
        "{}",
        lines[0]
    );
    let log = eval::run_log(folder.path(), "filter-site").unwrap();
    assert_eq!(log.model, "oracle");
    assert!(log.rounds[0].problems.is_some() && log.rounds[1].problems.is_none());

    let mut outcomes = eval::score(&set, dataset.workspace(), &dataset.revision, |case| {
        eval::reply_file(folder.path(), &case.id)
            .and_then(|path| std::fs::read_to_string(path).ok())
    })?;
    for outcome in &mut outcomes {
        outcome.log = eval::run_log(folder.path(), &outcome.id);
    }
    assert!(outcomes
        .iter()
        .all(|outcome| outcome.verdict == eval::Verdict::Correct));
    let report = eval::report(&outcomes);
    assert!(report.contains("Asked oracle (full prompt)."), "{report}");
    assert!(report.contains("| Correct of all | Rounds | Seconds |"));
    assert!(report.contains("| filter-site | filters | correct | 2 |"));

    // Run again, and requests with replies are skipped.
    let mut again = Vec::new();
    eval::run(
        &set,
        &dataset.revision,
        &connection,
        None,
        PromptStyle::Full,
        folder.path(),
        false,
        |line| again.push(line.to_owned()),
    )?;
    assert!(again
        .iter()
        .all(|line| line.ends_with(": already has a reply")));
    Ok(())
}

#[test]
fn a_plans_views_are_made_in_order_each_from_its_own_request() -> anyhow::Result<()> {
    use sensor_workbench::assistant::analysis::{make_views, Plan, PlanLayout, PlannedView};
    use sensor_workbench::table_view::TableEdit;
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    const PM: &str = "particle-monitor_PM2.5";
    let hourly = format!(
        r#"{{"steps":[{{"operation":"aggregate","specification":{{"group_by":["site"],
        "values":["{PM}"],"statistics":["mean"],"time":{{"field":"timestamp","amount":1,
        "unit":"hour"}},"confidence":95,"time_basis":"source_local"}}}}],
        "explanation":"Hourly means."}}"#
    );
    // Sorting by the mean works only on the hourly view's columns.
    let sort = format!(
        r#"{{"steps":[{{"operation":"sort","by":{{"field":"{PM}_mean","descending":true}}}}],
        "explanation":"Highest first."}}"#
    );
    let partly = format!(
        r#"{{"steps":[{{"operation":"sort","by":{{"field":"{PM}","descending":true}}}},
        {{"operation":"sort","by":{{"field":"wind","descending":true}}}}]}}"#
    );
    let (url, received) = serve(Arc::new(move |request| {
        let asked = request.body["messages"][1]["content"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let reply = if asked.ends_with("REQUEST-HOURLY\n") {
            hourly.clone()
        } else if asked.ends_with("REQUEST-SORT\n") {
            sort.clone()
        } else if asked.ends_with("REQUEST-PARTLY\n") {
            partly.clone()
        } else if asked.ends_with("REQUEST-FAILS\n") {
            return (500, "{}".into());
        } else {
            r#"{"steps":[],"explanation":"The dataset has no wind readings."}"#.into()
        };
        (200, openai(&reply, 15_000))
    }));
    let connection = Connection {
        url,
        model: "m".into(),
        corrections: 0,
        constrain: false,
        ..Connection::default()
    };
    let planned = |name: &str, start_from: Option<&str>, request: &str| PlannedView {
        name: name.into(),
        layout: Some(PlanLayout::Full),
        start_from: start_from.map(Into::into),
        info: format!("About {name}."),
        request: request.into(),
    };
    let plan = Plan {
        views: vec![
            planned("Hourly", None, "REQUEST-HOURLY"),
            planned("Hourly, highest first", Some("Hourly"), "REQUEST-SORT"),
            planned("Demo hours", Some(demo::HOURLY_VIEW), "REQUEST-SORT"),
            planned("Partly", None, "REQUEST-PARTLY"),
            planned("Wind", None, "REQUEST-WIND"),
            planned("Unreachable", None, "REQUEST-FAILS"),
            planned("Lost", Some("Nowhere"), "REQUEST-SORT"),
        ],
        ..Plan::default()
    };
    let mut made = Vec::new();
    make_views(
        &connection,
        None,
        &revision,
        &plan,
        |name| document.table_view_named(name),
        PromptStyle::Compact,
        &AssistantLinks::default(),
        &|| false,
        |view| made.push(view),
    )?;
    let summaries: Vec<&str> = made.iter().map(|view| view.summary.as_str()).collect();
    assert_eq!(made.len(), 7, "{summaries:#?}");

    // Each view has its info text first, then the steps that fit.
    let hourly = &made[0].history;
    assert_eq!(hourly.cursor(), 2);
    assert_eq!(
        hourly.edits()[0],
        TableEdit::Info {
            text: "About Hourly.".into()
        }
    );
    assert!(made[0].complete);
    assert!(
        made[0]
            .summary
            .starts_with("Hourly: Applied the step. Asked in"),
        "{}",
        made[0].summary
    );
    // A view starting from an earlier one has its steps, as made.
    let sorted = &made[1].history;
    assert_eq!(sorted.cursor(), 4);
    assert_eq!(&sorted.edits()[..2], &hourly.edits()[..2]);
    assert_eq!(sorted.info(), "About Hourly, highest first.");
    assert!(made[1].complete, "{}", made[1].summary);
    // And one starting from the dataset's view, its steps.
    let demo_hours = &made[2].history;
    let saved = document.saved_table(demo::HOURLY_VIEW).unwrap();
    assert_eq!(
        &demo_hours.edits()[..saved.cursor()],
        &saved.edits()[..saved.cursor()]
    );
    assert!(made[2].complete, "{}", made[2].summary);
    // Steps up to one that does not fit are kept.
    assert_eq!(made[3].history.cursor(), 2);
    assert!(!made[3].complete);
    assert!(
        made[3]
            .summary
            .starts_with("Partly: Applied 1 of 2 steps. Step 2 (Sort"),
        "{}",
        made[3].summary
    );
    assert_eq!(
        made[4].summary,
        "Wind: made without steps. The dataset has no wind readings."
    );
    assert_eq!(made[4].history.cursor(), 1);
    assert!(made[5]
        .summary
        .starts_with("Unreachable: made without steps. Asking failed:"));
    assert_eq!(made[5].request, "REQUEST-FAILS");
    assert!(made[6].summary.starts_with("Lost: not made."));
    assert!(made[..6].iter().all(|view| view.made) && !made[6].made);
    // Each view was asked once, with its request.
    assert_eq!(received.lock().unwrap().len(), 6);

    // Cancelling stops before the next view.
    let count = std::cell::Cell::new(0);
    let error = make_views(
        &connection,
        None,
        &revision,
        &plan,
        |name| document.table_view_named(name),
        PromptStyle::Compact,
        &AssistantLinks::default(),
        &|| count.get() >= 2,
        |_| count.set(count.get() + 1),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "Making the views was cancelled");
    assert_eq!(count.get(), 2);
    Ok(())
}

#[test]
fn a_plan_run_asks_for_plans_makes_their_views_and_reports() -> anyhow::Result<()> {
    use sensor_workbench::assistant::plan_eval::{self, PlanSet, PlanVerdict};
    let set_path = Path::new("eval/plans-demo.toml");
    let set = PlanSet::load(set_path)?;
    let dataset = eval::Dataset::open_named(&set.dataset, set_path)?;
    // Each question's prompt holds the set's description of the demo.
    let prompts = plan_eval::prompts(&set, &dataset)?;
    assert_eq!(prompts.len(), set.cases.len());
    assert!(prompts[0]
        .1
        .contains("Readings from two homes, site-a and site-b"));

    const PM: &str = "particle-monitor_PM2.5";
    let plan = serde_json::json!({
        "explanation": "Hourly means by site.",
        "notes": "",
        "views": [{"name": "Hourly by site", "layout": "full",
                   "info": "Hourly mean PM2.5 at each site.",
                   "request": format!("Aggregate {PM} by site in 1-hour windows with the mean, as a line plot.")}]
    })
    .to_string();
    let steps = format!(
        r#"{{"steps":[{{"operation":"aggregate","specification":{{"group_by":["site"],
        "values":["{PM}"],"statistics":["mean"],"time":{{"field":"timestamp","amount":1,
        "unit":"hour"}},"confidence":95,"time_basis":"source_local"}}}},
        {{"operation":"plot","edit":{{"section":"general","settings":{{"plot_type":"line",
        "x":["window_start"],"y":["{PM}_mean"]}}}}}}],"explanation":"Hourly means."}}"#
    );
    let (url, received) = serve(Arc::new(move |request| {
        let system = request.body["messages"][0]["content"]
            .as_str()
            .unwrap_or_default();
        let reply = if system.starts_with("You plan analyses") {
            plan.clone()
        } else {
            steps.clone()
        };
        (200, openai(&reply, 15_000))
    }));
    let connection = Connection {
        url,
        model: "m".into(),
        corrections: 0,
        constrain: false,
        ..Connection::default()
    };
    let folder = tempfile::tempdir()?;
    let mut lines = Vec::new();
    plan_eval::run(
        &set,
        &dataset,
        &connection,
        None,
        PromptStyle::Compact,
        folder.path(),
        false,
        true,
        |line| lines.push(line.to_owned()),
    )?;
    // One plan and one view's steps for each question.
    assert_eq!(received.lock().unwrap().len(), 2 * set.cases.len());
    assert!(
        lines[0].starts_with("overview: a plan in 1 round"),
        "{lines:?}"
    );
    assert!(
        lines[1].starts_with("  Hourly by site: Applied all 2 steps."),
        "{lines:?}"
    );
    for file in [
        "prompt.md",
        "plan.txt",
        "plan.rounds.json",
        "views.json",
        "views.log.json",
    ] {
        assert!(
            folder.path().join(format!("overview.{file}")).is_file(),
            "{file}"
        );
    }

    let mut outcomes = plan_eval::score(
        &set,
        &dataset,
        |case| {
            plan_eval::plan_file(folder.path(), &case.id)
                .and_then(|path| std::fs::read_to_string(path).ok())
        },
        |case| plan_eval::made_views(folder.path(), &case.id),
    )?;
    plan_eval::attach_logs(&mut outcomes, folder.path());
    let verdicts: BTreeMap<&str, PlanVerdict> = outcomes
        .iter()
        .map(|outcome| (outcome.id.as_str(), outcome.verdict))
        .collect();
    // One view is too few for an overview; it has no completeness, scatter
    // plot or map; and the wind question should get no views.
    assert_eq!(verdicts["overview"], PlanVerdict::WrongSize);
    assert_eq!(verdicts["sites-through-the-day"], PlanVerdict::Good);
    assert_eq!(verdicts["pm-and-temperature"], PlanVerdict::Misses);
    assert_eq!(verdicts["wind"], PlanVerdict::WrongSize);
    let walk = outcomes
        .iter()
        .find(|outcome| outcome.id == "walk")
        .unwrap();
    assert_eq!(walk.judged_on_made, Some(true));
    assert!(
        walk.note
            .starts_with("No view makes column gps-logger_PM2.5"),
        "{}",
        walk.note
    );
    let report = plan_eval::report(&outcomes);
    assert!(report.contains("Asked m for 6 plans"), "{report}");
    assert!(report.contains("Made 6 views from the plans"), "{report}");
    assert!(
        report.contains("| sites-through-the-day | compare | good | 1 | 1 of 1 |"),
        "{report}"
    );

    // A second run skips what is done.
    let mut lines = Vec::new();
    plan_eval::run(
        &set,
        &dataset,
        &connection,
        None,
        PromptStyle::Compact,
        folder.path(),
        false,
        true,
        |line| lines.push(line.to_owned()),
    )?;
    assert!(
        lines
            .iter()
            .all(|line| line.ends_with("already has a plan")),
        "{lines:?}"
    );
    assert_eq!(received.lock().unwrap().len(), 2 * set.cases.len());
    Ok(())
}

/// A model is told of the project's links, held to a format with the step
/// that uses them, and corrected with their names.
#[test]
fn a_model_can_use_a_projects_links() -> anyhow::Result<()> {
    use sensor_workbench::{
        linked::{LinkPair, LinkRule, Several},
        project,
        projects::ProjectLink,
    };
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let other = temp.path().join("sites.swb");
    project::save(&other, &document, &revision)?;
    let rule = ProjectLink {
        from: "readings".into(),
        to: "sites".into(),
        view: None,
        pairs: vec![LinkPair {
            column: "site".into(),
            other: "site".into(),
            rule: LinkRule::Equal,
            within: None,
        }],
        condition: None,
        several: Several::Summarise,
        once: false,
    };
    let offers = [("same site".to_owned(), other, rule)];
    let links = AssistantLinks::read(&document.workspace, &offers, true);
    let step = |link: &str| {
        format!(
            r#"[{{"operation":"use_link","link":"{link}","columns":[{{"column":"particle-monitor_PM2.5","name":"site_pm","summary":"mean"}}]}}]"#
        )
    };
    let replies = Arc::new(Mutex::new(vec![step("sites"), step("same site")]));
    let (url, received) = serve(Arc::new(move |_| {
        (200, openai(&replies.lock().unwrap().remove(0), 15_000))
    }));
    let connection = Connection {
        url,
        model: "small-model".into(),
        ..Connection::default()
    };
    let attempt = ask_for_steps(
        &connection,
        None,
        &revision,
        &TableHistory::new(TableLayout::Full),
        "Each site's mean PM2.5",
        PromptStyle::Compact,
        &links,
        &|| false,
    )?;
    assert_eq!(attempt.rounds.len(), 2);
    let problems = attempt.rounds[0].problems.as_ref().unwrap();
    assert!(problems.contains("there are \"same site\""), "{problems}");
    assert!(attempt.reply.unwrap().1.fits());
    let body = received.lock().unwrap()[0].body.clone();
    let messages = body["messages"].to_string();
    assert!(messages.contains("Link \\\"same site\\\""));
    let mut format = body.clone();
    format.as_object_mut().unwrap().remove("messages");
    assert!(format.to_string().contains("\"use_link\""));
    Ok(())
}
