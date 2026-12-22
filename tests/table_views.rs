use sensor_workbench::{
    dataset::{edit_sources, Condition, SourceEdit, Value},
    ingest,
    model::{Config, Document, ViewPane},
    project,
    query::{view_columns, ViewIndex},
    table_view::{OwnedFilter, Sort, TableEdit, TableLayout},
};
use std::{fs, path::Path};

#[test]
fn table_views_replay_save_and_follow_dataset_revisions() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    for (folder, values) in [
        ("site-a/room-1", "100,2"),
        ("site-a/room-2", "10,30"),
        ("site-b/room-1", "999,NA"),
    ] {
        fs::create_dir_all(root.join(folder))?;
        let (first, second) = values.split_once(',').unwrap();
        fs::write(
            root.join(folder).join("particles.csv"),
            format!(
                "timestamp,pm25\n2026-01-05T07:00:00Z,{first}\n2026-01-05T07:01:00Z,{second}\n"
            ),
        )?;
    }
    let workspace = temp.path().join("workspace");
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let revision = ingest::scan_with_metadata(
        &root,
        &workspace,
        &config,
        &[],
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    let mut doc = Document::new(workspace.canonicalize()?, revision.id.clone());
    let view = doc.add_view(ViewPane::Table)?;
    let unsaved = doc.add_view(ViewPane::Table)?;
    let plot = doc.add_view(ViewPane::Figure)?;
    let field = "particle-monitor_PM2.5";
    let history = doc.table_history_mut(view)?;
    history.push(TableEdit::Columns {
        fields: Some(vec![field.into()]),
    })?;
    for (field, condition) in [
        ("site", Condition::Eq(Value::Text("site-a".into()))),
        (field, Condition::Ge(Value::Number(10.0))),
    ] {
        history.push(TableEdit::AddFilter {
            filter: OwnedFilter {
                field: field.into(),
                condition,
            },
        })?;
    }
    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: field.into(),
            descending: true,
        }),
    })?;
    history.undo();
    doc.save_table(view, "  Exposure  ", false)?;
    assert!(doc.save_table(unsaved, "Exposure", false).is_err());
    assert!(doc.save_table(view, " ", false).is_err());
    doc.table_history_mut(view)?.redo();
    doc.close_view(view)?;
    doc.select_view(unsaved);
    let path = temp.path().join("views.swb");
    project::save(&path, &doc, &revision)?;
    let (mut doc, revision, _workspace) = project::open(&path)?;
    assert_eq!(
        doc.views().iter().map(|view| view.0).collect::<Vec<_>>(),
        [0, plot]
    );
    assert_eq!(doc.active_view(), 0);
    assert_eq!(doc.saved_table_names().collect::<Vec<_>>(), ["Exposure"]);
    let view = doc.load_table("Exposure")?;
    assert_eq!(
        doc.views().last(),
        Some(&(view, "Exposure".into(), ViewPane::Table))
    );
    let history = doc.table_history_mut(view)?;
    assert_eq!(history.cursor(), 3);
    assert_eq!(history.edits().len(), 4);
    assert!(history.settings()?.sort.is_none());
    history.redo();
    let settings = history.settings()?;
    let index = ViewIndex::new(&doc.workspace, &revision, &settings)?;
    assert_eq!(index.fields(), [field]);
    assert_eq!(index.row_count(), 3);
    assert_eq!(
        index.read(&doc.workspace, &revision, 1..3)?,
        vec![vec![Value::Number(30.0)], vec![Value::Number(10.0)]],
    );
    let csv = temp.path().join("table.csv");
    index.export_csv(&doc.workspace, &revision, &csv)?;
    assert_eq!(fs::read_to_string(csv)?, format!("{field}\n100\n30\n10\n"));
    let source = revision
        .sources
        .iter()
        .find(|source| source.tags["site"] == "site-b")
        .unwrap();
    let revised = edit_sources(
        &doc.workspace,
        &revision,
        SourceEdit::SetTag {
            source: &source.key,
            name: "site",
            value: "site-a",
        },
    )?;
    let refreshed = ViewIndex::new(&doc.workspace, &revised, &settings)?;
    assert_eq!(refreshed.row_count(), 4);
    assert_eq!(
        refreshed.read(&doc.workspace, &revised, 0..1)?,
        vec![vec![Value::Number(999.0)]]
    );
    let history = doc.table_history_mut(view)?;
    history.undo();
    history.push(TableEdit::ClearFilters)?;
    // The undone step stays after the new one until the history is broken.
    assert_eq!((history.cursor(), history.edits().len()), (4, 5));
    assert_eq!(history.break_history(), 1);
    history.redo();
    assert_eq!(history.edits().len(), 4);
    assert!(history.settings()?.filters.is_empty());
    assert!(history.settings()?.sort.is_none());
    let copy = doc.load_table("Exposure")?;
    let saved = doc.table_history(copy).unwrap();
    assert_eq!(saved.cursor(), 3);
    assert_eq!(saved.settings()?.filters.len(), 2);
    assert!(saved.settings()?.sort.is_none());
    doc.save_table(view, "Exposure", true)?;
    let replaced = doc.load_table("Exposure")?;
    assert!(doc
        .table_history(replaced)
        .unwrap()
        .settings()?
        .filters
        .is_empty());
    Ok(())
}

#[test]
fn legacy_open_tables_become_explicitly_loadable() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let revision = ingest::scan(
        Path::new("demo/logs"),
        temp.path(),
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(temp.path().into(), revision.id.clone());
    let view = doc.add_view(ViewPane::Table)?;
    doc.table_history_mut(view)?.push(TableEdit::Columns {
        fields: Some(vec!["sensor".into()]),
    })?;
    let mut legacy = serde_json::to_value(&doc)?;
    legacy.as_object_mut().unwrap().remove("saved_tables");
    legacy["table_histories"] = serde_json::json!({
        view.to_string(): doc.table_history(view).unwrap()
    });
    let path = temp.path().join("legacy.swb");
    project::save(&path, &doc, &revision)?;
    rusqlite::Connection::open(&path)?.execute(
        "UPDATE project SET document = ?",
        [serde_json::to_string(&legacy)?],
    )?;
    let (mut doc, _, _workspace) = project::open(&path)?;
    assert_eq!(doc.views().len(), 1);
    assert_eq!(doc.saved_table_names().collect::<Vec<_>>(), ["Table 1"]);
    let table = doc.load_table("Table 1")?;
    assert_eq!(
        doc.table_history(table).unwrap().settings()?.fields,
        Some(vec!["sensor".into()])
    );
    Ok(())
}

#[test]
fn deleting_a_saved_table_keeps_open_tabs_and_persists_on_dataset_save() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let revision = ingest::scan(
        Path::new("demo/logs"),
        temp.path(),
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(temp.path().into(), revision.id.clone());
    let view = doc.add_view(ViewPane::Table)?;
    doc.table_history_mut(view)?.push(TableEdit::Columns {
        fields: Some(vec!["sensor".into()]),
    })?;
    doc.save_table(view, "Exposure", false)?;
    doc.save_table(0, "All records", false)?;
    let path = temp.path().join("saved.swb");
    project::save(&path, &doc, &revision)?;

    let view = doc.load_table("Exposure")?;
    doc.delete_table("Exposure")?;
    assert!(doc.delete_table("Exposure").is_err());
    assert!(doc.load_table("Exposure").is_err());
    assert_eq!(doc.active_view(), view);
    assert_eq!(
        doc.table_history(view).unwrap().settings()?.fields,
        Some(vec!["sensor".into()])
    );
    {
        let (on_disk, _, _workspace) = project::open(&path)?;
        assert_eq!(
            on_disk.saved_table_names().collect::<Vec<_>>(),
            ["All records", "Exposure"]
        );
    }
    project::save(&path, &doc, &revision)?;
    let (reopened, _, _workspace) = project::open(&path)?;
    assert_eq!(
        reopened.saved_table_names().collect::<Vec<_>>(),
        ["All records"]
    );
    Ok(())
}

#[test]
fn table_layouts_pick_columns_and_survive_save_and_load() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let logs = temp.path().join("logs/site-a");
    fs::create_dir_all(&logs)?;
    fs::write(
        logs.join("pm.csv"),
        "Serial,S-42\ntimestamp,pm25\n2026-01-05T07:00:00Z,10\n2026-01-05T07:01:00Z,20\n",
    )?;
    let schema = temp.path().join("schemas.toml");
    fs::write(
        &schema,
        r#"
tag_levels = ["site"]
[[schemas]]
id = "particles"
version = 1
timestamp = "timestamp"
sampling_seconds = 60
metadata_columns = ["operator"]

[schemas.csv]
header_row = 2
data_row = 3

[schemas.csv.header_metadata]
first_row = 1
last_row = 1
prefix = "log_"

[[schemas.fields]]
name = "pm"
source = "pm25"
kind = "number"
simplified_view = true

[[schemas.fields]]
name = "temp"
source = "temperature"
kind = "number"
optional = true
"#,
    )?;
    let workspace = temp.path().join("workspace");
    let scan = ingest::scan_with_metadata(
        &temp.path().join("logs"),
        &workspace,
        &Config::load(&schema)?,
        &[("campaign".into(), "dry".into())],
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    let mut doc = Document::new(workspace.canonicalize()?, scan.id.clone());
    let full = doc.add_table(TableLayout::Full)?;
    let simplified = doc.add_table(TableLayout::Simplified)?;
    doc.save_table(simplified, "Essential measurements", false)?;
    let revision = edit_sources(
        &doc.workspace,
        &scan,
        SourceEdit::AddTag {
            name: "participant",
        },
    )?;
    doc.revision.clone_from(&revision.id);
    let check = |doc: &Document, revision: &_, view, is_full| -> anyhow::Result<()> {
        let settings = doc.table_history(view).unwrap().settings()?;
        let index = ViewIndex::new(&doc.workspace, revision, &settings)?;
        let fields = index.fields();
        assert_eq!(
            &fields[..6],
            [
                "identifier",
                "timestamp",
                "elapsed",
                "start",
                "end",
                "length"
            ]
        );
        for name in ["site", "campaign", "participant", "particles_pm"] {
            assert!(fields.iter().any(|field| field == name), "{fields:?}");
        }
        assert!(!fields.iter().any(|field| field == "source"));
        let available = view_columns(revision, &settings).available;
        for name in ["operator", "log_Serial"] {
            assert_eq!(fields.iter().any(|field| field == name), is_full);
            assert_eq!(available.iter().any(|field| field == name), is_full);
        }
        assert_eq!(
            fields.iter().any(|field| field == "particles_temp"),
            is_full
        );
        assert_eq!(
            available.iter().any(|field| field == "particles_temp"),
            is_full
        );
        assert_eq!(available, fields);
        let rows = index.read(&doc.workspace, revision, 0..2)?;
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row[5] == Value::Duration(60_000)));
        // The time since the first reading: a minute apart.
        assert_eq!(rows[0][2], Value::Duration(0));
        assert_eq!(rows[1][2], Value::Duration(60_000));
        Ok(())
    };
    check(&doc, &revision, full, true)?;
    check(&doc, &revision, simplified, false)?;

    let ordered = vec!["particles_pm".into(), "timestamp".into()];
    doc.table_history_mut(simplified)?
        .push(TableEdit::Columns {
            fields: Some(ordered.clone()),
        })?;
    doc.save_table(simplified, "Reordered", false)?;
    let path = temp.path().join("tables.swb");
    project::save(&path, &doc, &revision)?;
    let (mut doc, revision, _workspace) = project::open(&path)?;
    let restored = doc.load_table("Essential measurements")?;
    check(&doc, &revision, restored, false)?;
    let reordered = doc.load_table("Reordered")?;
    let history = doc.table_history_mut(reordered)?;
    assert_eq!(history.settings()?.fields.as_ref(), Some(&ordered));
    history.undo();
    assert!(history.settings()?.fields.is_none());
    history.redo();
    let settings = history.settings()?;
    let view = ViewIndex::new(&doc.workspace, &revision, &settings)?;
    assert_eq!(view.fields(), ordered);
    let csv = temp.path().join("reordered.csv");
    view.export_csv(&doc.workspace, &revision, &csv)?;
    assert_eq!(
        fs::read_to_string(csv)?.lines().next(),
        Some("particles_pm,timestamp")
    );
    let mut legacy_selection = doc.table_history(restored).unwrap().settings()?;
    legacy_selection.fields = Some(vec![
        "operator".into(),
        "log_Serial".into(),
        "particles_temp".into(),
        "particles_pm".into(),
    ]);
    let view = ViewIndex::new(&doc.workspace, &revision, &legacy_selection)?;
    assert_eq!(view.fields(), ["particles_pm"]);
    legacy_selection.fields = Some(vec!["operator".into(), "log_Serial".into()]);
    let view = ViewIndex::new(&doc.workspace, &revision, &legacy_selection)?;
    assert_eq!(
        &view.fields()[..6],
        [
            "identifier",
            "timestamp",
            "elapsed",
            "start",
            "end",
            "length"
        ]
    );

    let renamed = edit_sources(
        &doc.workspace,
        &revision,
        SourceEdit::RenameTag {
            name: "operator",
            replacement: "renamed_operator",
        },
    )?;
    let options = view_columns(&renamed, &doc.table_history(restored).unwrap().settings()?);
    assert!(!options
        .available
        .iter()
        .any(|name| name == "renamed_operator"));
    Ok(())
}

