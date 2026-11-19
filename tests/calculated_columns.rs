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
    let evaluation = calculated::plan(revision, schemas)?;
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
    let again = calculated::plan(&revision, None)?;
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
    let stored = calculated::plan(&revision, None)?;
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
    let error = calculated::plan(&revision, Some(&calculating)).unwrap_err();
    assert!(
        error.to_string().contains("already holds entered values"),
        "{error:#}"
    );
    // Without calculations there is nothing to evaluate.
    let evaluation = calculated::plan(&revision, None)?;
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
        ("col('PM2.5') * 2", "is a measurement"),
        ("col('result') + 1", "calculated here"),
        ("col('later') + 1", "calculated later"),
        (
            "col('operator') * 2",
            "Arithmetic requires numeric operands",
        ),
        ("col('pre_weight [mg]') > 1", "must give numbers"),
        (
            "col('pre_weight [mg]') - mean(col('pre_weight [mg]'))",
            "Whole-column statistics",
        ),
        ("(col('pre_weight [mg]') * 2", "Expected \")\""),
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
