use sensor_workbench::{
    calculated,
    dataset::{edit_sources, SourceEdit},
    ingest,
    model::*,
};
use std::{fs, path::Path};

const LOG: &str = "PARAMETER,VALUE,UNITS/NOTES\n\
Runtime,24,(Hr)\n\
timestamp,pm25\n\
2026-01-05T00:00:00Z,1\n\
2026-01-05T00:00:30Z,2\n";

const GRAVIMETRIC: &str = "[[calculated_columns]]\n\
name = \"gravimetric\"\n\
expression = \"(col('post_weight [mg]') - col('pre_weight [mg]')) / col('sampled volume [m3]') * 1000\"\n\
unit = \"ug*m^-3\"\n\
[[calculated_columns]]\n\
name = \"runtime_minutes\"\n\
expression = \"col('Runtime') * 60\"\n";

fn schema(calculated: &str) -> String {
    format!(
        "id = \"upas\"\nversion = 1\ntimestamp = \"timestamp\"\n\
         metadata_columns = [\"operator\", [\"pre_weight [mg]\", \"number\", \"mg\"], \
         [\"post_weight [mg]\", \"number\", \"mg\"], [\"sampled volume [m3]\", \"number\", \"m3\"]]\n\
         {calculated}\n\
         [csv]\nheader_row = 3\ndata_row = 4\n\
         [csv.header_metadata]\nfirst_row = 2\ninclude = [\"Runtime\"]\ncolumns = [[\"Runtime\", \"number\", \"h\"]]\n\
         [[fields]]\nname = \"PM2.5\"\nsource = \"pm25\"\nkind = \"number\"\n\
         [[fields]]\nname = \"Runtime\"\nsource = \"Runtime\"\nkind = \"number\"\noptional = true\n"
    )
}

fn config(dir: &Path, name: &str, calculated: &str) -> anyhow::Result<Config> {
    let folder = dir.join(name);
    fs::create_dir_all(&folder)?;
    fs::write(folder.join("upas.toml"), schema(calculated))?;
    Config::load(&folder)
}

fn scan(dir: &Path, config: &Config) -> anyhow::Result<(std::path::PathBuf, Revision)> {
    let root = dir.join("logs");
    for site in ["site-a", "site-b"] {
        fs::create_dir_all(root.join(site))?;
        fs::write(root.join(site).join("log.csv"), LOG)?;
    }
    let cache = dir.join("cache");
    let revision = ingest::scan(
        &root,
        &cache,
        &config.clone().with_folder_tag_levels("site")?,
    )?;
    assert!(revision.issues.is_empty(), "{:?}", revision.issues);
    Ok((cache, revision))
}

fn value<'a>(revision: &'a Revision, site: &str, name: &str) -> &'a str {
    revision
        .sources
        .iter()
        .find(|source| source.tags["site"] == site)
        .unwrap()
        .tags[name]
        .as_str()
}

fn evaluate(
    cache: &Path,
    revision: &Revision,
    schemas: Option<&Config>,
) -> anyhow::Result<(Revision, calculated::Evaluation)> {
    let evaluation = calculated::plan(cache, revision, schemas)?;
    let assignments: Vec<_> = evaluation
        .assignments
        .iter()
        .map(|(key, name, value)| (key.as_str(), name.as_str(), value.as_str()))
        .collect();
    let revision = edit_sources(
        cache,
        revision,
        SourceEdit::Calculate {
            definitions: &evaluation.definitions,
            assignments: &assignments,
        },
    )?;
    Ok((revision, evaluation))
}