#[test]
fn table_filters_support_categories_ranges_and_regex() -> anyhow::Result<()> {
    use sensor_workbench::query::{view_categories, view_range_condition};
    let temp = tempfile::tempdir()?;
    let logs = temp.path().join("logs");
    fs::create_dir(&logs)?;
    fs::write(
        logs.join("data.csv"),
        "timestamp,pm25,status\n2026-01-05T09:00:00Z,10,Good-a\n\
         2026-01-05T18:00:00Z,NA,Good-b\n2026-01-05T23:59:59.999Z,30,Other\n\
         2026-01-06T09:30:00Z,20,Good-c\n2026-01-06T12:00:00Z,25,\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &logs,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let status = "particle-monitor_Status";
    let pm = "particle-monitor_PM2.5";
    let categories = view_categories(&workspace, &revision, status)?;
    assert_eq!(categories.len(), 5);
    assert!(categories.contains(&Value::Missing));
    let mut doc = Document::new(workspace.canonicalize()?, revision.id.clone());
    let table = doc.add_table(TableLayout::Full)?;
    let count = |doc: &Document, field: &str, condition| -> anyhow::Result<usize> {
        let mut settings = doc.table_history(table).unwrap().settings()?;
        settings.filters.push(OwnedFilter {
            field: field.into(),
            condition,
        });
        Ok(ViewIndex::new(&doc.workspace, &revision, &settings)?.row_count())
    };
    assert_eq!(
        count(
            &doc,
            status,
            Condition::Categories {
                hidden: [Value::Missing, Value::Text("Other".into())].into()
            }
        )?,
        3
    );
    assert_eq!(
        count(
            &doc,
            pm,
            view_range_condition(&revision, pm, "10", "20", true, false)?
        )?,
        3
    );
    assert_eq!(
        count(
            &doc,
            "timestamp",
            view_range_condition(
                &revision,
                "timestamp",
                "2026-01-05",
                "2026-01-05",
                false,
                false
            )?
        )?,
        3
    );
    assert_eq!(
        count(
            &doc,
            "timestamp",
            view_range_condition(&revision, "timestamp", "09:00", "09:30", false, true)?
        )?,
        2
    );
    assert_eq!(
        count(
            &doc,
            "start",
            view_range_condition(&revision, "start", "09:00", "09:00", false, true)?
        )?,
        5
    );
    assert!(count(&doc, status, Condition::Regex("[".into())).is_err());
    assert!(count(&doc, pm, Condition::Regex(".*".into())).is_err());
    assert!(count(
        &doc,
        pm,
        view_range_condition(&revision, pm, "20", "10", false, false)?
    )
    .is_err());
    let negate = |condition| Condition::Negated(Box::new(condition));
    assert_eq!(
        count(
            &doc,
            status,
            Condition::SelectedCategories([Value::Missing].into())
        )?,
        1
    );
    assert_eq!(
        count(
            &doc,
            status,
            negate(Condition::SelectedCategories([Value::Missing].into()))
        )?,
        4
    );
    assert_eq!(
        count(&doc, status, negate(Condition::Regex("^Good".into())))?,
        2
    );
    assert_eq!(
        count(
            &doc,
            "start",
            negate(view_range_condition(
                &revision, "start", "09:00", "09:00", false, true
            )?)
        )?,
        0
    );
    assert_eq!(
        count(
            &doc,
            pm,
            negate(view_range_condition(
                &revision, pm, "10", "20", true, false
            )?)
        )?,
        2
    );
    let history = doc.table_history_mut(table)?;
    history.push(TableEdit::SetFilter {
        field: status.into(),
        condition: Some(Condition::Regex("^Good".into())),
    })?;
    history.push(TableEdit::SetFilter {
        field: pm.into(),
        condition: Some(view_range_condition(
            &revision, pm, "10", "20", false, false,
        )?),
    })?;
    doc.save_table(table, "Filtered", false)?;
    let path = temp.path().join("filters.swb");
    project::save(&path, &doc, &revision)?;
    let (mut loaded, revision, _workspace) = project::open(&path)?;
    let table = loaded.load_table("Filtered")?;
    let index = ViewIndex::new(
        &loaded.workspace,
        &revision,
        &loaded.table_history(table).unwrap().settings()?,
    )?;
    assert_eq!(index.row_count(), 2);
    let selected = index.set_variable(&loaded.workspace, &revision, status)?;
    assert_eq!(
        selected,
        [Value::Text("Good-a".into()), Value::Text("Good-c".into())].into()
    );
    let history = loaded.table_history_mut(table)?;
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: status.into(),
            condition: negate(Condition::SelectedCategories(
                [Value::Text("Good-a".into())].into(),
            )),
        },
    })?;
    let settings = history.settings()?;
    let narrowed = ViewIndex::new(&loaded.workspace, &revision, &settings)?;
    assert_eq!(narrowed.row_count(), 1);
    assert_eq!(
        narrowed.set_variable(&loaded.workspace, &revision, status)?,
        [Value::Text("Good-c".into())].into()
    );
    Ok(())
}

#[test]
fn table_column_edits_replay_in_order_and_persist() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::FieldKind,
        query::{table_calculation_kind, validate_view},
        records::TableIndex,
        table_view::{ColumnEdit, ColumnKind, MapRule},
    };
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("a.csv"),
        "timestamp,pm25,status\n2026-01-05T09:00:00Z,10,Good\n2026-01-05T09:30:00Z,20,Bad\n",
    )?;
    fs::write(
        root.join("b.csv"),
        "timestamp,pm25,status\n2026-01-06T09:00:00Z,30,Good\n2026-01-06T09:30:00Z,40,Good\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(workspace.canonicalize()?, revision.id.clone());
    let view = doc.add_table(TableLayout::Full)?;
    let history = doc.table_history_mut(view)?;
    let pm = "particle-monitor_PM2.5";
    let status = "particle-monitor_Status";
    let imported = TableIndex::new(&revision)?;
    let kind_of = |name| {
        let position = imported
            .columns()
            .iter()
            .position(|field| field == name)
            .unwrap();
        imported.column_kinds()[position]
    };
    assert!(kind_of(pm) == FieldKind::Number);
    assert!(kind_of(status) == FieldKind::Text);

    let column = |edit| TableEdit::ColumnValues { edit };

    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: pm.into(),
            condition: Condition::Le(Value::Number(30.0)),
        },
    })?;
    history.push(column(ColumnEdit::Add {
        name: "Adjustment".into(),
        kind: ColumnKind::Number,
    }))?;
    history.push(column(ColumnEdit::Map {
        target: "Adjustment".into(),
        rules: vec![
            MapRule {
                field: status.into(),
                condition: Condition::Regex("^Good$".into()),
                or: false,
            },
            MapRule {
                field: pm.into(),
                condition: Condition::Gt(Value::Number(20.0)),
                or: false,
            },
        ],
        when_true: Value::Number(5.0),
        otherwise: Some(Value::Number(0.0)),
    }))?;
    let expression =
        "col('particle-monitor_PM2.5') - mean(col('particle-monitor_PM2.5')) + Adjustment";
    assert_eq!(
        table_calculation_kind(&revision, &history.settings()?, expression)?,
        ColumnKind::Number
    );
    assert!(table_calculation_kind(&revision, &history.settings()?, "open('file')").is_err());
    assert!(
        table_calculation_kind(&revision, &history.settings()?, "mean(sum(Adjustment))").is_err()
    );
    history.push(column(ColumnEdit::Calculate {
        target: "Offset".into(),
        expression: expression.into(),
        kind: ColumnKind::Number,
    }))?;
    history.push(column(ColumnEdit::Calculate {
        target: "Flag".into(),
        expression: "(Offset > 0) & ~(Offset > 20) | false".into(),
        kind: ColumnKind::Boolean,
    }))?;
    history.push(TableEdit::Columns {
        fields: Some(vec![pm.into(), "Offset".into(), "Flag".into()]),
    })?;
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "Flag".into(),
            condition: Condition::SelectedCategories([Value::Bool(true)].into()),
        },
    })?;
    let settings = history.settings()?;
    validate_view(&revision, &settings)?;
    let view_index = ViewIndex::new(&doc.workspace, &revision, &settings)?;
    assert!(view_index.field_kinds() == [FieldKind::Number, FieldKind::Number, FieldKind::Boolean]);
    assert_eq!(
        view_index.read(&doc.workspace, &revision, 0..10)?,
        vec![vec![
            Value::Number(30.0),
            Value::Number(15.0),
            Value::Bool(true)
        ]]
    );
    doc.save_table(view, "Edited", false)?;
    let path = temp.path().join("edited.swb");
    project::save(&path, &doc, &revision)?;
    let (mut loaded, revision, _workspace) = project::open(&path)?;
    let view = loaded.load_table("Edited")?;
    let settings = loaded.table_history(view).unwrap().settings()?;
    let table = ViewIndex::new(&loaded.workspace, &revision, &settings)?;
    let file = temp.path().join("edited.csv");
    table.export_csv(&loaded.workspace, &revision, &file)?;
    assert_eq!(
        fs::read_to_string(file)?,
        format!("{pm},Offset,Flag\n30,15,true\n")
    );
    let history = loaded.table_history_mut(view)?;
    history.undo();
    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: "Offset".into(),
            descending: true,
        }),
    })?;
    let settings = history.settings()?;
    let table = ViewIndex::new(&loaded.workspace, &revision, &settings)?;
    assert_eq!(table.row_count(), 3);
    assert_eq!(
        table.read(&loaded.workspace, &revision, 1..2)?,
        vec![vec![
            Value::Number(20.0),
            Value::Number(0.0),
            Value::Bool(false)
        ]]
    );
    assert_eq!(
        table.read_columns(&loaded.workspace, &revision, 1..2, 1..3)?,
        vec![vec![Value::Number(0.0), Value::Bool(false)]]
    );
    assert_eq!(
        table.set_variable(&loaded.workspace, &revision, "Flag")?,
        [Value::Bool(true), Value::Bool(false)].into()
    );
    Ok(())
}

#[test]
fn row_wise_table_edits_do_not_read_parquet_during_preparation() -> anyhow::Result<()> {
    use sensor_workbench::table_view::{ColumnEdit, ColumnKind};
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("cache");
    let revision = ingest::scan(
        Path::new("demo/logs"),
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(workspace.canonicalize()?, revision.id.clone());
    let view = doc.add_table(TableLayout::Full)?;
    doc.table_history_mut(view)?.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: "Offset".into(),
            expression: "col('particle-monitor_PM2.5') + 2".into(),
            kind: ColumnKind::Number,
        },
    })?;
    let settings = doc.table_history(view).unwrap().settings()?;
    let parquet = workspace.join("parquet");
    let moved = workspace.join("test_parquet");
    fs::rename(&parquet, &moved)?;
    let prepared = ViewIndex::new(&workspace, &revision, &settings);
    fs::rename(moved, parquet)?;
    let index = prepared?;
    assert!(index.row_count() > 0);
    assert_eq!(index.fields().last().map(String::as_str), Some("Offset"));
    assert_eq!(index.read(&workspace, &revision, 0..1)?.len(), 1);
    Ok(())
}

