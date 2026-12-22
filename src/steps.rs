//! A view's applied table and plot steps as a portable JSON file, so the same
//! analysis can be kept with a project, compared, or applied to another
//! dataset whose columns have the same names.
use crate::{
    line_plot::validate_plot,
    model::Revision,
    query::{table_calculation_kind, table_field_kinds, validate_view, view_columns},
    table_view::{ColumnEdit, StepContext, TableEdit, TableHistory, TableLayout},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

/// Identifies a steps file among other JSON files.
pub const FORMAT: &str = "sensor-workbench-steps";
/// The newest steps format this build reads and the one it writes.
pub const VERSION: u32 = 1;

/// The applied steps of one view, in order. Undone steps and sidebar inputs
/// are not included.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Steps {
    pub format: String,
    pub version: u32,
    /// Which columns a new view starts with.
    pub layout: TableLayout,
    pub steps: Vec<TableEdit>,
    /// Where each step was made (its sidebar section, and whether the table
    /// or the plot was shown), in step order. Optional when reading.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contexts: Vec<StepContext>,
}

impl Steps {
    pub fn from_history(history: &TableHistory) -> Self {
        Self {
            format: FORMAT.to_owned(),
            version: VERSION,
            layout: history.layout(),
            steps: history.edits()[..history.cursor()].to_vec(),
            contexts: (0..history.cursor())
                .filter_map(|index| history.context(index))
                .collect(),
        }
    }

    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)? + "\n")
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
            "This file is not a Sensor Workbench steps file"
        );
        let version = header.version.context("The steps file has no version")?;
        ensure!(
            version <= VERSION,
            "These steps were exported by a newer version of Sensor Workbench \
             (steps format {version}); this version reads format {VERSION}"
        );
        serde_json::from_str(text).context("The steps file is damaged or incomplete")
    }
}

/// The outcome of applying steps to a dataset.
pub struct Applied {
    /// A history holding every step that applied.
    pub history: TableHistory,
    /// How many steps applied, from the start.
    pub applied: usize,
    pub total: usize,
    /// Why the next step could not apply, if one failed. Later steps are not
    /// tried, because they build on it.
    pub failure: Option<String>,
    /// Plot settings that refer to columns the table does not have. The plot
    /// shows them, as it does for a view whose columns changed.
    pub plot_issues: Vec<String>,
}

impl Applied {
    pub fn is_complete(&self) -> bool {
        self.failure.is_none()
    }

    /// One line on what was applied, for a status bar or the command line.
    pub fn summary(&self) -> String {
        let mut summary = match &self.failure {
            None if self.total == 1 => "Applied the step.".to_owned(),
            None => format!("Applied all {} steps.", self.total),
            Some(failure) => format!(
                "Applied {} of {} steps. {failure}",
                self.applied, self.total
            ),
        };
        if !self.plot_issues.is_empty() {
            summary.push_str(" Plot: ");
            summary.push_str(&self.plot_issues.join(" "));
        }
        summary
    }
}

/// Apply steps one at a time, checking each against the dataset's columns
/// and the steps before it. Nothing is read from the data, so this is quick;
/// aggregations run when the table or plot is shown.
pub fn apply(steps: &Steps, revision: &Revision) -> Applied {
    apply_after(
        TableHistory::new(steps.layout),
        &steps.steps,
        &steps.contexts,
        revision,
    )
}

