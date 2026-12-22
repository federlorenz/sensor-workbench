//! Several table views as one JSON file: each view's name, its applied
//! table and plot steps, and optionally the view it starts from. A file can
//! be exported from a dataset and imported into the same or another one, or
//! written by hand or by an assistant.
use crate::{
    model::Revision,
    steps::{self, Applied},
    table_view::{StepContext, TableEdit, TableHistory, TableLayout},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Identifies a views file among other JSON files.
pub const FORMAT: &str = "sensor-workbench-views";
/// The newest views format this build reads and the one it writes.
pub const VERSION: u32 = 1;

/// Table views, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Views {
    pub format: String,
    pub version: u32,
    pub views: Vec<View>,
}

/// One table view: its name and its applied steps, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    /// The view's name, unique in the file.
    pub name: String,
    /// Which columns the view starts with. Left out when the view starts
    /// from another, whose columns it takes; Full when both are left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<TableLayout>,
    /// Another view whose applied steps come first: an earlier view of the
    /// file, or else a table view of the dataset, open or saved, such as one
    /// that joins a table of households. Exported views leave this out and
    /// list all their steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_from: Option<String>,
    pub steps: Vec<TableEdit>,
    /// Where each step was made, in step order. Optional when reading.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contexts: Vec<StepContext>,
}

impl View {
    /// A view of a history's applied steps.
    pub fn from_history(name: &str, history: &TableHistory) -> Self {
        Self {
            name: name.to_owned(),
            layout: Some(history.layout()),
            start_from: None,
            steps: history.edits()[..history.cursor()].to_vec(),
            contexts: (0..history.cursor())
                .filter_map(|index| history.context(index))
                .collect(),
        }
    }
}

impl Views {
    /// A file of these views. Names repeated are numbered, as "Name (2)".
    pub fn new(views: impl IntoIterator<Item = View>) -> Self {
        let mut names = BTreeSet::new();
        let views = views
            .into_iter()
            .map(|mut view| {
                view.name = unique_name(view.name.trim(), |name| names.contains(name));
                names.insert(view.name.clone());
                view
            })
            .collect();
        Self {
            format: FORMAT.to_owned(),
            version: VERSION,
            views,
        }
    }

    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)? + "\n")
    }

    /// Whether `text` claims to be a views file, so a reader of steps files
    /// can pass it on.
    pub fn is_views_file(text: &str) -> bool {
        #[derive(Deserialize)]
        struct Header {
            format: Option<String>,
        }
        serde_json::from_str::<Header>(text)
            .is_ok_and(|header| header.format.as_deref() == Some(FORMAT))
    }

    pub fn from_json(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Header {
            format: Option<String>,
            version: Option<u32>,
        }
        let header: Header = serde_json::from_str(text).context("This file is not valid JSON")?;
        ensure!(
            header.format.as_deref() == Some(FORMAT),
            "This file is not a Sensor Workbench views file"
        );
        let version = header.version.context("The views file has no version")?;
        ensure!(
            version <= VERSION,
            "These views were exported by a newer version of Sensor Workbench \
             (views format {version}); this version reads format {VERSION}"
        );
        let views: Self =
            serde_json::from_str(text).context("The views file is damaged or incomplete")?;
        views.validate()?;
        Ok(views)
    }

    /// Names are given and unique.
    pub fn validate(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        for (index, view) in self.views.iter().enumerate() {
            let name = view.name.trim();
            ensure!(!name.is_empty(), "View {} has no name", index + 1);
            ensure!(
                names.insert(name),
                "Two views are named “{name}”; each needs its own name"
            );
        }
        Ok(())
    }
}

/// `name`, or the first of "name (2)", "name (3)"… that is not taken.
pub fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    std::iter::once(name.to_owned())
        .chain((2..).map(|n| format!("{name} ({n})")))
        .find(|name| !taken(name))
        .expect("there are finitely many names")
}

/// What became of one view of a file.
pub struct AppliedView {
    pub name: String,
    /// The view's steps applied after those of the view it starts from, or
    /// why the view could not be made.
    pub outcome: std::result::Result<Applied, String>,
}

impl AppliedView {
    /// The view's history, when at least one step applied, or it has no
    /// steps of its own but starts from a view.
    pub fn history(&self) -> Option<&TableHistory> {
        self.outcome
            .as_ref()
            .ok()
            .filter(|applied| applied.applied > 0 || applied.is_complete())
            .map(|applied| &applied.history)
    }

    pub fn is_complete(&self) -> bool {
        self.outcome
            .as_ref()
            .is_ok_and(|applied| applied.is_complete() && applied.plot_issues.is_empty())
    }