#[test]
fn sorting_keeps_ties_in_dataset_order_and_missing_values_last() -> anyhow::Result<()> {
    use sensor_workbench::table_view::{ColumnEdit, ColumnKind, MapRule};
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("a.csv"),
        concat!(
            "timestamp,pm25,status\n",
            "2026-01-05T09:00:00Z,20,first-tie\n",
            "2026-01-05T09:10:00Z,NA,first-missing\n",
            "2026-01-05T09:20:00Z,10,low\n",
        ),
    )?;
    fs::write(
        root.join("b.csv"),
        concat!(
            "timestamp,pm25,status\n",
            "2026-01-05T09:30:00Z,20,second-tie\n",
            "2026-01-05T09:40:00Z,30,high\n",
            "2026-01-05T09:50:00Z,NA,second-missing\n",
        ),
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(workspace, revision.id.clone());
    let view = doc.add_table(TableLayout::Full)?;
    let pm = "particle-monitor_PM2.5";
    let status = "particle-monitor_Status";
    let history = doc.table_history_mut(view)?;
    history.push(TableEdit::Columns {
        fields: Some(vec![status.into()]),
    })?;
    let raw = history.settings()?;
    let raw_descending = history.settings()?;
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Add {
            name: "sort_key".into(),
            kind: ColumnKind::Number,
        },
    })?;
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Map {
            target: "sort_key".into(),
            rules: vec![MapRule {
                field: pm.into(),
                condition: Condition::Eq(Value::Number(20.0)),
                or: false,
            }],
            when_true: Value::Number(1.0),
            otherwise: None,
        },
    })?;
    let edited = history.settings()?;
    for (mut settings, field, descending, expected) in [
        (
            raw,
            pm,
            false,
            [
                "low",
                "first-tie",
                "second-tie",
                "high",
                "first-missing",
                "second-missing",
            ],
        ),
        (
            raw_descending,
            pm,
            true,
            [
                "high",
                "first-tie",
                "second-tie",
                "low",
                "first-missing",
                "second-missing",
            ],
        ),
        (
            edited,
            "sort_key",
            true,
            [
                "first-tie",
                "second-tie",
                "first-missing",
                "low",
                "high",
                "second-missing",
            ],
        ),
    ] {
        settings.sort = Some(Sort {
            field: field.into(),
            descending,
        });
        let table = ViewIndex::new(&doc.workspace, &revision, &settings)?;
        let expected: Vec<_> = expected
            .into_iter()
            .map(|name| vec![Value::Text(name.into())])
            .collect();
        assert_eq!(table.fields()[0], status);
        assert_eq!(
            table.read_columns(&doc.workspace, &revision, 0..6, 0..1)?,
            expected
        );
    }
    Ok(())
}

#[test]
fn casts_preserve_filter_order_and_replay_with_saved_views() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::FieldKind,
        table_view::{ColumnCast, ColumnEdit, TableHistory},
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("a.csv"),
        "timestamp,pm25,status\n\
         2026-01-05T00:00:00Z,1,drop\n\
         2026-01-05T00:01:00Z,2,0012\n\
         2026-01-05T00:02:00Z,3,bad\n\
         2026-01-05T00:03:00Z,4,NaN\n\
         2026-01-05T00:04:00Z,5,\n\
         2026-01-05T00:05:00Z,6,2.5e1\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let status = "particle-monitor_Status";
    let pm = "particle-monitor_PM2.5";
    let mut history = TableHistory::new(TableLayout::Full);
    let cast = |target: &str, to| TableEdit::ColumnValues {
        edit: ColumnEdit::Cast {
            target: target.into(),
            to,
        },
    };
    history.push(TableEdit::Columns {
        fields: Some(vec![status.into(), pm.into()]),
    })?;
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: status.into(),
            condition: Condition::Negated(Box::new(Condition::Eq(Value::Text("drop".into())))),
        },
    })?;
    history.push(cast(status, ColumnCast::Number))?;
    history.push(cast(pm, ColumnCast::Text))?;
    let index = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert!(index.field_kinds() == [FieldKind::Number, FieldKind::Text]);
    assert_eq!(
        index.read(&workspace, &revision, 0..5)?,
        vec![
            vec![Value::Number(12.0), Value::Text("2".into())],
            vec![Value::Missing, Value::Text("3".into())],
            vec![Value::Missing, Value::Text("4".into())],
            vec![Value::Missing, Value::Text("5".into())],
            vec![Value::Number(25.0), Value::Text("6".into())],
        ],
    );
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: status.into(),
            condition: Condition::Gt(Value::Number(20.0)),
        },
    })?;
    history.push(cast(pm, ColumnCast::Number))?;
    let mut restored: TableHistory = serde_json::from_str(&serde_json::to_string(&history)?)?;
    restored.validate()?;
    let index = ViewIndex::new(&workspace, &revision, &restored.settings()?)?;
    assert!(index.field_kinds() == [FieldKind::Number, FieldKind::Number]);
    assert_eq!(
        index.read(&workspace, &revision, 0..1)?,
        vec![vec![Value::Number(25.0), Value::Number(6.0)]]
    );
    restored.undo();
    let index = ViewIndex::new(&workspace, &revision, &restored.settings()?)?;
    assert!(index.field_kinds() == [FieldKind::Number, FieldKind::Text]);
    Ok(())
}

#[test]
fn aggregate_views_chain_casts_time_bins_post_filters_and_portable_history() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::FieldKind,
        model::{parse_time, IDENTIFIER},
        table_view::{
            Aggregation, ColumnCast, ColumnEdit, Statistic, TimeBin, TimeUnit, WINDOW_START,
        },
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("measurements.csv"),
        "timestamp,pm25,status\n\
         2026-01-05T00:00:00Z,10,001\n\
         2026-01-05T00:30:00Z,20,3\n\
         2026-01-05T01:10:00Z,90,5\n\
         2026-01-06T02:00:00Z,40,bad\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(workspace.canonicalize()?, revision.id.clone());
    let view = doc.add_table(TableLayout::Full)?;
    let history = doc.table_history_mut(view)?;
    let pm = "particle-monitor_PM2.5";
    let status = "particle-monitor_Status";
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Cast {
            target: status.into(),
            to: ColumnCast::Number,
        },
    })?;
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![IDENTIFIER.into()],
            values: vec![pm.into(), status.into()],
            statistics: vec![Statistic::Mean, Statistic::Sum, Statistic::Count],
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
    })?;
    let hourly = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert_eq!(hourly.row_count(), 3);
    assert!(hourly.field_kinds()[1] == FieldKind::Timestamp);
    assert!(hourly.field_kinds()[4] == FieldKind::Record);
    let hour = |value| Value::Timestamp(parse_time(value, None, 0).unwrap());
    let rows = hourly.read_columns(&workspace, &revision, 0..3, 1..8)?;
    assert_eq!(
        rows[0],
        vec![
            hour("2026-01-05T00:00:00Z"),
            Value::Number(15.0),
            Value::Number(30.0),
            Value::Record(2),
            Value::Number(2.0),
            Value::Number(4.0),
            Value::Record(2),
        ]
    );
    assert_eq!(
        rows[2][4..],
        [Value::Missing, Value::Number(0.0), Value::Record(0)]
    );

    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: format!("{status}_count"),
            condition: Condition::Gt(Value::Record(0)),
        },
    })?;
    // Deliberately use the previous result's datetime column, with different row weights.
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![IDENTIFIER.into()],
            values: vec![format!("{pm}_mean"), format!("{pm}_sum")],
            statistics: vec![Statistic::Mean, Statistic::Sum],
            time: Some(TimeBin {
                field: WINDOW_START.into(),
                amount: 1,
                unit: TimeUnit::Day,
            }),
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    let daily = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert_eq!(daily.row_count(), 1);
    assert_eq!(
        daily.read_columns(&workspace, &revision, 0..1, 1..6)?,
        vec![vec![
            hour("2026-01-05T00:00:00Z"),
            Value::Number(52.5),
            Value::Number(105.0),
            Value::Number(60.0),
            Value::Number(120.0)
        ]]
    );
    history.undo();
    assert_eq!(
        ViewIndex::new(&workspace, &revision, &history.settings()?)?.row_count(),
        2
    );
    history.redo();
    doc.save_table(view, "Daily summary", false)?;
    let path = temp.path().join("analysis.swb");
    project::save(&path, &doc, &revision)?;
    let (mut saved, revision, _project_workspace) = project::open(&path)?;
    let view = saved.load_table("Daily summary")?;
    let reopened = ViewIndex::new(
        &saved.workspace,
        &revision,
        &saved.table_history(view).unwrap().settings()?,
    )?;
    assert_eq!(daily.fields(), reopened.fields());
    assert_eq!(reopened.row_count(), 1);
    let output = temp.path().join("daily.csv");
    reopened.export_csv(&saved.workspace, &revision, &output)?;
    let csv = fs::read_to_string(output)?;
    assert!(csv.contains("window_start"));
    assert!(csv.contains(",52.5,105,60,120"));
    Ok(())
}

#[test]
fn grouping_keeps_missing_keys_and_supports_summary_value_edits() -> anyhow::Result<()> {
    use sensor_workbench::table_view::{
        Aggregation, ColumnEdit, ColumnKind, Statistic, TableHistory,
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("measurements.csv"),
        "timestamp,pm25,status\n2026-01-05T00:00:00Z,10,\n2026-01-05T00:30:00Z,20,Good\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut history = TableHistory::new(TableLayout::Full);
    let status = "particle-monitor_Status";
    let pm = "particle-monitor_PM2.5";
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![status.into()],
            values: vec![pm.into()],
            statistics: vec![Statistic::Min, Statistic::Max],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: "centered".into(),
            expression: format!("col('{pm}_min') - mean(col('{pm}_max'))"),
            kind: ColumnKind::Number,
        },
    })?;
    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: "centered".into(),
            descending: true,
        }),
    })?;
    let table = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert_eq!(
        table.set_variable(&workspace, &revision, status)?,
        [Value::Missing, Value::Text("Good".into())].into()
    );
    assert_eq!(
        table.read(&workspace, &revision, 0..2)?,
        vec![
            vec![
                Value::Text("Good".into()),
                Value::Number(20.0),
                Value::Number(20.0),
                Value::Number(5.0)
            ],
            vec![
                Value::Missing,
                Value::Number(10.0),
                Value::Number(10.0),
                Value::Number(-5.0)
            ]
        ]
    );
    Ok(())
}

#[test]
fn calendar_groups_screen_each_monitor_window_before_pooling() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::FieldKind,
        table_view::{
            Aggregation, CalendarComponent, CalendarGrouping, ColumnCast, ColumnEdit,
            CompletenessScreen, Statistic, TableHistory, TimeBin, TimeUnit,
        },
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("a.csv"),
        "timestamp,pm25,status\n\
         2026-01-05T00:00:00Z,10,1\n\
         2026-01-05T00:00:20Z,20,2\n\
         2026-01-05T00:00:40Z,30,3\n\
         2026-01-05T00:01:00Z,90,4\n\
         2026-01-05T00:01:00Z,99,5\n\
         2026-01-05T00:01:20Z,100,6\n\
         2026-01-05T00:02:00Z,100,1\n\
         2026-01-05T00:02:20Z,100,bad\n\
         2026-01-05T00:02:40Z,100,3\n",
    )?;
    fs::write(
        root.join("b.csv"),
        "timestamp,pm25,status\n\
         2026-01-12T00:00:00Z,50,5\n\
         2026-01-12T00:00:30Z,60,6\n\
         2026-01-12T00:01:00Z,110,1\n\
         2026-01-12T00:01:30Z,120,bad\n\
         2026-01-12T00:02:00Z,130,bad\n",
    )?;
    let workspace = temp.path().join("workspace");
    let mut revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    for source in &mut revision.sources {
        if source.path.ends_with("a.csv") {
            // Explicit cadence takes precedence over a measured gap.
            source.schema.sampling_seconds = Some(20);
            source.median_gap_ms = Some(30_000);
        } else {
            // Emulate an older dataset without stored cadence for this monitor.
            source.schema.sampling_seconds = None;
            source.median_gap_ms = None;
        }
    }

    let pm = "particle-monitor_PM2.5";
    let status = "particle-monitor_Status";
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Cast {
            target: status.into(),
            to: ColumnCast::Number,
        },
    })?;
    history.push(TableEdit::Columns {
        fields: Some(vec!["timestamp".into(), pm.into(), status.into()]),
    })?;
    let spec = |unit, minimum_percent| Aggregation {
        confidence: 95,
        time_basis: Default::default(),
        group_by: Vec::new(),
        values: vec![pm.into(), status.into()],
        statistics: vec![Statistic::Mean, Statistic::Count],
        time: None,
        calendar: Some(CalendarGrouping {
            field: "timestamp".into(),
            components: vec![CalendarComponent::Weekday, CalendarComponent::HourOfDay],
        }),
        completeness: Some(CompletenessScreen {
            interval: TimeBin {
                field: "timestamp".into(),
                amount: 1,
                unit,
            },
            minimum_percent,
        }),
        events: None,
        threshold: None,
        empty_windows: false,
    };
    history.push(TableEdit::Aggregate {
        specification: spec(TimeUnit::Minute, 100),
    })?;
    let serialized = serde_json::to_string(&history)?;
    let mut replay: TableHistory = serde_json::from_str(&serialized)?;
    let summary = ViewIndex::new(&workspace, &revision, &replay.settings()?)?;
    assert_eq!(summary.fields()[..2], ["weekday", "hour_of_day"]);
    assert!(summary.field_kinds()[..2] == [FieldKind::Record, FieldKind::Record]);
    // Each measurement is screened on its own: a bad status reading removes
    // the status of its minute, while that minute's PM2.5 still counts.
    assert_eq!(
        summary.read(&workspace, &revision, 0..2)?,
        vec![vec![
            Value::Record(0),
            Value::Record(0),
            Value::Number(70.0),
            Value::Record(10),
            Value::Number(3.4),
            Value::Record(5),
        ]]
    );
    for (unit, threshold, expected) in [(TimeUnit::Minute, 66, 13), (TimeUnit::Second, 100, 14)] {
        let mut history = history.clone();
        history.undo();
        history.push(TableEdit::Aggregate {
            specification: spec(unit, threshold),
        })?;
        let index = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        assert_eq!(
            index.read(&workspace, &revision, 0..1)?[0][3],
            Value::Record(expected)
        );
    }
    // A later calendar aggregation can use the derived integer fields as regular groups.
    let mut later = spec(TimeUnit::Second, 100);
    later.group_by = vec!["weekday".into()];
    later.values = vec![format!("{pm}_mean")];
    later.calendar = None;
    assert!(replay
        .push(TableEdit::Aggregate {
            specification: later.clone()
        })
        .is_err());
    later.completeness = None;
    replay.push(TableEdit::Aggregate {
        specification: later,
    })?;
    let chained = ViewIndex::new(&workspace, &revision, &replay.settings()?)?;
    assert_eq!(
        chained.read(&workspace, &revision, 0..1)?[0][1],
        Value::Number(70.0)
    );
    Ok(())
}