#[test]
fn calculated_columns_fill_in_at_scan_and_on_evaluation() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let config = config(temp.path(), "schemas", GRAVIMETRIC)?;
    let (cache, revision) = scan(temp.path(), &config)?;

    // At scan, header metadata is known but the weights are not entered yet.
    // Runtime is also a measurement name; the header row's value is used.
    assert_eq!(value(&revision, "site-a", "runtime_minutes"), "1440");
    assert_eq!(value(&revision, "site-a", "gravimetric"), "");
    let source = &revision.sources[0];
    assert_eq!(source.tag_types["gravimetric"].kind, Kind::Number);
    assert_eq!(source.tag_info["gravimetric"], "ug*m^-3");
    let columns = DatasetColumns::new(&revision);
    let field = columns
        .schema
        .fields
        .iter()
        .find(|field| field.name == "gravimetric")
        .unwrap();
    assert_eq!(
        (&field.kind, field.unit.as_str()),
        (&Kind::Number, "ug*m^-3")
    );
    let ordered = revision.ordered_tags();
    let position = |name: &str| ordered.iter().position(|tag| tag == name).unwrap();
    assert!(position("sampled volume [m3]") < position("gravimetric"));

    // Weights entered later, as by metadata CSV import; one volume is zero.
    let keys: Vec<_> = revision
        .sources
        .iter()
        .map(|source| source.key.clone())
        .collect();
    let site = |key: &str| {
        revision
            .sources
            .iter()
            .find(|source| source.key == key)
            .unwrap()
            .tags["site"]
            .clone()
    };
    let mut entered = Vec::new();
    for key in &keys {
        let volume = if site(key) == "site-a" { "1.44" } else { "0" };
        for (name, value) in [
            ("pre_weight [mg]", "10.0"),
            ("post_weight [mg]", "10.5"),
            ("sampled volume [m3]", volume),
        ] {
            entered.push((key.as_str(), name, value));
        }
    }
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &entered,
        },
    )?;
    let (revision, evaluation) = evaluate(&cache, &revision, None)?;
    assert_eq!(evaluation.columns, ["gravimetric", "runtime_minutes"]);
    assert_eq!(
        (evaluation.sources, evaluation.values, evaluation.blank),
        (2, 3, 1)
    );
    let gravimetric: f64 = value(&revision, "site-a", "gravimetric").parse()?;
    assert!((gravimetric - 0.5 / 1.44 * 1000.0).abs() < 1e-9);
    // Dividing by a zero volume gives no value.
    assert_eq!(value(&revision, "site-b", "gravimetric"), "");
    assert!(evaluation.summary().contains("Save dataset"));

    // Evaluating again changes nothing.
    let again = calculated::plan(&cache, &revision, None)?;
    assert!(!again.changes(), "{:?}", again.assignments);
    assert!(again.summary().contains("No values changed"));

    // A blank input is reported.
    let blank = [(keys[0].as_str(), "pre_weight [mg]", "")];
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &blank,
        },
    )?;
    let (revision, evaluation) = evaluate(&cache, &revision, None)?;
    assert_eq!(evaluation.missing["pre_weight [mg]"], 1);
    assert!(evaluation.summary().contains("pre_weight [mg] in 1"));

    // A calculation added to the schema file after scanning applies without a
    // rescan, and is then saved with the sources.
    let updated = self::config(
        temp.path(),
        "updated",
        &format!(
            "{GRAVIMETRIC}[[calculated_columns]]\nname = \"runtime_days\"\n\
             expression = \"col('runtime_minutes') / 1440\"\nunit = \"d\"\n"
        ),
    )?;
    let (revision, evaluation) = evaluate(&cache, &revision, Some(&updated))?;
    assert!(evaluation.from_schemas);
    assert_eq!(
        evaluation.new_columns,
        [("runtime_days".to_owned(), "d".to_owned())]
    );
    assert_eq!(value(&revision, "site-b", "runtime_days"), "1");
    assert_eq!(revision.sources[0].schema.calculated_columns.len(), 3);
    assert!(DatasetColumns::new(&revision)
        .schema
        .fields
        .iter()
        .any(|field| field.name == "runtime_days" && field.kind == Kind::Number));
    let stored = calculated::plan(&cache, &revision, None)?;
    assert!(!stored.changes());

    // Removing a calculated column removes its calculation.
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::RemoveTag {
            name: "runtime_days",
        },
    )?;
    assert_eq!(revision.sources[0].schema.calculated_columns.len(), 2);
    Ok(())
}

#[test]
fn calculations_do_not_overwrite_entered_values() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let config = config(temp.path(), "schemas", "")?;
    let (cache, revision) = scan(temp.path(), &config)?;
    let key = revision.sources[0].key.clone();
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &["gravimetric"],
            assignments: &[(key.as_str(), "gravimetric", "12.5")],
        },
    )?;
    let calculating = self::config(temp.path(), "calculating", GRAVIMETRIC)?;
    let error = calculated::plan(&cache, &revision, Some(&calculating)).unwrap_err();
    assert!(
        error.to_string().contains("already holds entered values"),
        "{error:#}"
    );
    // Without calculations there is nothing to evaluate.
    let evaluation = calculated::plan(&cache, &revision, None)?;
    assert!(evaluation.columns.is_empty() && !evaluation.changes());
    assert!(evaluation
        .summary()
        .contains("No calculated columns are defined"));
    Ok(())
}

