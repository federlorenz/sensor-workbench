//! Tables exported as Parquet keep their columns' types and values.
use polars::prelude::{DataType, ParquetReader, SerReader, TimeUnit};
use sensor_workbench::{
    dataset::{Condition, Value},
    demo,
    model::IDENTIFIER,
    query::ViewIndex,
    table_view::{ColumnEdit, ColumnKind, OwnedFilter, TableEdit, TableHistory, TableLayout},
};

const PM: &str = "particle-monitor_PM2.5";

#[test]
fn exported_tables_keep_types_and_values() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let (document, revision) = demo::open(temp.path())?;
    let workspace = &document.workspace;
    let mut history = TableHistory::new(TableLayout::Full);
    history.push(TableEdit::ColumnValues {
        edit: ColumnEdit::Calculate {
            target: "high".into(),
            expression: format!("col('{PM}') > 15"),
            kind: ColumnKind::Boolean,
        },
    })?;
    history.push(TableEdit::Columns {
        fields: Some(
            [IDENTIFIER, "timestamp", "elapsed", "site", PM, "high"]
                .map(String::from)
                .to_vec(),
        ),
    })?;
    let index = ViewIndex::new(workspace, &revision, &history.settings()?)?;
    let path = temp.path().join("table.parquet");
    index.export_parquet(workspace, &revision, &path)?;
    let frame = ParquetReader::new(std::fs::File::open(&path)?).finish()?;
    assert_eq!(frame.height(), 1155);
    let types: Vec<DataType> = frame.dtypes();
    assert_eq!(
        types,
        [
            DataType::String,
            DataType::Datetime(TimeUnit::Milliseconds, None),
            DataType::Duration(TimeUnit::Milliseconds),
            DataType::String,
            DataType::Float64,
            DataType::Boolean,
        ]
    );
    let names: Vec<&str> = frame
        .get_column_names()
        .iter()
        .map(|n| n.as_str())
        .collect();
    assert_eq!(
        names,
        [IDENTIFIER, "timestamp", "elapsed", "site", PM, "high"]
    );
    // Every value as the table has it.
    let rows = index.read(workspace, &revision, 0..960)?;
    let timestamps = frame.column("timestamp")?.datetime()?.clone();
    let elapsed = frame.column("elapsed")?.duration()?.clone();
    let pm = frame.column(PM)?.f64()?.clone();
    let high = frame.column("high")?.bool()?.clone();
    let site = frame.column("site")?.str()?.clone();
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row[1], Value::Timestamp(timestamps.get(index).unwrap()));
        assert_eq!(row[2], Value::Duration(elapsed.get(index).unwrap()));
        assert_eq!(row[3], Value::Text(site.get(index).unwrap().into()));
        match row[4] {
            Value::Number(value) => assert_eq!(pm.get(index), Some(value)),
            _ => assert_eq!(pm.get(index), None, "a blank stays blank"),
        }
        match row[5] {
            Value::Bool(value) => assert_eq!(high.get(index), Some(value)),
            _ => assert_eq!(high.get(index), None),
        }
    }

    // A table filtered to nothing is an empty file with its columns.
    history.push(TableEdit::AddFilter {
        filter: OwnedFilter {
            field: PM.into(),
            condition: Condition::Ge(Value::Number(1e9)),
        },
    })?;
    let empty = ViewIndex::new(workspace, &revision, &history.settings()?)?;
    empty.export_parquet(workspace, &revision, &path)?;
    let frame = ParquetReader::new(std::fs::File::open(&path)?).finish()?;
    assert_eq!((frame.height(), frame.width()), (0, 6));
    Ok(())
}