    /// One line on the view, such as "Hourly means: applied all 4 steps."
    pub fn summary(&self) -> String {
        match &self.outcome {
            Ok(applied) if self.history().is_none() => {
                format!("{}: not made. {}", self.name, applied.summary())
            }
            Ok(applied) if applied.total == 0 && applied.plot_issues.is_empty() => {
                format!("{}: no steps of its own.", self.name)
            }
            Ok(applied) => format!("{}: {}", self.name, applied.summary()),
            Err(problem) => format!("{}: not made. {problem}", self.name),
        }
    }
}

/// Apply each view's steps to the dataset, in file order, as
/// [`steps::apply`] does. A view that starts from another takes that view's
/// applied steps first: an earlier view of the file, or else the one
/// `dataset_view` finds by name among the dataset's table views.
pub fn apply(
    views: &Views,
    revision: &Revision,
    dataset_view: impl Fn(&str) -> Option<TableHistory>,
) -> Vec<AppliedView> {
    let mut results: Vec<AppliedView> = Vec::new();
    for view in &views.views {
        let start = match &view.start_from {
            None => Ok(TableHistory::new(view.layout.unwrap_or(TableLayout::Full))),
            Some(base) => {
                let base = base.trim();
                match results.iter().find(|result| result.name == base) {
                    Some(result) => result.history().cloned().ok_or_else(|| {
                        format!("It starts from view “{base}”, which could not be made.")
                    }),
                    None => dataset_view(base).ok_or_else(|| {
                        format!(
                            "It starts from view “{base}”, which is not an earlier view \
                             of the file or a table view of this dataset."
                        )
                    }),
                }
            }
        };
        let outcome =
            start.map(|start| steps::apply_after(start, &view.steps, &view.contexts, revision));
        results.push(AppliedView {
            name: view.name.trim().to_owned(),
            outcome,
        });
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dataset::{Condition, Value},
        ingest,
        model::Config,
        plot_view::{PlotEdit, PlotGeneral, PlotType},
        table_view::{Aggregation, OwnedFilter, Statistic, StepView},
    };
    use std::path::Path;

    const PM: &str = "particle-monitor_PM2.5";

    fn filter() -> TableEdit {
        TableEdit::AddFilter {
            filter: OwnedFilter {
                field: PM.into(),
                condition: Condition::Gt(Value::Number(5.0)),
            },
        }
    }

    fn by(group: &str, value: &str) -> TableEdit {
        TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: vec![group.into()],
                values: vec![value.into()],
                statistics: vec![Statistic::Mean, Statistic::CiLow, Statistic::CiHigh],
                time: None,
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        }
    }

    fn bars(x: &str, y: &str) -> TableEdit {
        TableEdit::Plot {
            edit: PlotEdit::General {
                settings: PlotGeneral {
                    plot_type: PlotType::Bar,
                    x: vec![x.into()],
                    y: vec![y.into()],
                    rows: Vec::new(),
                    marker: Vec::new(),
                    color: Vec::new(),
                },
            },
        }
    }

    fn info(text: &str) -> TableEdit {
        TableEdit::Info { text: text.into() }
    }

    fn view(name: &str, start_from: Option<&str>, steps: Vec<TableEdit>) -> View {
        View {
            name: name.into(),
            layout: None,
            start_from: start_from.map(Into::into),
            steps,
            contexts: Vec::new(),
        }
    }

    #[test]
    fn views_start_from_earlier_views_or_the_datasets_and_report_what_failed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &temp.path().join("cache"),
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        // A view of the dataset, such as one joining a table of households.
        let mut households = TableHistory::new(TableLayout::Simplified);
        households.push(info("Every reading, with its household's arm."))?;
        households.push(filter())?;
        households.push(TableEdit::ClearFilters)?;
        households.undo();

        let mut readings = view("Readings above 5", None, vec![filter()]);
        readings.layout = Some(TableLayout::Full);
        readings.contexts = vec![StepContext {
            section: crate::table_view::StepSection::Filters,
            view: StepView::Plot,
        }];
        let views = Views::new([
            readings,
            view(
                "Mean by room",
                Some("Readings above 5"),
                vec![
                    info("Mean PM2.5 above 5 µg/m³ in each room, with its 95% CI."),
                    by("room", PM),
                    bars("room", &format!("{PM}_mean")),
                ],
            ),
            view("Households", Some("Households with arms"), Vec::new()),
            view(
                "By arm",
                Some("Households with arms"),
                vec![by("site", PM), bars("arm", &format!("{PM}_mean"))],
            ),
            view(
                "By stove",
                Some("Households with arms"),
                vec![info("Not in this dataset."), by("stove", PM)],
            ),
            view("Elsewhere", Some("Missing view"), vec![filter()]),
            view("After a failure", Some("By stove"), Vec::new()),
        ]);
        let read = Views::from_json(&views.to_json()?)?;
        assert_eq!(read, views);

        let applied = apply(&read, &revision, |name| {
            (name == "Households with arms").then(|| households.clone())
        });
        let summaries: Vec<_> = applied.iter().map(AppliedView::summary).collect();
        assert_eq!(applied.len(), 7);

        let history = applied[0].history().unwrap();
        assert_eq!(history.layout(), TableLayout::Full);
        assert_eq!(history.context(0).unwrap().view, StepView::Plot);
        assert!(applied[0].is_complete());

        // Starting from an earlier view of the file: its steps, then these.
        let history = applied[1].history().unwrap();
        assert!(applied[1].is_complete(), "{}", summaries[1]);
        assert_eq!(history.cursor(), 4);
        assert_eq!(history.edits()[0], filter());
        assert_eq!(
            history.info(),
            "Mean PM2.5 above 5 µg/m³ in each room, with its 95% CI."
        );
        assert_eq!(history.plot_settings().general.plot_type, PlotType::Bar);
        assert_eq!(summaries[1], "Mean by room: Applied all 3 steps.");

        // Starting from the dataset's view: its applied steps, not undone ones.
        let history = applied[2].history().unwrap();
        assert_eq!(history.layout(), TableLayout::Simplified);
        assert_eq!(history.cursor(), 2);
        assert_eq!(history.edits().len(), 2);
        assert_eq!(history.info(), "Every reading, with its household's arm.");
        assert_eq!(summaries[2], "Households: no steps of its own.");

        // A plot of a column the table lacks is reported, and the view kept.
        assert!(applied[3].history().is_some());
        assert!(!applied[3].is_complete());
        assert!(summaries[3].contains("Plot:"), "{}", summaries[3]);

        // Steps up to one that fails are kept.
        let history = applied[4].history().unwrap();
        assert_eq!(history.cursor(), 3);
        assert_eq!(history.info(), "Not in this dataset.");
        assert!(
            summaries[4].starts_with("By stove: Applied 1 of 2 steps. Step 2 (Aggregate"),
            "{}",
            summaries[4]
        );

        assert!(applied[5].history().is_none());
        assert_eq!(
            summaries[5],
            "Elsewhere: not made. It starts from view “Missing view”, which is not an \
             earlier view of the file or a table view of this dataset."
        );
        // A view that starts from a partly made one takes what was made.
        assert_eq!(applied[6].history().unwrap().cursor(), 3);
        Ok(())
    }

    #[test]
    fn a_view_whose_first_step_fails_is_not_made() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &temp.path().join("cache"),
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let views = Views::new([
            view("Stoves", None, vec![by("stove", PM)]),
            view("From stoves", Some("Stoves"), vec![filter()]),
        ]);
        let applied = apply(&views, &revision, |_| None);
        assert!(applied[0].history().is_none());
        assert!(applied[0]
            .summary()
            .starts_with("Stoves: not made. Applied 0 of 1 steps."));
        assert_eq!(
            applied[1].summary(),
            "From stoves: not made. It starts from view “Stoves”, which could not be made."
        );
        Ok(())
    }

    #[test]
    fn names_are_made_unique_and_checked() {
        let view = |name: &str| View {
            name: name.into(),
            layout: Some(TableLayout::Simplified),
            start_from: None,
            steps: Vec::new(),
            contexts: Vec::new(),
        };
        let views = Views::new([view("PM"), view(" PM "), view("PM (2)"), view("CO")]);
        let names: Vec<_> = views.views.iter().map(|view| view.name.as_str()).collect();
        assert_eq!(names, ["PM", "PM (2)", "PM (2) (2)", "CO"]);
        assert!(views.validate().is_ok());

        let mut repeated = views.clone();
        repeated.views[1].name = "PM".into();
        let error = Views::from_json(&repeated.to_json().unwrap()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Two views are named “PM”; each needs its own name"
        );
        let mut nameless = views.clone();
        nameless.views[2].name = " ".into();
        let error = Views::from_json(&nameless.to_json().unwrap()).unwrap_err();
        assert_eq!(error.to_string(), "View 3 has no name");
    }

    #[test]
    fn only_views_files_this_version_reads_are_accepted() {
        let steps = r#"{"format":"sensor-workbench-steps","version":1,"layout":"full","steps":[]}"#;
        assert!(!Views::is_views_file(steps));
        assert_eq!(
            Views::from_json(steps).unwrap_err().to_string(),
            "This file is not a Sensor Workbench views file"
        );
        let newer = r#"{"format":"sensor-workbench-views","version":2,"views":[]}"#;
        assert!(Views::is_views_file(newer));
        assert!(Views::from_json(newer)
            .unwrap_err()
            .to_string()
            .contains("newer version"));
        // Layout, start and contexts may be left out.
        let minimal = r#"{"format":"sensor-workbench-views","version":1,
            "views":[{"name":"Notes","steps":[{"operation":"info","text":"Hi"}]}]}"#;
        let views = Views::from_json(minimal).unwrap();
        assert_eq!(views.views[0].layout, None);
        assert_eq!(views.views[0].start_from, None);
        assert_eq!(
            views.views[0].steps,
            [TableEdit::Info { text: "Hi".into() }]
        );
    }
}