#[test]
fn schemas_with_unusable_calculations_are_refused() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    for (index, (expression, expected)) in [
        ("col('PM2.5') > 2", "must give numbers"),
        ("col('result') + 1", "calculated here"),
        ("col('later') + 1", "calculated later"),
        (
            "col('operator') * 2",
            "Arithmetic requires numeric operands",
        ),
        ("col('pre_weight [mg]') > 1", "must give numbers"),
        (
            "col('PM2.5') - mean(col('PM2.5'))",
            "cannot use statistics such as mean()",
        ),
        ("mean(mean(col('PM2.5')))", "cannot be nested"),
        ("(col('pre_weight [mg]') * 2", "Expected \")\""),
        ("if(col('PM2.5') > 2, true, false)", "must give numbers"),
        ("if(col('PM2.5'), 1, 2)", "true/false condition"),
        ("if(col('PM2.5') > 2, 1, col('operator'))", "must be alike"),
        ("if(col('PM2.5') > 2, 1)", "if expects three values"),
        ("col('operator') == 1", "Compare values of compatible types"),
    ]
    .into_iter()
    .enumerate()
    {
        let calculated = format!(
            "[[calculated_columns]]\nname = \"result\"\nexpression = \"{expression}\"\n\
             [[calculated_columns]]\nname = \"later\"\nexpression = \"1\"\n"
        );
        let error = config(temp.path(), &format!("schemas-{index}"), &calculated).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(expected), "{expression}: {message}");
        assert!(
            message.contains("Calculated column \"result\" in schema upas"),
            "{message}"
        );
    }
    let clash = "[[calculated_columns]]\nname = \"operator\"\nexpression = \"1\"\n";
    let error = config(temp.path(), "clash", clash).unwrap_err();
    assert!(format!("{error:#}").contains("repeats a metadata column name"));
    Ok(())
}

