use super::*;
use std::path::PathBuf;
fn memory() -> DuckDbDriver {
    DuckDbDriver::open(
        Settings {
            path: ":memory:".into(),
            ..Default::default()
        },
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap()
}
fn setup(db: &mut DuckDbDriver, sql: &str) {
    db.conn.execute_batch(sql).unwrap();
}
fn request() -> Browse {
    Browse {
        table: "\"main\".\"items\"".into(),
        ..Default::default()
    }
}
#[test]
fn all_rows_filters_sort_and_empty_formats_ignore_browse_page() {
    let mut db = memory();
    setup(
        &mut db,
        "CREATE TABLE items(id INT PRIMARY KEY,label VARCHAR); INSERT INTO items SELECT range, '日本' FROM range(1200)",
    );
    let dir = tempfile::tempdir().unwrap();
    let flag = db.cancel.clone();
    let browse = Browse {
        offset: 1000,
        limit: 5,
        sort: Some(("id".into(), true)),
        filter_column: Some("label".into()),
        filter: "日本".into(),
        ..request()
    };
    for format in [ExportFormat::Csv, ExportFormat::Json, ExportFormat::Sql] {
        let path = dir.path().join(format!("full-{format:?}.txt"));
        db.export_table(&path, &browse, &flag, format).unwrap();
        let output = std::fs::read_to_string(&path).unwrap();
        match format {
            ExportFormat::Csv => {
                let rows = ::csv::Reader::from_reader(output.as_bytes())
                    .records()
                    .map(Result::unwrap)
                    .collect::<Vec<_>>();
                assert_eq!(rows.len(), 1200);
                assert_eq!(&rows[0][0], "1199");
                assert_eq!(&rows[1199][0], "0");
            }
            ExportFormat::Json => {
                let rows: serde_json::Value = serde_json::from_str(&output).unwrap();
                assert_eq!(rows.as_array().unwrap().len(), 1200);
                assert_eq!(rows[0]["id"], 1199);
            }
            ExportFormat::Sql => assert_eq!(output.matches("INSERT INTO").count(), 1200),
            _ => unreachable!(),
        }
    }
    let filtered = Browse {
        filters: vec![filters::Filter {
            enabled: true,
            column: "id".into(),
            operator: ">=".into(),
            value: "1190".into(),
        }],
        ..browse.clone()
    };
    let filtered_path = dir.path().join("filtered.json");
    db.export_table(&filtered_path, &filtered, &flag, ExportFormat::Json)
        .unwrap();
    let filtered_rows: serde_json::Value =
        serde_json::from_slice(&std::fs::read(filtered_path).unwrap()).unwrap();
    assert_eq!(filtered_rows.as_array().unwrap().len(), 10);
    assert_eq!(filtered_rows[9]["id"], 1190);
    setup(&mut db, "DELETE FROM items");
    for (format, expected) in [
        (ExportFormat::Csv, "\"id\",\"label\"\n"),
        (ExportFormat::Json, "[\n\n]\n"),
    ] {
        let path = dir.path().join("empty.txt");
        db.export_table(&path, &request(), &flag, format).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
    }
}
#[test]
fn sql_roundtrip_preserves_decimal_blob_nul_text_and_omits_generated() {
    let mut db = memory();
    setup(
        &mut db,
        "CREATE TABLE items(id BIGINT PRIMARY KEY,amount DECIMAL(38,8),payload BLOB,label VARCHAR,doubled BIGINT GENERATED ALWAYS AS(id*2)); INSERT INTO items(id,amount,payload,label) VALUES(1,123456789012345678901234567890.12345678,from_hex('00FF4142'),decode(from_hex('61C3BC0062275C'))),(2,NULL,NULL,NULL)",
    );
    let before = db
        .run("SELECT * FROM items ORDER BY id", false, BYTE_LIMIT)
        .unwrap()
        .rows;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rows.sql");
    let flag = db.cancel.clone();
    db.export_table(&path, &request(), &flag, ExportFormat::Sql)
        .unwrap();
    let sql = std::fs::read_to_string(&path).unwrap();
    assert!(sql.contains("from_hex("));
    assert!(!sql.contains("\"doubled\""));
    assert!(!sql.contains("OVERRIDING"));
    setup(&mut db, "DELETE FROM items");
    setup(&mut db, &sql);
    assert_eq!(
        db.run("SELECT * FROM items ORDER BY id", false, BYTE_LIMIT)
            .unwrap()
            .rows,
        before
    );
    let json = dir.path().join("rows.json");
    db.export_table(&json, &request(), &flag, ExportFormat::Json)
        .unwrap();
    let rows: serde_json::Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    assert_eq!(rows[0]["amount"], "123456789012345678901234567890.12345678");
    assert_eq!(rows[0]["payload"], serde_json::json!([0, 255, 65, 66]));
}
#[test]
fn interruption_and_bad_rows_leave_existing_destination_and_session_usable() {
    let mut db = memory();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keep.csv");
    std::fs::write(&path, "previous complete export").unwrap();
    setup(
        &mut db,
        "CREATE VIEW items AS SELECT sum(a.i*b.i) AS value FROM range(100000) a(i),range(100000) b(i)",
    );
    let flag = db.cancel.clone();
    let signal = flag.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        signal.store(true, Ordering::Release);
    });
    let start = Instant::now();
    assert!(
        db.export_table(&path, &request(), &flag, ExportFormat::Csv)
            .is_err()
    );
    thread.join().unwrap();
    assert!(start.elapsed() < Duration::from_secs(3));
    flag.store(false, Ordering::Release);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "previous complete export"
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(db.transaction_state(), TransactionState::Idle);
    setup(
        &mut db,
        "DROP VIEW items; CREATE VIEW items AS SELECT repeat('x',16777217) AS value",
    );
    assert!(
        db.export_table(&path, &request(), &flag, ExportFormat::Csv)
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "previous complete export"
    );
    assert!(db.run("SELECT 1", false, BYTE_LIMIT).is_ok());
}
#[test]
fn database_sidecar_and_alias_destinations_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.duckdb");
    let connection = Connection::open(&path).unwrap();
    connection
        .execute_batch("CREATE TABLE items(id INT); INSERT INTO items VALUES(1)")
        .unwrap();
    drop(connection);
    let mut db = DuckDbDriver::open(
        Settings {
            path: path.clone(),
            external_access: true,
            ..Default::default()
        },
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let attached = dir.path().join("attached.duckdb");
    db.conn
        .execute_batch(&format!(
            "ATTACH '{}' AS extra",
            attached.to_str().unwrap().replace('\'', "''")
        ))
        .unwrap();
    assert!(db.validate_export_path(&attached).is_err());
    let spill = PathBuf::from(format!("{}.tmp", path.display()));
    std::fs::create_dir_all(&spill).unwrap();
    assert!(db.validate_export_path(&spill.join("owned.csv")).is_err());
    let alias = dir.path().join("alias.csv");
    std::fs::hard_link(&path, &alias).unwrap();
    let flag = db.cancel.clone();
    for destination in [path.clone(), alias, dir.path().join("main.duckdb.wal")] {
        assert!(
            db.export_table(&destination, &request(), &flag, ExportFormat::Csv)
                .is_err()
        );
    }
    #[cfg(unix)]
    {
        let link = dir.path().join("symbolic.csv");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(db.validate_export_path(&link).is_err());
    }
    assert_eq!(
        db.run("SELECT id FROM items", false, BYTE_LIMIT)
            .unwrap()
            .rows,
        vec![vec![Value::Integer(1)]]
    );
    let output = dir.path().join("valid.csv");
    db.export_table(&output, &request(), &flag, ExportFormat::Csv)
        .unwrap();
}

