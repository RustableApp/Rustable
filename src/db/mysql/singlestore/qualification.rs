//! Opt-in genuine-engine qualification before enabling managed SingleStore writes.
use super::*;
fn config() -> MysqlConfig {
    assert_eq!(std::env::var("RUSTABLE_SINGLESTORE_QA").as_deref(), Ok("1"));
    MysqlConfig {
        host: "127.0.0.1".into(),
        port: 43321,
        user: "root".into(),
        password: "rustable-singlestore-test-only".into(),
        database: "rustable_depth_qa".into(),
        tls: false,
        read_timeout: Duration::from_secs(10),
        ..Default::default()
    }
}
#[test]
#[ignore = "requires fixed disposable SingleStore9.0 fixture; no user databases"]
fn genuine_storage_identity_binding_and_metadata_lease() {
    let mut cfg = config();
    cfg.database.clear();
    let mut admin = Conn::new(OptsBuilder::from(&cfg)).unwrap();
    admin
        .query_drop("CREATE DATABASE IF NOT EXISTS rustable_depth_qa")
        .unwrap();
    let cfg = config();
    let mut conn = Conn::new(OptsBuilder::from(&cfg)).unwrap();
    for storage in ["ROWSTORE", ""] {
        let name = if storage.is_empty() {
            "column_probe"
        } else {
            "row_probe"
        };
        conn.query_drop(format!("DROP TABLE IF EXISTS {name}"))
            .unwrap();
        conn.query_drop(format!("CREATE {storage} TABLE {name}(id BIGINT NOT NULL,part INT NOT NULL,label VARCHAR(64),amount DECIMAL(38,4),payload BLOB,computed AS id+1 PERSISTED BIGINT,PRIMARY KEY(id,part),SHARD KEY(part))")).unwrap();
        let ddl: (String, String) = conn
            .query_first(format!("SHOW CREATE TABLE {name}"))
            .unwrap()
            .unwrap();
        eprintln!("SingleStore {name} actual DDL: {}", ddl.1);
        let definition = metadata::definition(&ddl.1, Mode::default()).unwrap();
        assert!(definition.computed.contains("computed"));
        assert!(
            definition
                .keys
                .iter()
                .any(|k| k.kind == metadata::KeyKind::Primary
                    && k.enforced
                    && k.columns == ["id", "part"])
        );
        let sql = binding::generated(
            &format!("INSERT INTO {name}(id,part,label,amount,payload) VALUES(?,?,?,CAST(? AS DECIMAL(38,4)),?)"),
            &[
                Value::Integer(1),
                Value::Integer(1),
                Value::Text("O'Brien\\\0日本".into()),
                Value::Text("12345678901234567890123456789012.3456".into()),
                Value::Blob(vec![0, 255]),
            ],
            Mode::default(),
        )
        .unwrap();
        conn.query_drop(sql).unwrap();
        assert_eq!(conn.warnings(), 0);
        let row: (String, String, Vec<u8>, i64) = conn
            .query_first(format!(
                "SELECT label,CAST(amount AS CHAR),payload,computed FROM {name}"
            ))
            .unwrap()
            .unwrap();
        assert_eq!(
            row,
            (
                "O'Brien\\\0日本".into(),
                "12345678901234567890123456789012.3456".into(),
                vec![0, 255],
                2
            )
        );
        let mut driver = open(&cfg, Arc::new(AtomicBool::new(false))).unwrap();
        let objects = driver.objects().unwrap();
        let object = objects.iter().find(|object| object.name == name).unwrap();
        assert_eq!(
            object
                .columns
                .iter()
                .find(|c| c.name == "amount")
                .unwrap()
                .data_type,
            "decimal(38,4)"
        );
        assert!(
            object
                .columns
                .iter()
                .find(|c| c.name == "computed")
                .unwrap()
                .generated
        );
        assert!(
            !object
                .columns
                .iter()
                .find(|c| c.name == "label")
                .unwrap()
                .generated
        );
        let mut managed = SingleStoreDriver {
            connection: Some(Conn::new(OptsBuilder::from(&cfg)).unwrap()),
            config: cfg.clone(),
            tunnel: None,
            destination: None,
            cancel: Arc::new(AtomicBool::new(false)),
            mode: Mode::default(),
            schemas: SchemaCatalog::default(),
            objects: vec![],
            session_dirty: false,
            session_known: false,
        };
        managed.objects().unwrap();
        let table = managed.managed_tables(&[name.into()]).unwrap().remove(0);
        assert_eq!(
            table
                .object
                .columns
                .iter()
                .filter(|column| column.pk)
                .map(|column| column.name.as_str())
                .collect::<Vec<_>>(),
            ["id", "part"]
        );
        assert!(!table.fingerprint.is_empty());
        assert!(!table.definition.temporary);
        conn.query_drop("BEGIN").unwrap();
        let lease_kind = std::env::var("RUSTABLE_SINGLESTORE_LEASE_PROBE")
            .unwrap_or_else(|_| "empty_for_update".into());
        let lease_sql = match lease_kind.as_str() {
            "for_update" => format!("SELECT * FROM {name} WHERE id=1 AND part=1 FOR UPDATE"),
            "empty_for_update" => format!("SELECT 1 FROM {name} WHERE 1=0 FOR UPDATE"),
            "zero_write" => format!("UPDATE {name} SET id=id WHERE 1=0"),
            _ => format!("SELECT * FROM {name} LIMIT 0"),
        };
        eprintln!("SingleStore {name} lease request: {lease_sql}");
        conn.query_drop(lease_sql).unwrap();
        let mut other = Conn::new(OptsBuilder::from(&cfg)).unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let table = name.to_owned();
        let task = std::thread::spawn(move || {
            ready_tx.send(()).unwrap();
            let result = other.query_drop(format!(
                "ALTER TABLE {table} ADD COLUMN concurrent_schema INT"
            ));
            let _ = done_tx.send(result.map_err(|e| e.to_string()));
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let early = done_rx.recv_timeout(Duration::from_secs(2));
        let held = matches!(early, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
        let states: Vec<(u64, Option<String>, Option<String>)> = admin.query(format!("SELECT NODE_ID,STATE,INFO FROM information_schema.MV_PROCESSLIST WHERE INFO LIKE '%{name}%' LIMIT 32")).unwrap();
        eprintln!("SingleStore {name} pending ALTER states: {states:?}");
        let blockers: Vec<(Option<String>, Option<String>)> = admin.query(format!("SELECT BLOCKING_TYPE,BLOCKING_QUERY_TEXT FROM information_schema.MV_BLOCKED_QUERIES WHERE QUERY_TEXT LIKE '%{name}%' LIMIT 32")).unwrap();
        eprintln!("SingleStore {name} actual blockers: {blockers:?}");
        let metadata_wait = states.iter().any(|(_, state, info)| {
            state.as_deref() == Some(&format!("Waiting for table lock on `{name}`"))
                && info
                    .as_deref()
                    .is_some_and(|info| info.starts_with("ALTER TABLE "))
        }) || blockers.iter().any(|(kind, _)| {
            kind.as_deref()
                .is_some_and(|kind| kind.contains("transaction"))
        });
        conn.query_drop("ROLLBACK").unwrap();
        let result = match early {
            Ok(result) => result,
            Err(_) => done_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        };
        task.join().unwrap();
        result.unwrap();
        assert!(
            held && metadata_wait,
            "SingleStore {name} did not retain schema identity after the requested transaction guard; managed writes need a different proven lease"
        );
        conn.query_drop("BEGIN").unwrap();
        let rows: Vec<u8> = conn
            .query(format!(
                "SELECT 1 FROM {name} WHERE id=1 AND part=1 FOR UPDATE"
            ))
            .unwrap();
        assert_eq!(rows, [1]);
        conn.query_drop(format!(
            "UPDATE {name} SET label='changed' WHERE id=1 AND part=1"
        ))
        .unwrap();
        conn.query_drop("ROLLBACK").unwrap();
        assert_eq!(
            conn.query_first::<String, _>(format!("SELECT label FROM {name}"))
                .unwrap()
                .unwrap(),
            "O'Brien\\\0日本"
        );
    }
}