#[test]
fn calculations_on_measurements_give_a_value_per_reading() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::{Condition, Value},
        line_plot,
        plot_view::{PlotGeneral, PlotSettings, PlotType},
        query::ViewIndex,
        table_view::{
            Aggregation, OwnedFilter, Sort, Statistic, TableEdit, TableHistory, TableLayout,
        },
    };
    let temp = tempfile::tempdir()?;
    let calculations = "[[calculated_columns]]\nname = \"corrected\"\n\
        expression = \"col('PM2.5') * col('sampled volume [m3]')\"\nunit = \"ug\"\n\
        simplified_view = true\n\
        [[calculated_columns]]\nname = \"doubled\"\nexpression = \"col('corrected') * 2\"\n\
        [[calculated_columns]]\nname = \"runtime_minutes\"\nexpression = \"col('Runtime') * 60\"\n";
    let config = self::config(temp.path(), "schemas", calculations)?;
    let schema = &config.schemas[0];
    assert_eq!(calculated::per_reading(schema), [true, true, false]);
    let (cache, revision) = scan(temp.path(), &config)?;

    // Per-reading columns are measurement columns, not metadata.
    let source = &revision.sources[0];
    assert!(!source.tags.contains_key("corrected"));
    assert_eq!(source.tags["runtime_minutes"], "1440");
    let columns = DatasetColumns::new(&revision);
    let field = |name: &str| {
        columns
            .schema
            .fields
            .iter()
            .find(|field| field.name == name)
    };
    let corrected = field("upas_corrected").expect("calculated measurement column");
    assert_eq!(
        (&corrected.kind, corrected.unit.as_str()),
        (&Kind::Number, "ug")
    );
    assert!(corrected.simplified_view);
    assert!(field("upas_doubled").is_some());
    assert!(field("corrected").is_none());

    let read = |revision: &Revision, history: &TableHistory| -> anyhow::Result<Vec<Vec<Value>>> {
        let index = ViewIndex::new(&cache, revision, &history.settings()?)?;
        let fields = index.fields().to_vec();
        let wanted: Vec<_> = ["upas_PM2.5", "upas_corrected", "upas_doubled"]
            .iter()
            .filter_map(|name| fields.iter().position(|field| field == name))
            .collect();
        let rows = index.read_columns(&cache, revision, 0..index.row_count(), 0..fields.len())?;
        Ok(rows
            .into_iter()
            .map(|row| wanted.iter().map(|&column| row[column].clone()).collect())
            .collect())
    };
    let full = TableHistory::new(TableLayout::Full);
    // The volume is not entered yet, so nothing can be calculated.
    let rows = read(&revision, &full)?;
    assert_eq!(rows.len(), 4);
    assert!(rows
        .iter()
        .all(|row| row[1] == Value::Missing && row[2] == Value::Missing));

    // Entering the volume changes the readings at once, without evaluating.
    let keys: Vec<_> = revision
        .sources
        .iter()
        .map(|source| source.key.clone())
        .collect();
    let volumes: Vec<_> = keys
        .iter()
        .zip(["1.5", "2"])
        .map(|(key, volume)| (key.as_str(), "sampled volume [m3]", volume))
        .collect();
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &volumes,
        },
    )?;
    let mut rows = read(&revision, &full)?;
    rows.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let numbers = |rows: &[Vec<Value>]| -> Vec<Vec<f64>> {
        rows.iter()
            .map(|row| {
                row.iter()
                    .map(|value| match value {
                        Value::Number(number) => *number,
                        other => panic!("{other:?}"),
                    })
                    .collect()
            })
            .collect()
    };
    assert_eq!(
        numbers(&rows),
        [
            [1.0, 1.5, 3.0],
            [1.0, 2.0, 4.0],
            [2.0, 3.0, 6.0],
            [2.0, 4.0, 8.0]
        ]
    );

    // Filters and sorting use the calculated readings.
    let mut filtered = TableHistory::new(TableLayout::Full);
    filtered.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "upas_corrected".into(),
            condition: Condition::Gt(Value::Number(2.5)),
        },
    })?;
    filtered.push(TableEdit::Sort {
        by: Some(Sort {
            field: "upas_corrected".into(),
            descending: true,
        }),
    })?;
    assert_eq!(
        numbers(&read(&revision, &filtered)?),
        [[2.0, 4.0, 8.0], [2.0, 3.0, 6.0]]
    );

    // Table calculations and filters on calculated values can use it.
    let mut edited = TableHistory::new(TableLayout::Full);
    edited.push(TableEdit::ColumnValues {
        edit: sensor_workbench::table_view::ColumnEdit::Calculate {
            target: "plus_one".into(),
            expression: "col('upas_corrected') + 1".into(),
            kind: sensor_workbench::table_view::ColumnKind::Number,
        },
    })?;
    edited.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "plus_one".into(),
            condition: Condition::Ge(Value::Number(4.0)),
        },
    })?;
    let index = ViewIndex::new(&cache, &revision, &edited.settings()?)?;
    assert_eq!(index.row_count(), 2);

    // A Simplified table starts with it.
    let simplified = ViewIndex::new(
        &cache,
        &revision,
        &TableHistory::new(TableLayout::Simplified).settings()?,
    )?;
    assert!(simplified
        .fields()
        .iter()
        .any(|field| field == "upas_corrected"));

    // Aggregations read it like any measurement.
    let mut aggregated = TableHistory::new(TableLayout::Full);
    aggregated.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec!["site".into()],
            values: vec!["upas_corrected".into()],
            statistics: vec![Statistic::Mean, Statistic::Count],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    let index = ViewIndex::new(&cache, &revision, &aggregated.settings()?)?;
    let rows = index.read_columns(&cache, &revision, 0..index.row_count(), 0..3)?;
    let means: Vec<_> = rows.iter().map(|row| row[1].clone()).collect();
    assert_eq!(means, [Value::Number(2.25), Value::Number(3.0)]);

    // And line plots draw it.
    let plot = PlotSettings {
        general: PlotGeneral {
            plot_type: PlotType::Line,
            x: vec!["timestamp".into()],
            y: vec!["upas_corrected".into()],
            rows: Vec::new(),
            marker: Vec::new(),
            color: Vec::new(),
        },
        ..PlotSettings::default()
    };
    let series = line_plot::prepare_plot(&cache, &revision, &full.settings()?, &plot)?;
    let points: usize = series
        .iter()
        .flat_map(|series| series.paths())
        .map(Vec::len)
        .sum();
    assert_eq!(points, 4);

    // Evaluate columns stores only the per-source values, and says which
    // columns are computed per reading.
    let evaluation = calculated::plan(&cache, &revision, None)?;
    assert_eq!(evaluation.columns, ["runtime_minutes"]);
    assert_eq!(evaluation.reading_columns, ["corrected", "doubled"]);
    assert!(evaluation.summary().contains("computed per reading"));
    Ok(())
}

