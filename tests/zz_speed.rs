//! Temporary: times the file work on each system. Not to be merged.
use rusqlite::Connection;
use sensor_workbench::{
    ingest::{
        table_import::{self, ImportFile, Role},
        ScanCancellation,
    },
    model::{self, Document},
    project,
    query::ViewIndex,
    table_view::{TableHistory, TableLayout},
};
use std::{io::Write, path::Path, time::Instant};

fn say(text: &str) {
    // Not captured by the test runner.
    writeln!(std::io::stderr(), "SPEED {} {text}", std::env::consts::OS).unwrap();
}

fn time<T>(what: &str, mut work: impl FnMut() -> T) {
    let mut times: Vec<f64> = (0..15)
        .map(|_| {
            let start = Instant::now();
            let made = work();
            let taken = start.elapsed().as_secs_f64() * 1000.0;
            drop(made);
            taken
        })
        .collect();
    times.sort_by(f64::total_cmp);
    say(&format!(
        "{what}: median {:.1} ms, worst {:.1}",
        times[7], times[14]
    ));
}

const TABLES: &str = "CREATE TABLE IF NOT EXISTS a (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS b (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS c (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS d (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS e (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS f (id TEXT PRIMARY KEY, payload TEXT NOT NULL);";

fn sqlite(before: &str, tables: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let db = Connection::open(dir.path().join("catalog.sqlite")).unwrap();
    db.execute_batch(before).unwrap();
    db.execute_batch(tables).unwrap();
    db.execute("INSERT INTO a VALUES ('x', 'y')", []).unwrap();
    dir
}

fn import(csv: &Path, cache: &Path) -> (Document, model::Revision) {
    let file = ImportFile {
        path: csv.to_owned(),
        sheet: None,
    };
    let cancel = ScanCancellation::default();
    let (_, mut plan) = table_import::read(&file, None, &cancel).unwrap();
    for column in &mut plan.columns {
        column.role = Role::Measurement;
    }
    plan.unprefixed = true;
    let revision = table_import::import(&plan, cache, &cancel).unwrap();
    let cache = cache.canonicalize().unwrap();
    (Document::new(cache, revision.id.clone()), revision)
}

#[test]
fn speed() {
    let threads = std::thread::available_parallelism().unwrap();
    say(&format!("cores {threads}"));
    let temp = tempfile::tempdir().unwrap();
    let mut next = 0;
    let mut fresh = || {
        next += 1;
        temp.path().join(format!("n{next}"))
    };
    time("make and drop a folder", || tempfile::tempdir().unwrap());
    time("write a small file", || {
        std::fs::write(fresh(), "hello").unwrap()
    });
    time("write a small file, synced", || {
        let mut file = std::fs::File::create(fresh()).unwrap();
        file.write_all(b"hello").unwrap();
        file.sync_all().unwrap();
    });
    time("persist a temporary file", || {
        let mut file = tempfile::NamedTempFile::new_in(temp.path()).unwrap();
        file.write_all(b"hello").unwrap();
        file.persist(fresh()).unwrap();
    });
    time("database of six tables, as now", || sqlite("", TABLES));
    let one = format!("BEGIN; {TABLES} COMMIT;");
    time("database, one transaction", || sqlite("", &one));
    time("database, not synced", || {
        sqlite("PRAGMA synchronous=OFF;", TABLES)
    });
    time("database, one transaction, not synced", || {
        sqlite("PRAGMA synchronous=OFF;", &one)
    });
    time("database, one, not synced, journal in memory", || {
        sqlite("PRAGMA synchronous=OFF; PRAGMA journal_mode=MEMORY;", &one)
    });

    let csv = temp.path().join("t.csv");
    std::fs::write(&csv, "home,pm\nH1,1\nH2,2\n").unwrap();
    let folder = tempfile::tempdir().unwrap();
    let mut number = 0;
    time("catalog of a new folder", || {
        number += 1;
        model::catalog(&folder.path().join(format!("c{number}"))).unwrap()
    });
    time("catalog again", || {
        model::catalog(&folder.path().join("c1")).unwrap()
    });
    time("import a small table", || {
        number += 1;
        import(&csv, &folder.path().join(format!("i{number}")))
    });
    let (document, revision) = import(&csv, &folder.path().join("saved"));
    let file = temp.path().join("t.swb");
    time("save a dataset", || {
        number += 1;
        let file = temp.path().join(format!("{number}.swb"));
        project::save(&file, &document, &revision).unwrap()
    });
    project::save(&file, &document, &revision).unwrap();
    time("open a dataset", || project::open(&file).unwrap());
    let opened = project::open(&file).unwrap();
    let settings = TableHistory::new(TableLayout::Full).settings().unwrap();
    time("prepare its table", || {
        ViewIndex::new(&opened.0.workspace, &opened.1, &settings).unwrap()
    });
    let start = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..10 {
                    project::open(&file).unwrap();
                }
            });
        }
    });
    say(&format!(
        "open 40 on 4 threads: {:.0} ms",
        start.elapsed().as_secs_f64() * 1000.0
    ));

    // A larger one, to tell file work from work on the data.
    let mut rows = String::from("home,pm\n");
    for row in 0..500_000 {
        rows += &format!("H{},{}\n", row % 5000, row % 311);
    }
    let large = temp.path().join("large.csv");
    std::fs::write(&large, rows).unwrap();
    let start = Instant::now();
    let (document, revision) = import(&large, &folder.path().join("large"));
    say(&format!("import 500,000 rows: {:?}", start.elapsed()));
    let file = temp.path().join("large.swb");
    let start = Instant::now();
    project::save(&file, &document, &revision).unwrap();
    say(&format!("save 500,000 rows: {:?}", start.elapsed()));
    time("open 500,000 rows", || project::open(&file).unwrap());
    let opened = project::open(&file).unwrap();
    time("prepare 500,000 rows", || {
        ViewIndex::new(&opened.0.workspace, &opened.1, &settings).unwrap()
    });
}