/// Apply steps after the applied steps of `history`, as [`apply`] does;
/// `contexts` are the new steps' own, in their order. Undone steps of
/// `history` are dropped first.
pub fn apply_after(
    mut history: TableHistory,
    steps: &[TableEdit],
    contexts: &[StepContext],
    revision: &Revision,
) -> Applied {
    history.break_history();
    let start = history.cursor();
    let mut failure = None;
    let mut applied = 0;
    for (index, step) in steps.iter().enumerate() {
        match check_step(&history, step, revision) {
            Ok(step) => {
                history.push(step).expect("a checked step applies");
                if let Some(context) = contexts.get(index) {
                    history.set_view(start + index, context.view);
                }
                applied += 1;
            }
            Err(error) => {
                failure = Some(format!(
                    "Step {} ({}) could not be applied: {error:#}",
                    index + 1,
                    step.label()
                ));
                break;
            }
        }
    }
    let plot_issues = plot_issues(&history, revision);
    Applied {
        history,
        applied,
        total: steps.len(),
        failure,
        plot_issues,
    }
}

/// Plot settings that refer to columns the history's table does not have.
/// Only a plot the steps set up is checked: a view without plot steps has
/// no axes to report on.
pub(crate) fn plot_issues(history: &TableHistory, revision: &Revision) -> Vec<String> {
    let plot = history.plot_settings();
    (plot.general != Default::default())
        .then(|| history.settings().ok())
        .flatten()
        .and_then(|settings| {
            let fields = view_columns(revision, &settings).selected;
            let kinds = table_field_kinds(revision, &settings, &fields).ok()?;
            let issues = validate_plot(&fields, &kinds, &plot);
            Some(issues.general.into_iter().chain(issues.grouping).collect())
        })
        .unwrap_or_default()
}

/// Check the history's next step against the dataset, as Redo applies it:
/// None when there is no step to redo, or the step ready to apply, or why it
/// no longer fits after the steps before it.
pub fn next_step(history: &TableHistory, revision: &Revision) -> Option<Result<TableEdit>> {
    let step = history.edits().get(history.cursor())?;
    Some(check_step(history, step, revision))
}

/// Redo steps until one does not fit, or there are none left; returns how
/// many were redone, and why the next could not be, if one could not.
pub fn redo_all(history: &mut TableHistory, revision: &Revision) -> (usize, Option<anyhow::Error>) {
    redo_steps(history, revision, usize::MAX)
}

/// Redo up to `limit` steps, stopping at one that does not fit.
pub fn redo_steps(
    history: &mut TableHistory,
    revision: &Revision,
    limit: usize,
) -> (usize, Option<anyhow::Error>) {
    let mut redone = 0;
    while redone < limit {
        let Some(step) = next_step(history, revision) else {
            break;
        };
        match step.and_then(|step| history.redo_as(step)) {
            Ok(()) => redone += 1,
            Err(error) => return (redone, Some(error)),
        }
    }
    (redone, None)
}