#[test]
fn per_reading_calculations_added_after_scanning_need_no_rescan() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let config = self::config(temp.path(), "schemas", "")?;
    let (cache, revision) = scan(temp.path(), &config)?;
    let updated = self::config(
        temp.path(),
        "updated",
        "[[calculated_columns]]\nname = \"tenfold\"\nexpression = \"col('PM2.5') * 10\"\n",
    )?;
    let (revision, evaluation) = evaluate(&cache, &revision, Some(&updated))?;
    assert!(evaluation.columns.is_empty());
    assert_eq!(evaluation.reading_columns, ["tenfold"]);
    assert!(DatasetColumns::new(&revision)
        .schema
        .fields
        .iter()
        .any(|field| field.name == "upas_tenfold"));
    let index = sensor_workbench::query::ViewIndex::new(
        &cache,
        &revision,
        &sensor_workbench::table_view::TableHistory::new(
            sensor_workbench::table_view::TableLayout::Full,
        )
        .settings()?,
    )?;
    let column = index
        .fields()
        .iter()
        .position(|field| field == "upas_tenfold")
        .unwrap();
    let rows = index.read_columns(
        &cache,
        &revision,
        0..index.row_count(),
        0..index.fields().len(),
    )?;
    let mut values: Vec<_> = rows
        .iter()
        .map(|row| match row[column] {
            sensor_workbench::dataset::Value::Number(number) => number,
            ref other => panic!("{other:?}"),
        })
        .collect();
    values.sort_by(f64::total_cmp);
    assert_eq!(values, [10.0, 10.0, 20.0, 20.0]);

    // A per-reading column cannot share its name with a measurement.
    let clash = "[[calculated_columns]]\nname = \"PM2.5\"\nexpression = \"col('PM2.5') * 10\"\n";
    let error = self::config(temp.path(), "clash", clash).unwrap_err();
    assert!(format!("{error:#}").contains("share its name with a measurement"));
    Ok(())
}

#[test]
fn statistics_of_readings_give_a_value_per_source() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::Value,
        query::ViewIndex,
        table_view::{TableHistory, TableLayout},
    };
    let temp = tempfile::tempdir()?;
    // A gravimetric correction: the filter's concentration over the
    // monitor's mean reading, applied to every reading.
    let calculations = "[[calculated_columns]]\nname = \"factor\"\n\
        expression = \"col('sampled volume [m3]') / mean(col('PM2.5'))\"\n\
        [[calculated_columns]]\nname = \"corrected\"\n\
        expression = \"col('PM2.5') * col('factor')\"\n\
        [[calculated_columns]]\nname = \"readings\"\nexpression = \"count(col('PM2.5'))\"\n\
        [[calculated_columns]]\nname = \"range\"\n\
        expression = \"max(col('PM2.5')) - min(col('PM2.5'))\"\n\
        [[calculated_columns]]\nname = \"total_corrected\"\n\
        expression = \"sum(col('corrected'))\"\n";
    let config = self::config(temp.path(), "schemas", calculations)?;
    assert_eq!(
        calculated::per_reading(&config.schemas[0]),
        [false, true, false, false, false]
    );
    let (cache, revision) = scan(temp.path(), &config)?;
    // At scan the readings are known, but not the volume.
    assert_eq!(value(&revision, "site-a", "readings"), "2");
    assert_eq!(value(&revision, "site-a", "range"), "1");
    assert_eq!(value(&revision, "site-a", "factor"), "");
    assert_eq!(value(&revision, "site-a", "total_corrected"), "");

    let keys: Vec<_> = revision
        .sources
        .iter()
        .map(|source| source.key.clone())
        .collect();
    let volumes: Vec<_> = keys
        .iter()
        .map(|key| (key.as_str(), "sampled volume [m3]", "3"))
        .collect();
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &volumes,
        },
    )?;
    let (revision, evaluation) = evaluate(&cache, &revision, None)?;
    assert_eq!(
        evaluation.columns,
        ["factor", "readings", "range", "total_corrected"]
    );
    assert_eq!(evaluation.reading_columns, ["corrected"]);
    // The mean reading is 1.5, so the factor is 3 / 1.5.
    assert_eq!(value(&revision, "site-a", "factor"), "2");
    // A statistic of a per-reading column uses the factor just calculated:
    // (1 + 2) * 2.
    assert_eq!(value(&revision, "site-b", "total_corrected"), "6");

    // The per-reading column uses the stored factor.
    let index = ViewIndex::new(
        &cache,
        &revision,
        &TableHistory::new(TableLayout::Full).settings()?,
    )?;
    let column = index
        .fields()
        .iter()
        .position(|field| field == "upas_corrected")
        .unwrap();
    let rows = index.read_columns(
        &cache,
        &revision,
        0..index.row_count(),
        0..index.fields().len(),
    )?;
    let mut corrected: Vec<_> = rows.iter().map(|row| row[column].clone()).collect();
    corrected.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(corrected, [2.0, 2.0, 4.0, 4.0].map(Value::Number));
    Ok(())
}