#[test]
fn calendar_hours_sort_numerically_across_groups_and_keep_their_statistics() -> anyhow::Result<()> {
    use sensor_workbench::table_view::{
        Aggregation, CalendarComponent, CalendarGrouping, Statistic, TableHistory,
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("monitor.csv"),
        "timestamp,pm25,status\n\
         2026-01-05T23:00:00Z,40,A\n\
         2026-01-05T02:00:00Z,20,A\n\
         2026-01-05T01:00:00+01:00,10,A\n\
         2026-01-05T01:00:00Z,50,B\n\
         2026-01-05T02:30:00Z,80,B\n\
         2026-01-05T10:00:00Z,35,A\n\
         2026-01-12T02:00:00Z,24,A\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let pm = "particle-monitor_PM2.5";
    let status = "particle-monitor_Status";
    let settings_for = |groups| {
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: groups,
                values: vec![pm.into()],
                statistics: vec![Statistic::Mean, Statistic::Count],
                time: None,
                calendar: Some(CalendarGrouping {
                    field: "timestamp".into(),
                    components: vec![CalendarComponent::HourOfDay],
                }),
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?;
        Ok::<_, anyhow::Error>(history)
    };
    let pooled = settings_for(Vec::new())?;
    let index = ViewIndex::new(&workspace, &revision, &pooled.settings()?)?;
    assert_eq!(
        index.read_columns(&workspace, &revision, 0..10, 0..1)?,
        [0, 1, 2, 10, 23].map(|hour| vec![Value::Record(hour)]),
    );

    let mut history = settings_for(vec![status.into()])?;
    let saved = serde_json::to_string(&history)?;
    history = serde_json::from_str(&saved)?;
    let index = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert_eq!(
        index.fields(),
        [
            status,
            "hour_of_day",
            &format!("{pm}_mean"),
            &format!("{pm}_count")
        ]
    );
    let expected = [
        ("A", 0, 10.0, 1),
        ("B", 1, 50.0, 1),
        ("A", 2, 22.0, 2),
        ("B", 2, 80.0, 1),
        ("A", 10, 35.0, 1),
        ("A", 23, 40.0, 1),
    ];
    assert_eq!(
        index.read(&workspace, &revision, 0..10)?,
        expected.map(|(group, hour, mean, count)| vec![
            Value::Text(group.into()),
            Value::Record(hour),
            Value::Number(mean),
            Value::Record(count)
        ]),
    );
    assert_eq!(
        index.read_columns(&workspace, &revision, 1..3, 1..3)?,
        vec![
            vec![Value::Record(1), Value::Number(50.0)],
            vec![Value::Record(2), Value::Number(22.0)],
        ],
    );
    let csv_path = temp.path().join("hours.csv");
    index.export_csv(&workspace, &revision, &csv_path)?;
    let csv = fs::read_to_string(csv_path)?;
    assert!(csv.contains("A,0,10,1\nB,1,50,1\nA,2,22,2\nB,2,80,1\nA,10,35,1\nA,23,40,1\n"));

    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: format!("{pm}_mean"),
            descending: true,
        }),
    })?;
    let sorted = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert_eq!(
        sorted.read_columns(&workspace, &revision, 0..1, 1..3)?,
        vec![vec![Value::Record(2), Value::Number(80.0)]],
    );
    Ok(())
}

#[test]
fn median_and_sample_std_handle_missing_values_and_small_groups() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::FieldKind,
        table_view::{Aggregation, Statistic, TableHistory},
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("monitor.csv"),
        "timestamp,pm25,status\n\
         2026-01-05T00:00:00Z,3,odd\n\
         2026-01-05T00:01:00Z,1,odd\n\
         2026-01-05T00:02:00Z,2,odd\n\
         2026-01-05T00:03:00Z,NA,odd\n\
         2026-01-05T00:04:00Z,4,even\n\
         2026-01-05T00:05:00Z,2,even\n\
         2026-01-05T00:06:00Z,7,single\n\
         2026-01-05T00:07:00Z,NA,missing\n\
         2026-01-05T00:08:00Z,10000000000000000,offset\n\
         2026-01-05T00:09:00Z,10000000000000002,offset\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;

    let pm = "particle-monitor_PM2.5";
    let status = "particle-monitor_Status";
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: vec![status.into()],
            values: vec![pm.into()],
            statistics: vec![Statistic::Median, Statistic::Std, Statistic::Count],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    let history: TableHistory = serde_json::from_str(&serde_json::to_string(&history)?)?;
    let table = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert_eq!(
        table.fields(),
        [
            status,
            &format!("{pm}_median"),
            &format!("{pm}_std"),
            &format!("{pm}_count")
        ],
    );
    assert!(table.field_kinds()[1..] == [FieldKind::Number, FieldKind::Number, FieldKind::Record]);
    use Value::{Missing, Number, Record, Text};
    assert_eq!(
        table.read(&workspace, &revision, 0..5)?,
        vec![
            vec![
                Text("even".into()),
                Number(3.0),
                Number(2.0_f64.sqrt()),
                Record(2)
            ],
            vec![Text("missing".into()), Missing, Missing, Record(0)],
            vec![Text("odd".into()), Number(2.0), Number(1.0), Record(3)],
            vec![
                Text("offset".into()),
                Number(1e16),
                Number(2.0_f64.sqrt()),
                Record(2),
            ],
            vec![Text("single".into()), Number(7.0), Missing, Record(1)],
        ],
    );
    Ok(())
}

#[test]
fn raw_numeric_summary_matches_edited_fallback_on_filtered_columns() -> anyhow::Result<()> {
    use sensor_workbench::table_view::{
        Aggregation, ColumnEdit, ColumnKind, Statistic, TableHistory,
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("monitor.csv"),
        "timestamp,pm25,temperature_c\n\
         2026-01-05T00:00:00Z,2,8\n\
         2026-01-05T00:01:00Z,NA,9\n\
         2026-01-05T00:02:00Z,4,10\n\
         2026-01-05T00:03:00Z,100,NA\n",
    )?;
    let workspace = temp.path().join("workspace");
    let revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let pm = "particle-monitor_PM2.5";
    let mut raw = TableHistory::new(TableLayout::Full);
    raw.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: pm.into(),
            condition: Condition::Range {
                min: None,
                max: Some(Value::Number(10.0)),
                include_missing: true,
                time_only: false,
            },
        },
    })?;
    let mut edited = raw.clone();
    edited.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Add {
            name: "Unused".into(),
            kind: ColumnKind::Number,
        },
    })?;
    let aggregate = TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: Vec::new(),
            values: vec![pm.into(), "particle-monitor_Temperature".into()],
            statistics: vec![
                Statistic::Count,
                Statistic::Sum,
                Statistic::Median,
                Statistic::Std,
            ],
            time: None,
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    };
    let read = |mut history: TableHistory| -> anyhow::Result<_> {
        history.push(aggregate.clone())?;
        ViewIndex::new(&workspace, &revision, &history.settings()?)?.read(
            &workspace,
            &revision,
            0..1,
        )
    };
    let actual = read(raw)?;
    assert_eq!(actual, read(edited)?);
    assert_eq!(
        actual,
        vec![vec![
            Value::Record(2),
            Value::Number(6.0),
            Value::Number(3.0),
            Value::Number(2.0_f64.sqrt()),
            Value::Record(3),
            Value::Number(27.0),
            Value::Number(9.0),
            Value::Number(1.0),
        ]]
    );
    Ok(())
}

