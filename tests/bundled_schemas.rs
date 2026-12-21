//! The schemas built into the app: every one loads and validates, and a
//! logfile of each newly bundled monitor is recognised by its columns.
use sensor_workbench::{ingest, model::*};

#[test]
fn every_bundled_schema_loads() -> anyhow::Result<()> {
    let config = Config::for_scan(None, true)?;
    let schemas: Vec<_> = config
        .schemas
        .iter()
        .map(|schema| (schema.id.as_str(), schema.version))
        .collect();
    assert_eq!(
        schemas,
        [
            ("lascar", 1),
            ("lcm", 1),
            ("lcm", 2),
            ("purpleair", 1),
            ("sums", 1),
            ("upas", 1),
            ("upas", 2),
        ]
    );
    assert_eq!(config.tag_levels, ["setting", "stand", "monitor"]);
    Ok(())
}

#[test]
fn lascar_and_lcm_v2_logs_scan_with_their_bundled_schemas() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let cache = tempfile::tempdir()?;
    let folder = root.path().join("home/kitchen/one");
    std::fs::create_dir_all(&folder)?;
    std::fs::write(
        folder.join("lascar.csv"),
        "Time,CO(ppm),Serial Number,Sensor Life Expiry,Overrange Exposure\n\
         2026-11-02 06:00:00,1.5,012345,2028-01-01,0\n\
         2026-11-02 06:00:10,2,,,\n\
         2026-11-02 06:00:20,2.5\n",
    )?;
    std::fs::write(
        folder.join("oes1.csv"),
        "id,device_id,type,sample_timestamp,pm1_matter2p5,pm2_matter2p5,s1_temperature\n\
         1,D1,oes1,2026-11-02 06:00:00+03:00,12.5,13,24.1\n\
         2,D1,oes1,2026-11-02 06:05:00+03:00,14,15.5,24.3\n",
    )?;
    let config = Config::for_scan(None, true)?;
    let revision = ingest::scan(root.path(), cache.path(), &config)?;
    let mut found: Vec<_> = revision
        .sources
        .iter()
        .map(|source| {
            (
                source.schema.id.as_str(),
                source.schema.version,
                source.shards.iter().map(|shard| shard.rows).sum::<usize>(),
                source.shards[0].min.expect("scanned readings have times"),
            )
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            // 06:00 UTC, as the schema's default.
            ("lascar", 1, 3, 1_793_599_200_000),
            // 06:00 at UTC+3 is 03:00 UTC.
            ("lcm", 2, 2, 1_793_588_400_000),
        ],
        "{:?}",
        revision.issues
    );
    Ok(())
}

#[test]
fn each_bundled_schema_comes_with_its_file_to_copy() -> anyhow::Result<()> {
    let files = Config::bundled_files()?;
    let named: Vec<_> = files
        .iter()
        .map(|(schema, file, _)| (schema.id.as_str(), schema.version, *file))
        .collect();
    assert_eq!(
        named,
        [
            ("lascar", 1, "lascar.toml"),
            ("lcm", 1, "lcm.toml"),
            ("lcm", 2, "lcm-v2.toml"),
            ("purpleair", 1, "purpleair.toml"),
            ("sums", 1, "sums.toml"),
            ("upas", 1, "upas.toml"),
            ("upas", 2, "upas-v2.toml"),
        ]
    );
    // A saved copy is a custom schema that loads as the bundled one.
    let folder = tempfile::tempdir()?;
    for (schema, file, text) in &files {
        let path = folder.path().join(file);
        std::fs::write(&path, text)?;
        let copy = Config::load(&path)?;
        assert_eq!(copy.schemas.len(), 1);
        assert_eq!(
            serde_json::to_value(&copy.schemas[0])?,
            serde_json::to_value(schema)?
        );
        std::fs::remove_file(&path)?;
    }
    Ok(())
}