/// A step checked against the dataset's columns and the history's applied
/// steps, with a calculation's result type worked out again.
pub(crate) fn check_step(
    history: &TableHistory,
    step: &TableEdit,
    revision: &Revision,
) -> Result<TableEdit> {
    let settings = history.settings()?;
    // A calculation's result type is worked out from the columns it reads,
    // which may differ in this dataset.
    let step = match step {
        TableEdit::ColumnValues {
            edit: ColumnEdit::Calculate {
                target, expression, ..
            },
        } => TableEdit::ColumnValues {
            edit: ColumnEdit::Calculate {
                target: target.clone(),
                expression: expression.clone(),
                kind: table_calculation_kind(revision, &settings, expression)?,
            },
        },
        step => step.clone(),
    };
    let mut next = history.clone();
    next.break_history();
    next.push(step.clone())?;
    let settings = next.settings()?;
    validate_view(revision, &settings)?;
    let fields = view_columns(revision, &settings).selected;
    table_field_kinds(revision, &settings, &fields)?;
    Ok(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dataset::{Condition, Value},
        ingest,
        model::Config,
        plot_view::{PlotEdit, PlotGeneral, PlotType},
        query::ViewIndex,
        table_view::{Aggregation, ColumnKind, OwnedFilter, Sort, Statistic, TimeBin, TimeUnit},
    };
    use std::path::Path;

    const PM: &str = "particle-monitor_PM2.5";

    fn steps() -> Vec<TableEdit> {
        vec![
            TableEdit::AddFilter {
                filter: OwnedFilter {
                    field: PM.into(),
                    condition: Condition::Gt(Value::Number(5.0)),
                },
            },
            TableEdit::ColumnValues {
                edit: ColumnEdit::Calculate {
                    target: "double".into(),
                    expression: format!("col('{PM}') * 2"),
                    // Deliberately wrong: importing works the type out again.
                    kind: ColumnKind::Text,
                },
            },
            TableEdit::Aggregate {
                specification: Aggregation {
                    confidence: 95,
                    time_basis: Default::default(),
                    group_by: vec!["room".into()],
                    values: vec![PM.into(), "double".into()],
                    statistics: vec![Statistic::Mean, Statistic::Count],
                    time: Some(TimeBin {
                        field: "timestamp".into(),
                        amount: 1,
                        unit: TimeUnit::Hour,
                    }),
                    calendar: None,
                    completeness: None,
                    events: None,
                    threshold: None,
                    empty_windows: false,
                },
            },
            TableEdit::Sort {
                by: Some(Sort {
                    field: format!("{PM}_mean"),
                    descending: true,
                }),
            },
            TableEdit::Plot {
                edit: PlotEdit::General {
                    settings: PlotGeneral {
                        plot_type: PlotType::Line,
                        x: vec!["window_start".into()],
                        y: vec![format!("{PM}_mean")],
                        rows: Vec::new(),
                        marker: Vec::new(),
                        color: Vec::new(),
                    },
                },
            },
        ]
    }

    #[test]
    fn steps_round_trip_and_apply_to_a_dataset() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let mut history = TableHistory::new(TableLayout::Full);
        for step in steps() {
            let step = match step {
                TableEdit::ColumnValues {
                    edit:
                        ColumnEdit::Calculate {
                            target, expression, ..
                        },
                } => TableEdit::ColumnValues {
                    edit: ColumnEdit::Calculate {
                        target,
                        expression,
                        kind: ColumnKind::Number,
                    },
                },
                step => step,
            };
            history.push(step)?;
        }
        // An undone step is not exported.
        history.push(TableEdit::ClearFilters)?;
        history.undo();

        history.set_view(1, crate::table_view::StepView::Plot);
        let exported = Steps::from_history(&history);
        assert_eq!(exported.steps.len(), 5);
        // Each step's section and view travel with it.
        assert_eq!(exported.contexts.len(), 5);
        assert_eq!(
            exported.contexts[1].section,
            crate::table_view::StepSection::CalculateValues
        );
        assert_eq!(exported.contexts[1].view, crate::table_view::StepView::Plot);
        let json = exported.to_json()?;
        assert!(json.contains("\"format\": \"sensor-workbench-steps\""));
        let read = Steps::from_json(&json)?;
        assert_eq!(read, exported);

        let mut wrong_kind = read.clone();
        wrong_kind.steps = steps();
        for steps in [read, wrong_kind] {
            let applied = apply(&steps, &revision);
            assert!(applied.is_complete(), "{}", applied.summary());
            assert_eq!((applied.applied, applied.total), (5, 5));
            assert!(applied.plot_issues.is_empty());
            assert!(applied.history.settings()? == history.settings()?);
            assert_eq!(applied.history.plot_settings(), history.plot_settings());
            if !steps.contexts.is_empty() {
                assert_eq!(applied.history.context(1), history.context(1));
            }
        }
        let table = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        assert!(table.row_count() > 0);
        Ok(())
    }

    #[test]
    fn steps_stop_at_the_first_that_does_not_fit_the_dataset() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let mut steps = Steps {
            format: FORMAT.into(),
            version: VERSION,
            layout: TableLayout::Full,
            steps: self::steps(),
            contexts: Vec::new(),
        };
        // Another dataset might name its monitor's column differently.
        if let TableEdit::Aggregate { specification } = &mut steps.steps[2] {
            specification.values[0] = "lascar_CO".into();
        }
        let applied = apply(&steps, &revision);
        assert_eq!((applied.applied, applied.total), (2, 5));
        let failure = applied.failure.as_deref().unwrap();
        assert!(
            failure.starts_with("Step 3 (Aggregate 2 value columns)"),
            "{failure}"
        );
        assert!(failure.contains("lascar_CO"), "{failure}");
        assert_eq!(applied.history.cursor(), 2);

        // A plot of a column the table lacks is reported, not refused.
        let mut steps = Steps {
            steps: self::steps()[..2].to_vec(),
            ..steps
        };
        steps.steps.push(TableEdit::Plot {
            edit: PlotEdit::General {
                settings: PlotGeneral {
                    plot_type: PlotType::Line,
                    x: vec!["timestamp".into()],
                    y: vec!["missing".into()],
                    rows: Vec::new(),
                    marker: Vec::new(),
                    color: Vec::new(),
                },
            },
        });
        let applied = apply(&steps, &revision);
        assert!(applied.is_complete());
        assert!(!applied.plot_issues.is_empty());
        Ok(())
    }

    #[test]
    fn redo_stops_at_a_step_that_no_longer_fits_until_it_is_fixed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let workspace = temp.path().join("cache");
        let revision = ingest::scan(
            Path::new("demo/logs"),
            &workspace,
            &Config::load(Path::new("demo/schemas.toml"))?,
        )?;
        let calculate = |target: &str, expression: String| TableEdit::ColumnValues {
            edit: ColumnEdit::Calculate {
                target: target.into(),
                expression,
                kind: ColumnKind::Number,
            },
        };
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(calculate("double", format!("col('{PM}') * 2")))?;
        history.push(TableEdit::Sort {
            by: Some(Sort {
                field: "double".into(),
                descending: true,
            }),
        })?;
        history.undo();
        history.undo();
        // Aggregating first leaves no PM column for the calculation to read.
        let mut aggregate = self::steps()[2].clone();
        if let TableEdit::Aggregate { specification } = &mut aggregate {
            specification.values = vec![PM.into()];
        }
        history.push(aggregate)?;
        validate_view(&revision, &history.settings()?)?;
        assert_eq!(history.edits().len(), 3);
        let error = next_step(&history, &revision).unwrap().unwrap_err();
        assert!(format!("{error:#}").contains(PM), "{error:#}");
        let (redone, failure) = redo_all(&mut history, &revision);
        assert_eq!(redone, 0);
        assert!(failure.is_some());
        assert_eq!((history.cursor(), history.edits().len()), (1, 3));

        // A step that puts the column back lets both redo.
        history.push(calculate(PM, format!("col('{PM}_mean')")))?;
        if let Err(error) = next_step(&history, &revision).unwrap() {
            panic!("{error:#}");
        }
        let (redone, failure) = redo_all(&mut history, &revision);
        assert!(failure.is_none(), "{failure:?}");
        assert_eq!(redone, 2);
        assert_eq!(history.cursor(), history.edits().len());
        assert!(next_step(&history, &revision).is_none());
        let settings = history.settings()?;
        assert_eq!(settings.sort.unwrap().field, "double");
        validate_view(&revision, &history.settings()?)?;
        Ok(())
    }

    #[test]
    fn only_steps_files_this_version_reads_are_accepted() {
        let error = |text: &str| Steps::from_json(text).unwrap_err().to_string();
        assert!(error("{").contains("not valid JSON"));
        assert!(error(r#"{"version": 1}"#).contains("not a Sensor Workbench steps file"));
        assert!(
            error(r#"{"format": "sensor-workbench-steps", "version": 99}"#)
                .contains("newer version")
        );
        assert!(
            error(r#"{"format": "sensor-workbench-steps", "version": 1}"#)
                .contains("damaged or incomplete")
        );
    }
}