#[test]
fn source_local_time_drives_table_plot_and_saved_calendar_aggregation() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::Dataset,
        model::parse_time,
        query::table_range_condition,
        table_view::{
            Aggregation, CalendarComponent, CalendarGrouping, Statistic, TimeBasis, TimeBin,
            TimeUnit,
        },
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    for site in ["dar", "kathmandu", "utc"] {
        fs::create_dir_all(root.join(site).join("room"))?;
        fs::write(
            root.join(site).join("room/monitor.csv"),
            "timestamp,pm25\n2026-01-04T21:30:00Z,10\n",
        )?;
    }
    let workspace = temp.path().join("workspace");
    let mut revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    for source in &mut revision.sources {
        source.source_time_zone = match source.tags["site"].as_str() {
            "dar" => Some(chrono_tz::Africa::Dar_es_Salaam),
            "kathmandu" => Some(chrono_tz::Asia::Kathmandu),
            _ => None,
        };
    }
    let utc = parse_time("2026-01-04T21:30:00Z", None, 0)?;
    let dar = parse_time("2026-01-05T00:30:00Z", None, 0)?;
    let kathmandu = parse_time("2026-01-05T03:15:00Z", None, 0)?;
    let fields = ["timestamp", "timestamp_utc"];
    let mut doc = Document::new(workspace.canonicalize()?, revision.id.clone());
    let view = doc.add_table(TableLayout::Full)?;
    let history = doc.table_history_mut(view)?;
    let mut raw = history.clone();
    raw.push(TableEdit::Columns {
        fields: Some(fields.map(str::to_owned).to_vec()),
    })?;
    raw.push(TableEdit::Sort {
        by: Some(Sort {
            field: "timestamp".into(),
            descending: false,
        }),
    })?;
    let timestamps = |values: &[i64]| {
        values
            .iter()
            .copied()
            .map(Value::Timestamp)
            .collect::<Vec<_>>()
    };
    let index = ViewIndex::new(&workspace, &revision, &raw.settings()?)?;
    assert_eq!(
        index.read(&workspace, &revision, 0..3)?,
        vec![
            timestamps(&[utc, utc]),
            timestamps(&[dar, utc]),
            timestamps(&[kathmandu, utc])
        ]
    );
    let csv = temp.path().join("table.csv");
    index.export_csv(&workspace, &revision, &csv)?;
    assert!(fs::read_to_string(csv)?.contains("2026-01-05 03:15:00.000,2026-01-04 21:30:00.000"));
    let filter = table_range_condition(
        &revision,
        &raw.settings()?,
        "timestamp",
        "00:00",
        "01:00",
        false,
        true,
    )?;
    raw.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "timestamp".into(),
            condition: filter,
        },
    })?;
    let index = ViewIndex::new(&workspace, &revision, &raw.settings()?)?;
    assert_eq!(
        index.read(&workspace, &revision, 0..3)?,
        vec![timestamps(&[dar, utc])]
    );

    let spec = Aggregation {
        confidence: 95,
        time_basis: TimeBasis::default(),
        group_by: vec!["site".into(), "room".into()],
        values: vec!["particle-monitor_PM2.5".into()],
        statistics: vec![Statistic::Mean],
        time: None,
        calendar: Some(CalendarGrouping {
            field: "timestamp".into(),
            components: vec![CalendarComponent::Weekday, CalendarComponent::HourOfDay],
        }),
        completeness: None,
        events: None,
        threshold: None,
        empty_windows: false,
    };
    history.push(TableEdit::Aggregate {
        specification: spec.clone(),
    })?;
    let run = |history: &sensor_workbench::table_view::TableHistory| -> anyhow::Result<_> {
        ViewIndex::new(&workspace, &revision, &history.settings()?)?.read(
            &workspace,
            &revision,
            0..3,
        )
    };
    let keys = |rows: Vec<Vec<Value>>| {
        rows.into_iter()
            .map(|row| row[2..4].to_vec())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        keys(run(history)?),
        vec![
            vec![Value::Record(0), Value::Record(0)],
            vec![Value::Record(0), Value::Record(3)],
            vec![Value::Record(6), Value::Record(21)],
        ]
    );
    let mut legacy = serde_json::to_value(&*history)?;
    legacy["edits"][0]["specification"]
        .as_object_mut()
        .unwrap()
        .remove("time_basis");
    assert!(keys(run(&serde_json::from_value(legacy)?)?)
        .iter()
        .all(|key| { key == &[Value::Record(6), Value::Record(21)] }));

    let mut binned = history.clone();
    binned.undo();
    let mut spec = spec;
    spec.time = Some(TimeBin {
        field: "timestamp".into(),
        amount: 1,
        unit: TimeUnit::Day,
    });
    binned.push(TableEdit::Aggregate {
        specification: spec,
    })?;
    let binned = run(&binned)?;
    assert_eq!(
        binned[0][2],
        timestamps(&[parse_time("2026-01-04T00:00:00Z", None, 0)?])[0]
    );
    assert_eq!(
        binned[1][2],
        timestamps(&[parse_time("2026-01-05T00:00:00Z", None, 0)?])[0]
    );

    doc.save_table(view, "Local hours", false)?;
    let file = temp.path().join("tables.swb");
    project::save(&file, &doc, &revision)?;
    let (mut reopened, saved_revision, _workspace) = project::open(&file)?;
    let saved_view = reopened.load_table("Local hours")?;
    let settings = reopened.table_history(saved_view).unwrap().settings()?;
    let table = ViewIndex::new(&reopened.workspace, &saved_revision, &settings)?;
    assert_eq!(
        keys(table.read(&reopened.workspace, &saved_revision, 0..3)?),
        keys(run(doc.table_history(view).unwrap())?)
    );

    let dataset = Dataset::open(&file)?;
    let query = dataset.query(&[])?;
    let rows = query.table(&fields)?.read(0..3)?;
    assert!(rows.contains(&timestamps(&[dar, utc])));
    assert!(rows.contains(&timestamps(&[kathmandu, utc])));
    let mut plotted = Vec::new();
    query.plot(&fields)?.for_each_batch(|batch| {
        plotted.extend(batch);
        Ok(())
    })?;
    assert_eq!(plotted, rows);
    assert_eq!(
        query
            .with_time_basis(TimeBasis::Utc)
            .table(&fields)?
            .read(0..3)?,
        vec![timestamps(&[utc, utc]); 3]
    );
    Ok(())
}

#[test]
fn completeness_screens_each_measurement_at_its_own_cadence() -> anyhow::Result<()> {
    use sensor_workbench::table_view::{
        Aggregation, CompletenessScreen, Statistic, TableHistory, TimeBin, TimeUnit,
    };

    // Rows every 10 s with a temperature in each and PM2.5 once a minute.
    // Temperature is missing for the last third of the second five minutes,
    // and the third five minutes has only half a minute of rows.
    let mut log = String::from("timestamp,pm25,temperature_c\n");
    for step in 0..(10 * 6 + 4) {
        let seconds = step * 10;
        let pm = if seconds % 60 == 0 {
            (seconds / 60 + 1).to_string()
        } else {
            String::new()
        };
        let temperature = if (400..500).contains(&seconds) {
            String::new()
        } else {
            "20".to_owned()
        };
        log.push_str(&format!(
            "2026-01-05T00:{:02}:{:02}Z,{pm},{temperature}\n",
            seconds / 60,
            seconds % 60
        ));
    }
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(root.join("monitor.csv"), log)?;
    let workspace = temp.path().join("workspace");
    let mut revision = ingest::scan(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    revision.sources[0].schema.sampling_seconds = Some(10);
    assert_eq!(
        revision.sources[0].field_cadence_ms.as_ref().unwrap()["PM2.5"],
        60_000
    );

    let pm = "particle-monitor_PM2.5";
    let temperature = "particle-monitor_Temperature";
    let five_minutes = || TimeBin {
        field: "timestamp".into(),
        amount: 5,
        unit: TimeUnit::Minute,
    };
    let aggregate =
        |revision: &sensor_workbench::model::Revision| -> anyhow::Result<Vec<Vec<Value>>> {
            let mut history = TableHistory::new(TableLayout::Full);
            history.push(TableEdit::Columns {
                fields: Some(vec!["timestamp".into(), pm.into(), temperature.into()]),
            })?;
            history.push(TableEdit::Aggregate {
                specification: Aggregation {
                    confidence: 95,
                    time_basis: Default::default(),
                    group_by: Vec::new(),
                    values: vec![pm.into(), temperature.into()],
                    statistics: vec![Statistic::Mean, Statistic::Count],
                    time: Some(five_minutes()),
                    calendar: None,
                    completeness: Some(CompletenessScreen {
                        interval: five_minutes(),
                        minimum_percent: 100,
                    }),
                    events: None,
                    threshold: None,
                    empty_windows: false,
                },
            })?;
            let index = ViewIndex::new(&workspace, revision, &history.settings()?)?;
            Ok(index
                .read(&workspace, revision, 0..index.row_count())?
                .into_iter()
                .map(|row| row[1..].to_vec())
                .collect())
        };
    // PM2.5 is judged by five readings expected in five minutes, not by the
    // thirty rows. The incomplete temperature is blank, its count too, while
    // that window's PM2.5 stays; the third window, incomplete for both, goes.
    assert_eq!(
        aggregate(&revision)?,
        vec![
            vec![
                Value::Number(3.0),
                Value::Record(5),
                Value::Number(20.0),
                Value::Record(30),
            ],
            vec![
                Value::Number(8.0),
                Value::Record(5),
                Value::Missing,
                Value::Missing,
            ],
        ]
    );

    // A cadence declared for the field comes before the measured one.
    let field = revision.sources[0]
        .schema
        .fields
        .iter_mut()
        .find(|field| field.name == "PM2.5")
        .unwrap();
    field.sampling_seconds = Some(30);
    // A schema change makes a new revision, which is not given the earlier
    // revision's kept results.
    revision.id.push_str("-declared");
    assert_eq!(
        aggregate(&revision)?,
        vec![vec![
            Value::Missing,
            Value::Missing,
            Value::Number(20.0),
            Value::Record(30),
        ]]
    );
    Ok(())
}

#[test]
fn local_completeness_counts_both_occurrences_of_a_repeated_hour() -> anyhow::Result<()> {
    use sensor_workbench::table_view::{
        Aggregation, CalendarComponent, CalendarGrouping, CompletenessScreen, Statistic,
        TableHistory, TimeBin, TimeUnit,
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("monitor.csv"),
        "timestamp,pm25\n\
         2026-10-25T00:00:00Z,10\n\
         2026-10-25T00:30:00Z,20\n\
         2026-10-25T01:00:00Z,30\n\
         2026-10-25T01:30:00Z,40\n\
         2026-10-25T02:00:00Z,90\n",
    )?;
    let workspace = temp.path().join("workspace");
    let mut config = Config::load(Path::new("demo/schemas.toml"))?;
    config.schemas[0].fields[0].simplified_view = true;
    let mut revision = ingest::scan_with_options(
        &root,
        &workspace,
        &config,
        ingest::ScanOptions {
            source_time_zone: Some(chrono_tz::Europe::London),
            ..Default::default()
        },
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    revision.sources[0].schema.sampling_seconds = Some(1800);
    let pm = "particle-monitor_PM2.5";
    let mut history = TableHistory::new(TableLayout::Simplified);
    history.push(TableEdit::Columns {
        fields: Some(vec!["timestamp".into(), pm.into()]),
    })?;
    history.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: Default::default(),
            group_by: Vec::new(),
            values: vec![pm.into()],
            statistics: vec![Statistic::Count, Statistic::Mean],
            time: None,
            calendar: Some(CalendarGrouping {
                field: "timestamp".into(),
                components: vec![CalendarComponent::HourOfDay],
            }),
            completeness: Some(CompletenessScreen {
                interval: TimeBin {
                    field: "timestamp".into(),
                    amount: 1,
                    unit: TimeUnit::Hour,
                },
                minimum_percent: 100,
            }),
            events: None,
            threshold: None,
            empty_windows: false,
        },
    })?;
    let table = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert_eq!(
        table.read(&workspace, &revision, 0..3)?,
        vec![vec![
            Value::Record(1),
            Value::Record(4),
            Value::Number(25.0)
        ]],
    );
    Ok(())
}

/// The hour a source's clock goes back is passed twice: source-local time
/// bins keep the two passes apart, a bin longer than the repeat holds both,
/// and a line follows the readings in real time, starting the repeated hour
/// again instead of going back and forth between the two.
#[test]
fn source_local_bins_and_lines_follow_the_clock_going_back() -> anyhow::Result<()> {
    use sensor_workbench::{
        line_plot::{prepare_plot, SeriesData},
        model::parse_time,
        plot_view::{PlotGeneral, PlotSettings, PlotType},
        table_view::{Aggregation, Statistic, TableHistory, TimeBin, TimeUnit},
    };

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir(&root)?;
    fs::write(
        root.join("monitor.csv"),
        "timestamp,pm25\n\
         2026-10-25T00:00:00Z,10\n\
         2026-10-25T00:30:00Z,20\n\
         2026-10-25T01:00:00Z,30\n\
         2026-10-25T01:30:00Z,40\n\
         2026-10-25T02:00:00Z,90\n",
    )?;
    let workspace = temp.path().join("workspace");
    let mut revision = ingest::scan_with_options(
        &root,
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
        ingest::ScanOptions {
            source_time_zone: Some(chrono_tz::Europe::London),
            ..Default::default()
        },
        &ingest::ScanCancellation::default(),
        |_| {},
    )?;
    revision.sources[0].schema.sampling_seconds = Some(1800);
    let pm = "particle-monitor_PM2.5";
    let wall = |value: &str| parse_time(value, None, 0).map(Value::Timestamp);
    let binned = |hours: u32| -> anyhow::Result<Vec<Vec<Value>>> {
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: Default::default(),
                group_by: Vec::new(),
                values: vec![pm.into()],
                statistics: vec![Statistic::Count, Statistic::Mean],
                time: Some(TimeBin {
                    field: "timestamp".into(),
                    amount: hours,
                    unit: TimeUnit::Hour,
                }),
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?;
        let table = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        table.read(&workspace, &revision, 0..10)
    };
    // Hourly: 01:00 British Summer Time, 01:00 GMT, then 02:00.
    assert_eq!(
        binned(1)?,
        [
            vec![
                wall("2026-10-25T01:00:00Z")?,
                Value::Record(2),
                Value::Number(15.0)
            ],
            vec![
                wall("2026-10-25T01:00:00Z")?,
                Value::Record(2),
                Value::Number(35.0)
            ],
            vec![
                wall("2026-10-25T02:00:00Z")?,
                Value::Record(1),
                Value::Number(90.0)
            ],
        ]
    );
    // Two-hour bins hold both passes of the hour: 00:00 to 02:00 lasted three.
    assert_eq!(
        binned(2)?,
        [
            vec![
                wall("2026-10-25T00:00:00Z")?,
                Value::Record(4),
                Value::Number(25.0)
            ],
            vec![
                wall("2026-10-25T02:00:00Z")?,
                Value::Record(1),
                Value::Number(90.0)
            ],
        ]
    );

    let plot = PlotSettings {
        general: PlotGeneral {
            plot_type: PlotType::Line,
            x: vec!["timestamp".into()],
            y: vec![pm.into()],
            rows: Vec::new(),
            marker: Vec::new(),
            color: Vec::new(),
        },
        ..PlotSettings::default()
    };
    let table = TableHistory::new(TableLayout::Full).settings()?;
    let series = prepare_plot(&workspace, &revision, &table, &plot)?;
    let SeriesData::Paths(paths) = &series[0].data else {
        panic!("a line plot draws paths");
    };
    let at = |value: &str| -> anyhow::Result<f64> { Ok(parse_time(value, None, 0)? as f64) };
    assert_eq!(
        paths[0],
        [
            (at("2026-10-25T01:00:00Z")?, Some(10.0)),
            (at("2026-10-25T01:30:00Z")?, Some(20.0)),
            (at("2026-10-25T01:00:00Z")?, None),
            (at("2026-10-25T01:00:00Z")?, Some(30.0)),
            (at("2026-10-25T01:30:00Z")?, Some(40.0)),
            (at("2026-10-25T02:00:00Z")?, Some(90.0)),
        ]
    );
    Ok(())
}