#[test]
fn unknown_generated_metadata_is_never_guessed_writable() {
    let mut db = memory();
    setup(&mut db, "CREATE TABLE items(id INT PRIMARY KEY,value INT)");
    let mut object = db.objects().unwrap().remove(0);
    object.ddl = "not a recognized CREATE TABLE".into();
    editing::mark_writable_columns(&mut object);
    assert!(object.metadata_error.is_some());
    assert!(object.columns.iter().all(|c| c.generated));
}

#[test]
fn shared_schema_and_data_bundle_restores_custom_schema_and_indexes() {
    let mut db = memory();
    setup(
        &mut db,
        "CREATE SCHEMA analytics; CREATE TABLE analytics.items(id INT PRIMARY KEY,label VARCHAR,doubled INT GENERATED ALWAYS AS(id*2)); CREATE INDEX label_index ON analytics.items(label); INSERT INTO analytics.items(id,label) VALUES(1,'日本')",
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("bundle.sql");
    let flag = db.cancel.clone();
    table_export::sql_bundle(
        &mut db,
        &path,
        &[("\"analytics\".\"items\"".into(), "items".into())],
        true,
        true,
        &flag,
    )
    .unwrap();
    let sql = std::fs::read_to_string(path).unwrap();
    assert!(sql.contains("CREATE SCHEMA"));
    assert!(sql.contains("CREATE INDEX"));
    let mut restored = memory();
    setup(&mut restored, &sql);
    assert_eq!(
        restored
            .run("SELECT * FROM analytics.items", false, BYTE_LIMIT)
            .unwrap()
            .rows,
        vec![vec![
            Value::Integer(1),
            Value::Text("日本".into()),
            Value::Integer(2)
        ]]
    );
    assert_eq!(restored.conn.query_row("SELECT count(*) FROM duckdb_indexes() WHERE schema_name='analytics' AND table_name='items'",[],|row|row.get::<_,i64>(0)).unwrap(),1);
}
