use super::*;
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
fn request(
    db: &mut DuckDbDriver,
    csv: &str,
    destinations: Vec<Option<usize>>,
) -> csv_import::Request {
    let object = db
        .objects()
        .unwrap()
        .into_iter()
        .find(|o| o.display_name() == "items")
        .unwrap();
    csv_import::Request {
        source: Arc::new(
            csv_preview::Source::from_bytes("input.csv".into(), csv.as_bytes().to_vec()).unwrap(),
        ),
        options: Default::default(),
        table: object.name,
        schema: object.schema,
        columns: object.columns,
        destinations,
        empty_as_null: false,
        postgres_inserts: false,
    }
}
#[test]
fn exact_import_defaults_generated_hex_and_shared_export_roundtrip() {
    let mut db = memory();
    db.conn.execute_batch("CREATE TABLE items(id BIGINT PRIMARY KEY, amount DECIMAL(38,8), payload BLOB, label VARCHAR, omitted VARCHAR DEFAULT 'default', generated BIGINT GENERATED ALWAYS AS(id*2))").unwrap();
    let mut csv = "label,id,amount,payload\n".to_owned();
    for id in 1..=1200 {
        csv.push_str(&format!(
            "日本,{id},123456789012345678901234567890.12345678,00ff4142\n"
        ));
    }
    let request = request(&mut db, &csv, vec![Some(3), Some(0), Some(1), Some(2)]);
    assert!(request.duckdb_sql().unwrap().contains("from_hex(?)"));
    let cancel = db.cancel.clone();
    assert_eq!(db.import_csv(&request, &cancel).unwrap(), 1200);
    let row: (String, String, String, i64) = db
        .conn
        .query_row(
            "SELECT amount::VARCHAR,hex(payload),omitted,generated FROM items WHERE id=1200",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        (
            "123456789012345678901234567890.12345678".into(),
            "00FF4142".into(),
            "default".into(),
            2400
        )
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rows.csv");
    db.export_table(
        &path,
        &Browse {
            table: request.table.clone(),
            ..Default::default()
        },
        &cancel,
        ExportFormat::Csv,
    )
    .unwrap();
    let snapshot = csv_preview::load(&path, Default::default(), None, &cancel).unwrap();
    db.conn.execute_batch("DELETE FROM items").unwrap();
    let mut roundtrip = request.clone();
    roundtrip.source = snapshot.source.unwrap();
    roundtrip.destinations = vec![Some(0), Some(1), Some(2), Some(3), Some(4), None];
    assert_eq!(db.import_csv(&roundtrip, &cancel).unwrap(), 1200);
}
#[test]
fn invalid_rows_schema_and_generated_mapping_rollback_entire_import() {
    let mut db = memory();
    db.conn.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY,amount DECIMAL(5,2),computed INTEGER GENERATED ALWAYS AS(id*2))").unwrap();
    let cancel = db.cancel.clone();
    for value in ["1.234", "1000.00", "bad"] {
        let req = request(
            &mut db,
            &format!("id,amount\n1,1.25\n2,{value}\n"),
            vec![Some(0), Some(1)],
        );
        assert!(
            db.import_csv(&req, &cancel)
                .unwrap_err()
                .contains("CSV data row 2")
        );
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    let mut req = request(
        &mut db,
        "id,amount\n1,1.25\n1,2.25\n",
        vec![Some(0), Some(1)],
    );
    assert!(db.import_csv(&req, &cancel).is_err());
    req.destinations[1] = Some(2);
    assert!(db.import_csv(&req, &cancel).is_err());
    req.destinations[1] = Some(1);
    db.conn
        .execute_batch("ALTER TABLE items ADD COLUMN extra VARCHAR")
        .unwrap();
    assert!(
        db.import_csv(&req, &cancel)
            .unwrap_err()
            .contains("schema changed")
    );
    assert_eq!(
        db.conn
            .query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[test]
fn cancel_streaming_batch_rolls_back_and_connection_reuses() {
    let mut db = memory();
    db.conn
        .execute_batch("CREATE SEQUENCE import_progress; CREATE TABLE items(id BIGINT, marker BIGINT DEFAULT nextval('import_progress'))")
        .unwrap();
    let mut csv = "id\n".to_owned();
    for id in 0..50_000 {
        csv.push_str(&format!("{id}\n"));
    }
    let req = request(&mut db, &csv, vec![Some(0)]);
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let observer = db.conn.try_clone().unwrap();
    let thread = std::thread::spawn(move || {
        let started = Instant::now();
        loop {
            let progress = observer.query_row("SELECT last_value FROM duckdb_sequences() WHERE sequence_name='import_progress'", [], |row| row.get::<_,Option<i64>>(0)).unwrap();
            if progress.is_some_and(|value| value >= 128) {
                flag.store(true, Ordering::Release);
                return true;
            }
            if started.elapsed() > Duration::from_secs(5) {
                flag.store(true, Ordering::Release);
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    assert!(db.import_csv(&req, &cancel).is_err());
    assert!(
        thread.join().unwrap(),
        "cancellation must follow at least one real completed INSERT batch"
    );
    assert_eq!(
        db.conn
            .query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    cancel.store(false, Ordering::Release);
    let req = request(&mut db, "id\n7\n", vec![Some(0)]);
    assert_eq!(db.import_csv(&req, &cancel).unwrap(), 1);
    db.conn.execute_batch("BEGIN").unwrap();
    db.active = true;
    assert!(db.import_csv(&req, &cancel).is_err());
    db.conn.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn text_null_temporal_and_malformed_records_preserve_atomicity() {
    let mut db = memory();
    db.conn
        .execute_batch(
            "CREATE TABLE items(id INTEGER, label VARCHAR, occurred TIMESTAMP, payload BLOB)",
        )
        .unwrap();
    let cancel = db.cancel.clone();
    let mut req = request(
        &mut db,
        "id,label,occurred,payload\n1,\"日本\0quoted\",2026-11-29 12:00:00.123456,00ff\n2,,,\n",
        vec![Some(0), Some(1), Some(2), Some(3)],
    );
    req.empty_as_null = true;
    assert_eq!(db.import_csv(&req, &cancel).unwrap(), 2);
    let label: String = db
        .conn
        .query_row("SELECT label FROM items WHERE id=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(label, "日本\0quoted");
    let missing: Option<String> = db
        .conn
        .query_row("SELECT label FROM items WHERE id=2", [], |r| r.get(0))
        .unwrap();
    assert_eq!(missing, None);
    let invalid = request(
        &mut db,
        "id,label,occurred,payload\n3,valid,2026-11-29 12:00:00,abcd\n4,loss,2026-11-29 12:00:00.0000001,abcd\n",
        vec![Some(0), Some(1), Some(2), Some(3)],
    );
    assert!(db.import_csv(&invalid, &cancel).is_err());
    let invalid = request(
        &mut db,
        "id,label,occurred,payload\n3,valid,2026-11-29 12:00:00,abcd\n4,missing\n",
        vec![Some(0), Some(1), Some(2), Some(3)],
    );
    assert!(db.import_csv(&invalid, &cancel).is_err());
    assert_eq!(
        db.conn
            .query_row("SELECT count(*) FROM items", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}