#[test]
fn aggregations_give_standard_errors_and_confidence_intervals() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::Value,
        query::ViewIndex,
        table_view::{Aggregation, Statistic, TableEdit, TableHistory, TableLayout},
    };
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("cache");
    let revision = ingest::scan(
        Path::new("demo/logs"),
        &workspace,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let pm = "particle-monitor_PM2.5";
    let aggregate = |confidence| -> anyhow::Result<(Vec<String>, Vec<Vec<Value>>)> {
        let mut history = TableHistory::new(TableLayout::Full);
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence,
                time_basis: Default::default(),
                group_by: vec!["room".into()],
                values: vec![pm.into()],
                statistics: vec![
                    Statistic::Mean,
                    Statistic::Std,
                    Statistic::Count,
                    Statistic::Se,
                    Statistic::CiLow,
                    Statistic::CiHigh,
                ],
                time: None,
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?;
        let index = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        let fields = index.fields().to_vec();
        let rows =
            index.read_columns(&workspace, &revision, 0..index.row_count(), 0..fields.len())?;
        Ok((fields, rows))
    };
    let (fields, rows) = aggregate(95)?;
    assert_eq!(
        fields,
        [
            "room".to_owned(),
            format!("{pm}_mean"),
            format!("{pm}_std"),
            format!("{pm}_count"),
            format!("{pm}_se"),
            format!("{pm}_ci95_low"),
            format!("{pm}_ci95_high"),
        ]
    );
    let number = |value: &Value| match value {
        Value::Number(number) => *number,
        Value::Record(number) => *number as f64,
        other => panic!("{other:?}"),
    };
    // The walk's GPS logger has no particle monitor readings to aggregate.
    assert_eq!(rows.last().map(|row| &row[1]), Some(&Value::Missing));
    for row in rows
        .iter()
        .filter(|row| row[0] != Value::Text("walk".into()))
    {
        let (mean, std, count, se, low, high) = (
            number(&row[1]),
            number(&row[2]),
            number(&row[3]),
            number(&row[4]),
            number(&row[5]),
            number(&row[6]),
        );
        assert!((se - std / count.sqrt()).abs() < 1e-9);
        assert!(low < mean && mean < high);
        assert!(((high - mean) - (mean - low)).abs() < 1e-9);
        // With many readings, t is close to the normal 1.96.
        assert!((high - mean) / se > 1.96 && (high - mean) / se < 2.0);
    }
    let (fields, narrower) = aggregate(80)?;
    assert_eq!(fields[5], format!("{pm}_ci80_low"));
    assert!(number(&narrower[0][6]) < number(&rows[0][6]));
    // Levels outside 50–99% are refused.
    assert!(aggregate(100).is_err());
    Ok(())
}

#[test]
fn views_can_be_renamed_and_duplicated_with_their_applied_steps() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut doc = Document::new(temp.path().to_path_buf(), "revision".into());
    let full = doc.add_table(TableLayout::Full)?;
    let coverage = doc.add_view(ViewPane::Coverage)?;
    let name = |doc: &Document, id: u64| {
        doc.views()
            .into_iter()
            .find(|(view, _, _)| *view == id)
            .map(|(_, name, _)| name)
            .unwrap()
    };

    // Renaming: trimmed, not empty, not another open view's name, and not
    // the main view.
    doc.rename_view(full, "  Hourly PM  ")?;
    assert_eq!(name(&doc, full), "Hourly PM");
    let coverage_name = name(&doc, coverage);
    assert!(doc.rename_view(full, " ").is_err());
    assert!(doc.rename_view(full, &coverage_name).is_err());
    assert!(doc.rename_view(0, "Main").is_err());
    doc.rename_view(full, "Hourly PM")?;

    // A copy keeps the applied steps up to the current one only.
    let history = doc.table_history_mut(full)?;
    for edit in [
        TableEdit::Sort {
            by: Some(Sort {
                field: "timestamp".into(),
                descending: true,
            }),
        },
        TableEdit::ClearFilters,
        TableEdit::Sort { by: None },
    ] {
        history.push(edit)?;
    }
    history.undo();
    let copy = doc.duplicate_view(full)?;
    assert_eq!(doc.active_view(), copy);
    assert_eq!(name(&doc, copy), "Hourly PM (copy)");
    let copied = doc.table_history(copy).unwrap();
    assert_eq!((copied.cursor(), copied.edits().len()), (2, 2));
    assert!(copied.settings()? == doc.table_history(full).unwrap().settings()?);
    // The original keeps its whole history.
    assert_eq!(doc.table_history(full).unwrap().edits().len(), 3);
    let second = doc.duplicate_view(full)?;
    assert_eq!(name(&doc, second), "Hourly PM (copy 2)");
    let coverage_copy = doc.duplicate_view(coverage)?;
    assert_eq!(name(&doc, coverage_copy), format!("{coverage_name} (copy)"));
    assert!(doc
        .views()
        .iter()
        .any(|(id, _, pane)| *id == coverage_copy && *pane == ViewPane::Coverage));

    // Names are recorded in the dataset, so they are kept when it is saved.
    let restored: Document = serde_json::from_str(&serde_json::to_string(&doc)?)?;
    assert_eq!(name(&restored, full), "Hourly PM");
    Ok(())
}

#[test]
fn combined_figures_are_saved_loaded_and_duplicated_as_views() -> anyhow::Result<()> {
    use sensor_workbench::{
        combined::{FigureEdit, FigureHistory, FigureOptions, FigurePart, PartLabels},
        plot_view::{PlotEdit, PlotGeneral},
    };
    let temp = tempfile::tempdir()?;
    let mut doc = Document::new(temp.path().to_path_buf(), "revision".into());
    let full = doc.add_table(TableLayout::Full)?;
    doc.table_history_mut(full)?.push(TableEdit::Plot {
        edit: PlotEdit::General {
            settings: PlotGeneral {
                x: vec!["timestamp".into()],
                y: vec!["particle-monitor_PM2.5".into()],
                ..PlotGeneral::default()
            },
        },
    })?;
    let part = FigurePart::from_history("PM", doc.table_history(full).unwrap());
    let figure = doc.add_figure(FigureHistory::combine(
        vec![part.clone(), part],
        FigureOptions::default(),
    )?)?;
    assert_eq!(doc.active_view(), figure);
    let (_, name, pane) = doc
        .views()
        .into_iter()
        .find(|view| view.0 == figure)
        .unwrap();
    assert_eq!(
        (name.as_str(), pane),
        ("Combined figure 1", ViewPane::Combined)
    );
    doc.figure_history_mut(figure)?.apply(FigureEdit::Options {
        options: FigureOptions {
            labels: PartLabels::Letters,
            ..FigureOptions::default()
        },
    })?;

    // A copy keeps the applied steps; a saved figure loads as a new tab.
    doc.figure_history_mut(figure)?.undo();
    let copy = doc.duplicate_view(figure)?;
    assert_eq!(doc.figure_history(copy).unwrap().edits().len(), 1);
    doc.figure_history_mut(figure)?.redo();
    doc.save_view(figure, "PM figure", false)?;
    assert!(doc.is_saved_figure("PM figure"));
    assert!(doc.save_view(figure, "PM figure", false).is_err());

    // Open figure tabs, like table tabs, are not kept with the dataset;
    // saved ones are.
    let path = temp.path().join("dataset.json");
    doc.save(&path)?;
    let mut restored: Document = serde_json::from_slice(&std::fs::read(&path)?)?;
    assert!(restored
        .views()
        .iter()
        .all(|view| view.2 != ViewPane::Combined));
    let loaded = restored.load_view("PM figure")?;
    let settings = restored.figure_history(loaded).unwrap().settings();
    assert_eq!(settings.parts.part_count(), 2);
    assert_eq!(settings.options.labels, PartLabels::Letters);
    restored.delete_saved_view("PM figure")?;
    assert!(!restored.is_saved_figure("PM figure"));
    Ok(())
}