#[test]
fn calculations_can_choose_values_with_if() -> anyhow::Result<()> {
    use sensor_workbench::{dataset::Value, query::ViewIndex, table_view::TableHistory};
    let temp = tempfile::tempdir()?;
    let calculations = "[[calculated_columns]]\nname = \"operator_runtime\"\n\
        expression = \"if(col('operator') == 'bof', col('Runtime') * 60, 0)\"\n\
        [[calculated_columns]]\nname = \"volume_or_default\"\n\
        expression = \"if(is_missing(col('sampled volume [m3]')), 1, col('sampled volume [m3]'))\"\n\
        [[calculated_columns]]\nname = \"safe_ratio\"\n\
        expression = \"if(col('sampled volume [m3]') == 0, -1, 1 / col('sampled volume [m3]'))\"\n\
        [[calculated_columns]]\nname = \"high\"\n\
        expression = \"if(col('PM2.5') > 1, col('PM2.5') * col('volume_or_default'), 0)\"\n";
    let config = self::config(temp.path(), "schemas", calculations)?;
    assert_eq!(
        calculated::per_reading(&config.schemas[0]),
        [false, false, false, true]
    );
    let (cache, revision) = scan(temp.path(), &config)?;
    // No operator yet: a missing condition gives a missing result.
    assert_eq!(value(&revision, "site-a", "operator_runtime"), "");
    assert_eq!(value(&revision, "site-a", "volume_or_default"), "1");

    // Text compares exactly, so "Bof" is not "bof". The zero volume takes the
    // chosen value instead of failing on the division in the other one.
    let keys: Vec<_> = ["site-a", "site-b"]
        .iter()
        .map(|site| {
            let source = revision.sources.iter().find(|s| s.tags["site"] == *site);
            source.unwrap().key.clone()
        })
        .collect();
    let entered = [
        (keys[0].as_str(), "operator", "bof"),
        (keys[1].as_str(), "operator", "Bof"),
        (keys[0].as_str(), "sampled volume [m3]", "2"),
        (keys[1].as_str(), "sampled volume [m3]", "0"),
    ];
    let revision = edit_sources(
        &cache,
        &revision,
        SourceEdit::SetMetadata {
            new_columns: &[],
            assignments: &entered,
        },
    )?;
    let (revision, _) = evaluate(&cache, &revision, None)?;
    assert_eq!(value(&revision, "site-a", "operator_runtime"), "1440");
    assert_eq!(value(&revision, "site-b", "operator_runtime"), "0");
    assert_eq!(value(&revision, "site-a", "volume_or_default"), "2");
    assert_eq!(value(&revision, "site-b", "volume_or_default"), "0");
    assert_eq!(value(&revision, "site-a", "safe_ratio"), "0.5");
    assert_eq!(value(&revision, "site-b", "safe_ratio"), "-1");

    // Per reading: PM2.5 is 1 then 2 in each log.
    let history = TableHistory::new(sensor_workbench::table_view::TableLayout::Full);
    let index = ViewIndex::new(&cache, &revision, &history.settings()?)?;
    let fields = index.fields().to_vec();
    let column = |name: &str| fields.iter().position(|field| field == name).unwrap();
    let (site, high) = (column("site"), column("upas_high"));
    let mut rows: Vec<_> = index
        .read_columns(&cache, &revision, 0..index.row_count(), 0..fields.len())?
        .into_iter()
        .map(|row| (row[site].clone(), row[high].clone()))
        .collect();
    rows.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let text = |s: &str| Value::Text(s.into());
    assert_eq!(
        rows,
        [
            (text("site-a"), Value::Number(0.0)),
            (text("site-a"), Value::Number(4.0)),
            (text("site-b"), Value::Number(0.0)),
            (text("site-b"), Value::Number(0.0)),
        ]
    );
    Ok(())
}