#[test]
fn elapsed_is_a_duration_from_each_sources_first_reading() -> anyhow::Result<()> {
    use sensor_workbench::{
        dataset::FieldKind,
        line_plot::{column_unit, prepare_plot},
        plot_view::{PlotGeneral, PlotSettings, PlotType},
        query::{display_view_cell, table_range_condition},
        table_view::{
            Aggregation, ColumnCast, ColumnEdit, ColumnKind, Statistic, TimeBasis, TimeBin,
            TimeUnit,
        },
    };
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir_all(root.join("home/kitchen"))?;
    fs::create_dir_all(root.join("home/bedroom"))?;
    // Out of order: the first reading is not the first row.
    fs::write(
        root.join("home/kitchen/monitor.csv"),
        "timestamp,pm25\n2026-01-05T09:30:00Z,20\n2026-01-05T09:00:00Z,10\n\
         2026-01-05T10:00:00Z,30\n2026-01-05T09:15:00Z,15\n",
    )?;
    // Ten seconds, then an hour, in a source on Kathmandu time.
    fs::write(
        root.join("home/bedroom/monitor.csv"),
        "timestamp,pm25\n2026-01-06T08:00:00Z,10\n2026-01-06T08:00:10Z,20\n\
         2026-01-06T09:00:00Z,30\n",
    )?;
    let workspace = temp.path().join("workspace");
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let mut revision = ingest::scan(&root, &workspace, &config)?;
    for source in &mut revision.sources {
        if source.tags["room"] == "bedroom" {
            source.source_time_zone = Some(chrono_tz::Asia::Kathmandu);
        }
    }
    let pm = "particle-monitor_PM2.5";
    let mut doc = Document::new(workspace.canonicalize()?, revision.id.clone());
    let view = doc.add_table(TableLayout::Full)?;
    let history = doc.table_history_mut(view)?;
    // Shown by default, after the readings' time.
    let defaults = view_columns(&revision, &history.settings()?).selected;
    assert_eq!(&defaults[..3], ["identifier", "timestamp", "elapsed"]);
    history.push(TableEdit::Columns {
        fields: Some(vec!["room".into(), "elapsed".into(), pm.into()]),
    })?;
    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: "timestamp".into(),
            descending: false,
        }),
    })?;
    let column = |history: &sensor_workbench::table_view::TableHistory,
                  index: usize|
     -> anyhow::Result<Vec<Value>> {
        let view = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
        Ok(view
            .read(&workspace, &revision, 0..10)?
            .into_iter()
            .map(|row| row[index].clone())
            .collect())
    };
    const S: i64 = 1000;
    const M: i64 = 60 * S;
    let spans = |millis: &[i64]| {
        millis
            .iter()
            .map(|&ms| Value::Duration(ms))
            .collect::<Vec<_>>()
    };
    let all = spans(&[0, 15 * M, 30 * M, 60 * M, 0, 10 * S, 60 * M]);
    assert_eq!(column(history, 1)?, all);
    let index = ViewIndex::new(&workspace, &revision, &history.settings()?)?;
    assert!(index.field_kinds()[1] == FieldKind::Duration);
    // The same in UTC: elapsed time does not depend on the clock shown.
    let mut utc = history.clone();
    utc.push(TableEdit::TimeBasis {
        basis: TimeBasis::Utc,
    })?;
    assert_eq!(column(&utc, 1)?, all);
    // Filters leave the first reading where it was.
    let mut filtered = history.clone();
    filtered.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: pm.into(),
            condition: Condition::Ge(Value::Number(20.0)),
        },
    })?;
    assert_eq!(
        column(&filtered, 1)?,
        spans(&[30 * M, 60 * M, 10 * S, 60 * M])
    );
    // A range of durations.
    let range = table_range_condition(
        &revision,
        &history.settings()?,
        "elapsed",
        "0:12:00",
        "0.6h",
        false,
        false,
    )?;
    let mut ranged = filtered.clone();
    ranged.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "elapsed".into(),
            condition: range,
        },
    })?;
    assert_eq!(column(&ranged, 1)?, spans(&[30 * M]));
    assert!(table_range_condition(
        &revision,
        &history.settings()?,
        "elapsed",
        "2",
        "",
        false,
        false
    )
    .unwrap_err()
    .to_string()
    .contains("Enter a duration such as 2:30:00"));
    // A filter saved when elapsed was a number of hours still applies.
    let mut saved = filtered.clone();
    saved.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: "elapsed".into(),
            condition: Condition::Range {
                min: Some(Value::Number(0.2)),
                max: Some(Value::Number(0.6)),
                include_missing: false,
                time_only: false,
            },
        },
    })?;
    assert_eq!(column(&saved, 1)?, spans(&[30 * M]));

    // Calculations: a number from a duration by dividing by a unit.
    let calculate = |target: &str, expression: &str, kind| {
        let mut table = history.clone();
        table.push(TableEdit::ColumnValues {
            edit: ColumnEdit::Calculate {
                target: target.into(),
                expression: expression.into(),
                kind,
            },
        })?;
        table.push(TableEdit::Columns {
            fields: Some(vec!["room".into(), target.into()]),
        })?;
        Ok::<_, anyhow::Error>(table)
    };
    let minutes = calculate("Minutes", "elapsed / minutes(1)", ColumnKind::Number)?;
    assert_eq!(
        column(&minutes, 1)?,
        [0.0, 15.0, 30.0, 60.0, 0.0, 1.0 / 6.0, 60.0].map(Value::Number)
    );
    // A step saved when elapsed was hours says what to change.
    let old = column(
        &calculate("Minutes", "elapsed * 60", ColumnKind::Number)?,
        1,
    )
    .unwrap_err();
    assert!(
        format!("{old:#}").contains("elapsed / hours(1) gives hours"),
        "{old:#}"
    );
    // Durations and datetimes as results, through both evaluators.
    let later = calculate("Later", "elapsed + hours(1)", ColumnKind::Duration)?;
    assert_eq!(
        column(&later, 1)?,
        spans(&[
            60 * M,
            75 * M,
            90 * M,
            120 * M,
            60 * M,
            60 * M + 10 * S,
            120 * M
        ])
    );
    let start = calculate("First reading", "timestamp - elapsed", ColumnKind::Datetime)?;
    let starts = column(&start, 1)?;
    assert!(starts[..4].iter().all(|value| *value == starts[0]));
    assert!(matches!(starts[0], Value::Timestamp(_)));
    // Cast a duration column to hours, and back.
    let mut cast = later.clone();
    cast.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Cast {
            target: "Later".into(),
            to: ColumnCast::Number,
        },
    })?;
    assert_eq!(column(&cast, 1)?[1], Value::Number(1.25));
    cast.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Cast {
            target: "Later".into(),
            to: ColumnCast::Duration,
        },
    })?;
    assert_eq!(column(&cast, 1)?[1], Value::Duration(75 * M));

    // Shown as days and a clock, exported as hours past 24.
    let shown: Vec<_> = all
        .iter()
        .map(|value| display_view_cell("elapsed", value.clone()))
        .collect();
    assert_eq!(
        shown,
        [
            "0d 00:00:00",
            "0d 00:15:00",
            "0d 00:30:00",
            "0d 01:00:00",
            "0d 00:00:00",
            "0d 00:00:10",
            "0d 01:00:00"
        ]
    );
    let csv = temp.path().join("elapsed.csv");
    ViewIndex::new(&workspace, &revision, &history.settings()?)?
        .export_csv(&workspace, &revision, &csv)?;
    let exported = fs::read_to_string(&csv)?;
    assert!(
        exported.contains(",00:15:00,") && exported.contains(",00:00:10,"),
        "{exported}"
    );

    // Statistics of a duration are durations, apart from counts.
    let aggregate = |time: Option<TimeBin>, statistics: Vec<Statistic>, values: Vec<String>| {
        let mut summary = history.clone();
        summary.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: TimeBasis::default(),
                group_by: vec!["room".into()],
                values,
                statistics,
                time,
                calendar: None,
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?;
        Ok::<_, anyhow::Error>(summary)
    };
    let summary = aggregate(
        None,
        vec![Statistic::Max, Statistic::Mean, Statistic::Count],
        vec!["elapsed".into()],
    )?;
    let settings = summary.settings()?;
    let rows =
        ViewIndex::new(&workspace, &revision, &settings)?.read(&workspace, &revision, 0..5)?;
    let room = |name: &str| Value::Text(name.into());
    assert_eq!(
        rows,
        [
            vec![
                room("bedroom"),
                Value::Duration(60 * M),
                Value::Duration((60 * M + 10 * S) / 3),
                Value::Record(3)
            ],
            vec![
                room("kitchen"),
                Value::Duration(60 * M),
                Value::Duration(105 * M / 4),
                Value::Record(4)
            ],
        ]
    );
    assert_eq!(
        column_unit(&revision, &settings, "elapsed_max").as_deref(),
        Some("h")
    );
    assert_eq!(column_unit(&revision, &settings, "elapsed_count"), None);

    // Time bins of elapsed line sources up from their first readings.
    let bins = TimeBin {
        field: "elapsed".into(),
        amount: 30,
        unit: TimeUnit::Minute,
    };
    let binned = aggregate(
        Some(bins.clone()),
        vec![Statistic::Count, Statistic::Mean],
        vec![pm.into()],
    )?;
    let settings = binned.settings()?;
    let rows =
        ViewIndex::new(&workspace, &revision, &settings)?.read(&workspace, &revision, 0..10)?;
    let bin = |room_name: &str, start: i64, count: i64, mean: f64| {
        vec![
            room(room_name),
            Value::Duration(start),
            Value::Record(count),
            Value::Number(mean),
        ]
    };
    assert_eq!(
        rows,
        [
            bin("bedroom", 0, 2, 15.0),
            bin("bedroom", 60 * M, 1, 30.0),
            bin("kitchen", 0, 2, 12.5),
            bin("kitchen", 30 * M, 1, 20.0),
            bin("kitchen", 60 * M, 1, 30.0),
        ]
    );
    // Completeness needs the readings' own datetimes.
    let mut per_monitor = history.clone();
    let refused = per_monitor.push(TableEdit::Aggregate {
        specification: Aggregation {
            confidence: 95,
            time_basis: TimeBasis::default(),
            group_by: vec!["identifier".into()],
            values: vec![pm.into()],
            statistics: vec![Statistic::Completeness],
            time: Some(bins),
            calendar: None,
            completeness: None,
            events: None,
            threshold: None,
            empty_windows: false,
        },
    });
    assert!(format!("{:#}", refused.unwrap_err()).contains("readings' own time"));

    // A line over elapsed has a numeric X axis in hours.
    let table = history.settings()?;
    assert_eq!(
        column_unit(&revision, &table, "elapsed").as_deref(),
        Some("h")
    );
    let plot = PlotSettings {
        general: PlotGeneral {
            plot_type: PlotType::Line,
            x: vec!["elapsed".into()],
            y: vec![pm.into()],
            ..PlotGeneral::default()
        },
        ..PlotSettings::default()
    };
    let series = prepare_plot(&workspace, &revision, &table, &plot)?;
    assert!(series.iter().all(|line| !line.time_x));
    let mut xs: Vec<f64> = series
        .iter()
        .flat_map(|line| line.paths().iter().flatten().map(|point| point.0))
        .collect();
    xs.sort_by(f64::total_cmp);
    assert_eq!(xs, [0.0, 0.0, 10.0 / 3600.0, 0.25, 0.5, 1.0, 1.0]);
    // The name is reserved for it.
    let reserved = edit_sources(
        &workspace,
        &revision,
        SourceEdit::AddTag { name: "elapsed" },
    );
    assert!(reserved.is_err());
    let scan_tag = ingest::scan_with_metadata(
        &root,
        &temp.path().join("other"),
        &config,
        &[("Elapsed".into(), "x".into())],
        &ingest::ScanCancellation::default(),
        |_| {},
    );
    assert!(scan_tag.is_err());
    Ok(())
}

#[test]
fn completeness_compares_readings_with_each_monitors_cadence() -> anyhow::Result<()> {
    use sensor_workbench::{
        line_plot::column_unit,
        table_view::{
            Aggregation, CalendarComponent, CalendarGrouping, Statistic, TimeBasis, TimeBin,
            TimeUnit,
        },
    };
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("logs");
    fs::create_dir_all(root.join("home/kitchen"))?;
    fs::create_dir_all(root.join("home/bedroom"))?;
    // Every ten minutes from 09:00 to 11:50, missing 10:00 to 10:20, with a
    // blank reading at 11:20.
    let mut kitchen = String::from("timestamp,pm25,status\n");
    for step in 0..18 {
        let minute = 9 * 60 + step * 10;
        if (600..630).contains(&minute) {
            continue;
        }
        let value = if minute == 11 * 60 + 20 {
            String::new()
        } else {
            "12".into()
        };
        kitchen.push_str(&format!(
            "2026-01-05T{:02}:{:02}:00Z,{value},{}\n",
            minute / 60,
            minute % 60,
            if step % 2 == 0 { "on" } else { "off" }
        ));
    }
    fs::write(root.join("home/kitchen/monitor.csv"), kitchen)?;
    // Complete, from 09:30 to 10:20.
    let mut bedroom = String::from("timestamp,pm25,status\n");
    for step in 0..6 {
        let minute = 9 * 60 + 30 + step * 10;
        bedroom.push_str(&format!(
            "2026-01-05T{:02}:{:02}:00Z,8,on\n",
            minute / 60,
            minute % 60
        ));
    }
    fs::write(root.join("home/bedroom/monitor.csv"), bedroom)?;
    let workspace = temp.path().join("workspace");
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let mut revision = ingest::scan(&root, &workspace, &config)?;
    let pm = "particle-monitor_PM2.5";
    let aggregate = |revision: &sensor_workbench::model::Revision,
                     group_by: &[&str],
                     time: Option<TimeBin>,
                     basis: TimeBasis,
                     calendar: Option<CalendarGrouping>|
     -> anyhow::Result<(Vec<Vec<Value>>, String)> {
        let mut doc = Document::new(workspace.canonicalize()?, revision.id.clone());
        let view = doc.add_table(TableLayout::Full)?;
        let history = doc.table_history_mut(view)?;
        history.push(TableEdit::Aggregate {
            specification: Aggregation {
                confidence: 95,
                time_basis: basis,
                group_by: group_by.iter().map(|name| (*name).to_owned()).collect(),
                values: vec![pm.into()],
                statistics: vec![Statistic::Count, Statistic::Completeness],
                time,
                calendar,
                completeness: None,
                events: None,
                threshold: None,
                empty_windows: false,
            },
        })?;
        let settings = history.settings()?;
        let unit =
            column_unit(revision, &settings, &format!("{pm}_completeness")).unwrap_or_default();
        let index = ViewIndex::new(&workspace, revision, &settings)?;
        Ok((index.read(&workspace, revision, 0..50)?, unit))
    };
    let hours = || {
        Some(TimeBin {
            field: "timestamp".into(),
            amount: 1,
            unit: TimeUnit::Hour,
        })
    };
    let percent = |rows: &[Vec<Value>], column: usize| -> Vec<f64> {
        rows.iter()
            .map(|row| match row[column] {
                Value::Number(value) => (value * 100.0).round() / 100.0,
                _ => f64::NAN,
            })
            .collect()
    };
    // Hour by hour, by monitor and room: the bedroom from 09:30 is
    // complete in its first half hour; the kitchen misses half of 10:00 and
    // one reading of 11:00.
    let (rows, unit) = aggregate(
        &revision,
        &["room", "identifier"],
        hours(),
        TimeBasis::Utc,
        None,
    )?;
    assert_eq!(unit, "%");
    let rooms: Vec<_> = rows.iter().map(|row| row[0].clone()).collect();
    assert_eq!(
        rooms,
        ["bedroom", "bedroom", "kitchen", "kitchen", "kitchen"]
            .map(|room| Value::Text(room.into()))
    );
    assert_eq!(percent(&rows, 4), [100.0, 100.0, 100.0, 50.0, 83.33]);
    // Over each monitor's whole span: 14 of 18 readings.
    let (rows, _) = aggregate(&revision, &["identifier"], None, TimeBasis::Utc, None)?;
    let mut overall = percent(&rows, 2);
    overall.sort_by(f64::total_cmp);
    assert_eq!(overall, [77.78, 100.0]);
    // In the kitchen's own clock, Kathmandu (UTC+05:45): its first local
    // hour holds the quarter hour from 14:45, two readings of two.
    for source in &mut revision.sources {
        if source.tags["room"] == "kitchen" {
            source.source_time_zone = Some(chrono_tz::Asia::Kathmandu);
        }
    }
    let (rows, _) = aggregate(
        &revision,
        &["room", "identifier"],
        hours(),
        TimeBasis::SourceLocal,
        None,
    )?;
    let kitchen: Vec<_> = rows
        .iter()
        .filter(|row| row[0] == Value::Text("kitchen".into()))
        .cloned()
        .collect();
    assert_eq!(percent(&kitchen, 4)[..2], [100.0, 66.67]);
    // Rows that are not one monitor's readings have no completeness.
    let error = aggregate(&revision, &["room"], hours(), TimeBasis::Utc, None).unwrap_err();
    assert!(error.to_string().contains("group by identifier"), "{error}");
    let error = aggregate(
        &revision,
        &["identifier", "particle-monitor_Status"],
        hours(),
        TimeBasis::Utc,
        None,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("varies within a source"),
        "{error}"
    );
    let calendar = CalendarGrouping {
        field: "timestamp".into(),
        components: vec![CalendarComponent::HourOfDay],
    };
    let error = aggregate(
        &revision,
        &["identifier"],
        None,
        TimeBasis::Utc,
        Some(calendar),
    )
    .unwrap_err();
    assert!(error.to_string().contains("calendar parts"), "{error}");
    Ok(())
}

/// A calculation tried before it is added: its kind, its first values beside
/// the view's first column, and how many rows it leaves missing, here the
/// climate monitor's rows, which have no PM2.5 reading.
#[test]
fn calculations_are_previewed_before_they_are_added() -> anyhow::Result<()> {
    use sensor_workbench::{
        demo,
        query::preview_calculation,
        table_view::{ColumnKind, TableHistory, TableLayout},
    };
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let settings = TableHistory::new(TableLayout::Full).settings()?;
    let preview = preview_calculation(
        &document.workspace,
        &revision,
        &settings,
        "double",
        "col('particle-monitor_PM2.5') * 2",
        5,
    )?;
    assert_eq!(preview.kind, ColumnKind::Number);
    assert_eq!(preview.rows.len(), 5);
    assert!(preview.context.is_some());
    // Rows from the climate and GPS loggers have no particle monitor PM2.5.
    let other_rows = revision
        .sources
        .iter()
        .filter(|source| source.schema.id != "particle-monitor")
        .flat_map(|source| &source.shards)
        .map(|shard| shard.rows)
        .sum::<usize>();
    assert_eq!(preview.total, 1155);
    assert_eq!(preview.missing, other_rows);
    // The first value is the first reading doubled.
    let (_, first) = &preview.rows[0];
    assert!(first.parse::<f64>().is_ok(), "{first}");

    // A duration, and an expression that cannot be worked out, which says
    // why.
    let hours = preview_calculation(
        &document.workspace,
        &revision,
        &settings,
        "since",
        "timestamp - timestamp",
        3,
    )?;
    assert_eq!(hours.kind, ColumnKind::Duration);
    assert_eq!(hours.missing, 0);
    let error = preview_calculation(
        &document.workspace,
        &revision,
        &settings,
        "bad",
        "col('nowhere') + 1",
        3,
    )
    .unwrap_err();
    assert!(format!("{error:#}").contains("nowhere"), "{error:#}");
    Ok(())
}

#[test]
fn dataset_and_view_info_texts_are_saved_with_the_dataset() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let revision = ingest::scan(
        Path::new("demo/logs"),
        temp.path(),
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(temp.path().into(), revision.id.clone());
    // A document without info writes none, and one written before info
    // existed reads as having none.
    let json = serde_json::to_value(&doc)?;
    assert!(json.get("info").is_none());
    assert_eq!(serde_json::from_value::<Document>(json)?.info(), "");
    assert!(doc.set_info("\n  Two sites, March 2024.\nPM2.5 in µg/m³.  \n"));
    assert!(!doc.set_info("Two sites, March 2024.\nPM2.5 in µg/m³."));
    assert_eq!(doc.info(), "Two sites, March 2024.\nPM2.5 in µg/m³.");

    // A view's info text is a step: the latest one up to the history's
    // position, kept without changing the table.
    let view = doc.add_view(ViewPane::Table)?;
    let history = doc.table_history_mut(view)?;
    assert_eq!(history.info(), "");
    let note = TableEdit::Info {
        text: "Hourly means per site.".into(),
    };
    assert!(!note.changes_table());
    assert_eq!(note.label(), "Set info");
    history.push(note.clone())?;
    history.push(TableEdit::Sort {
        by: Some(Sort {
            field: "site".into(),
            descending: false,
        }),
    })?;
    history.push(TableEdit::Info {
        text: "Hourly means per site, sorted.".into(),
    })?;
    assert_eq!(history.info(), "Hourly means per site, sorted.");
    history.undo();
    assert_eq!(history.info(), "Hourly means per site.");
    history.redo();
    let cleared = TableEdit::Info {
        text: String::new(),
    };
    assert_eq!(cleared.label(), "Clear info");
    history.push(cleared)?;
    assert_eq!(history.info(), "");
    history.undo();
    // In JSON, like every other step.
    assert_eq!(
        serde_json::to_value(&note)?,
        serde_json::json!({"operation": "info", "text": "Hourly means per site."})
    );
    assert_eq!(
        serde_json::from_str::<TableEdit>(r#"{"operation":"info","text":"From JSON"}"#)?,
        TableEdit::Info {
            text: "From JSON".into()
        }
    );
    doc.save_table(view, "Hourly", false)?;

    let path = temp.path().join("info.swb");
    project::save(&path, &doc, &revision)?;
    let (mut reopened, _, _workspace) = project::open(&path)?;
    assert_eq!(reopened.info(), "Two sites, March 2024.\nPM2.5 in µg/m³.");
    let view = reopened.load_table("Hourly")?;
    assert_eq!(
        reopened.table_history(view).unwrap().info(),
        "Hourly means per site, sorted."
    );
    Ok(())
}

#[test]
fn apps_keep_their_data_with_the_dataset() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let revision = ingest::scan(
        Path::new("demo/logs"),
        &temp.path().join("cache"),
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let mut doc = Document::new(temp.path().join("cache"), revision.id.clone());
    // None is written until an app keeps some, and documents saved before
    // read as holding none.
    let json = serde_json::to_value(&doc)?;
    assert!(json.get("apps").is_none());
    assert!(serde_json::from_value::<Document>(json)?
        .app_data("odk-workbench")
        .is_none());
    doc.set_app_data("odk-workbench", serde_json::json!({ "form": "household" }));
    doc.set_app_data("other-app", serde_json::json!([1, 2]));
    let path = temp.path().join("kept.swb");
    project::save(&path, &doc, &revision)?;
    assert_eq!(project::dataset_file(&doc.workspace), None);

    let (mut opened, _, workspace) = project::open(&path)?;
    assert_eq!(
        opened.app_data("odk-workbench"),
        Some(&serde_json::json!({ "form": "household" }))
    );
    assert_eq!(
        project::dataset_file(workspace.path()),
        Some(path.canonicalize()?)
    );
    // Null removes one app's data and leaves the others'.
    opened.set_app_data("odk-workbench", serde_json::Value::Null);
    assert!(opened.app_data("odk-workbench").is_none());
    assert!(opened.app_data("other-app").is_some());
    Ok(())
}

#[test]
fn columns_can_be_put_in_an_order() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let cache = temp.path().join("cache");
    let revision = ingest::scan(
        Path::new("demo/logs"),
        &cache,
        &Config::load(Path::new("demo/schemas.toml"))?,
    )?;
    let names = |revision: &sensor_workbench::model::Revision| -> Vec<String> {
        sensor_workbench::model::DatasetColumns::new(revision)
            .schema
            .fields
            .into_iter()
            .map(|field| field.name)
            .collect()
    };
    let before = names(&revision);
    assert!(before.len() >= 6, "{before:?}");
    // The second, fourth and fifth columns, the other way round, with a
    // name that is no column and one listed twice.
    let order = [
        before[4].clone(),
        "no-such-column".to_owned(),
        before[3].clone(),
        before[1].clone(),
        before[4].clone(),
    ];
    let ordered = sensor_workbench::dataset::order_columns(&cache, &revision, &order)?;
    assert_ne!(ordered.id, revision.id);
    let mut expected = vec![before[0].clone(), before[4].clone(), before[3].clone()];
    expected.push(before[1].clone());
    expected.push(before[2].clone());
    expected.extend(before[5..].iter().cloned());
    assert_eq!(names(&ordered), expected);

    // The order is the dataset's: it is saved, and the readings are the same.
    let doc = Document::new(cache.clone(), ordered.id.clone());
    let path = temp.path().join("ordered.swb");
    project::save(&path, &doc, &ordered)?;
    let (_, opened, _workspace) = project::open(&path)?;
    assert_eq!(names(&opened), expected);
    assert_eq!(opened.sources.len(), revision.sources.len());
    Ok(())
}

#[test]
fn apps_keep_files_in_a_dataset_through_its_saves() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let cache = temp.path().join("cache");
    let config = Config::load(Path::new("demo/schemas.toml"))?;
    let revision = ingest::scan(Path::new("demo/logs"), &cache, &config)?;
    let doc = Document::new(cache.clone(), revision.id.clone());
    let path = temp.path().join("with files.swb");
    project::save(&path, &doc, &revision)?;
    assert!(project::files(&path, "odk-workbench")?.is_empty());

    let photo = vec![7_u8; 2 * 1024 * 1024 + 5];
    let written = project::write_files(
        &path,
        "odk-workbench",
        [
            Ok(("1.jpg".to_owned(), photo.clone())),
            Ok(("2.wav".to_owned(), b"RIFF".to_vec())),
        ],
    )?;
    assert_eq!(written, 2);
    project::write_files(
        &path,
        "other-app",
        [Ok(("1.jpg".to_owned(), b"x".to_vec()))],
    )?;
    let listed = project::files(&path, "odk-workbench")?;
    assert_eq!(
        listed.into_iter().collect::<Vec<_>>(),
        [
            ("1.jpg".to_owned(), photo.len() as u64),
            ("2.wav".to_owned(), 4)
        ]
    );
    assert_eq!(
        project::read_file(&path, "odk-workbench", "1.jpg")?,
        Some(photo.clone())
    );
    assert_eq!(project::read_file(&path, "odk-workbench", "3.jpg")?, None);

    // Saved again in place, as another file, or as a new revision that
    // replaces it, the files stay.
    let (mut opened, opened_revision, workspace) = project::open(&path)?;
    opened.set_info("Changed.");
    project::save(&path, &opened, &opened_revision)?;
    let copy = temp.path().join("copy.swb");
    project::save(&copy, &opened, &opened_revision)?;
    drop(workspace);
    let rescanned_cache = temp.path().join("rescanned");
    let rescanned = ingest::scan(Path::new("demo/logs"), &rescanned_cache, &config)?;
    let fresh = Document::new(rescanned_cache.clone(), rescanned.id.clone());
    project::save_keeping_files(&path, &fresh, &rescanned, Some(&path))?;
    for file in [&path, &copy] {
        assert_eq!(
            project::read_file(file, "odk-workbench", "1.jpg")?,
            Some(photo.clone()),
            "{}",
            file.display()
        );
        assert_eq!(
            project::read_file(file, "other-app", "1.jpg")?,
            Some(b"x".to_vec())
        );
    }
    // A new save of a fresh revision keeps none.
    let unrelated = temp.path().join("unrelated.swb");
    project::save(&unrelated, &fresh, &rescanned)?;
    assert!(project::files(&unrelated, "odk-workbench")?.is_empty());

    let before = std::fs::metadata(&path)?.len();
    project::remove_files(&path, "odk-workbench")?;
    assert!(project::files(&path, "odk-workbench")?.is_empty());
    assert_eq!(project::files(&path, "other-app")?.len(), 1);
    assert!(std::fs::metadata(&path)?.len() < before - 2 * 1024 * 1024);
    project::open(&path)?;
    Ok(())
}
