//! Disposable official SQL Server only, with explicitly trusted fixture CA.
use super::*;
pub(super) fn config(host: &str) -> Config {
    assert_eq!(std::env::var("RUSTABLE_SQLSERVER_QA").as_deref(), Ok("1"));
    crate::sqlserver_connection::Settings {
        host: host.into(),
        port: 43322,
        database: "master".into(),
        username: "sa".into(),
        root_certificate: Some(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target/connection-expansion/sqlserver-tls/ca.pem"),
        ),
    }
    .with_password("Rustable-SqlServer-QA-Only!42".into())
}
#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn native_tls_catalog_transactions_cancellation_and_reuse() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut untrusted = config("localhost");
    untrusted.settings.root_certificate = None;
    assert!(
        SqlServerDriver::open(untrusted, cancel.clone()).is_err(),
        "untrusted CA must fail"
    );
    assert!(
        SqlServerDriver::open(config("127.0.0.1"), cancel.clone()).is_err(),
        "SAN mismatch must fail"
    );
    let mut driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    let run = |driver: &mut SqlServerDriver, sql: &str, safe| {
        let result = driver.execute(sql, safe, &AtomicBool::new(false));
        assert!(result.error.is_none(), "{sql}: {:?}", result.error);
        result
    };
    let version = run(&mut driver, "SELECT @@VERSION", true);
    eprintln!("SQL Server: {:?}", version.grids[0].rows);
    run(
        &mut driver,
        "DROP TABLE IF EXISTS dbo.rustable_sqlserver_smoke",
        false,
    );
    run(
        &mut driver,
        "CREATE TABLE dbo.rustable_sqlserver_smoke(id INT PRIMARY KEY, label NVARCHAR(50), amount DECIMAL(18,4), raw VARBINARY(10))",
        false,
    );
    run(
        &mut driver,
        "CREATE INDEX rustable_label_idx ON dbo.rustable_sqlserver_smoke(label DESC) INCLUDE(amount) WHERE label IS NOT NULL",
        false,
    );
    run(
        &mut driver,
        "CREATE TRIGGER dbo.rustable_smoke_trigger ON dbo.rustable_sqlserver_smoke AFTER UPDATE AS BEGIN SET NOCOUNT ON; END",
        false,
    );
    let inserted = run(
        &mut driver,
        "INSERT INTO dbo.rustable_sqlserver_smoke VALUES(1,N'日本',12345678901234.1234,0x00FF)",
        false,
    );
    assert_eq!(inserted.grids[0].affected, 1);
    let output = run(
        &mut driver,
        "INSERT INTO dbo.rustable_sqlserver_smoke(id) OUTPUT INSERTED.id VALUES(2)",
        false,
    );
    assert_eq!(output.grids[0].rows, vec![vec![Value::Integer(2)]]);
    assert_eq!(output.grids[0].affected, 1);
    run(
        &mut driver,
        "DELETE FROM dbo.rustable_sqlserver_smoke WHERE id=2",
        false,
    );
    let empty = run(
        &mut driver,
        "SELECT id,label FROM dbo.rustable_sqlserver_smoke WHERE 1=0",
        true,
    );
    assert_eq!(empty.grids[0].columns, ["id", "label"]);
    assert!(empty.grids[0].rows.is_empty());
    assert!(
        driver
            .objects()
            .unwrap()
            .iter()
            .any(|o| o.name == "[dbo].[rustable_sqlserver_smoke]")
    );
    let table = driver
        .browse(&Browse {
            table: "[dbo].[rustable_sqlserver_smoke]".into(),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert!(!table.details_loaded, "details must remain on-demand");
    assert_eq!(
        table
            .columns
            .iter()
            .find(|c| c.name == "label")
            .unwrap()
            .data_type,
        "nvarchar(50)"
    );
    assert_eq!(
        table
            .columns
            .iter()
            .find(|c| c.name == "amount")
            .unwrap()
            .data_type,
        "decimal(18,4)"
    );
    assert_eq!(
        table
            .columns
            .iter()
            .find(|c| c.name == "raw")
            .unwrap()
            .data_type,
        "varbinary(10)"
    );
    assert!(
        table
            .columns
            .iter()
            .find(|column| column.name == "id")
            .unwrap()
            .pk
    );
    assert!(
        !table
            .columns
            .iter()
            .find(|column| column.name == "label")
            .unwrap()
            .generated
    );
    let (indexes, triggers) = driver
        .table_details("[dbo].[rustable_sqlserver_smoke]")
        .unwrap();
    let index = indexes
        .iter()
        .find(|i| i.name == "rustable_label_idx")
        .unwrap();
    assert!(index.partial);
    assert_eq!(index.columns, ["[label] DESC", "[amount] (included)"]);
    assert!(index.ddl.contains("label"));
    assert!(indexes.iter().any(|i| i.origin == "pk" && i.unique));
    assert_eq!(triggers.len(), 1);
    assert!(triggers[0].ddl.contains("CREATE TRIGGER"));
    assert!(triggers[0].metadata_error.is_none());
    assert_eq!(table.grid.rows[0][1], Value::Text("日本".into()));
    assert_eq!(
        table.grid.rows[0][2],
        Value::Text("12345678901234.1234".into())
    );
    assert_eq!(table.grid.rows[0][3], Value::Blob(vec![0, 255]));
    assert!(
        driver
            .execute("DELETE FROM dbo.rustable_sqlserver_smoke", true, &cancel)
            .error
            .is_some()
    );
    run(&mut driver, "BEGIN TRANSACTION", false);
    assert_eq!(driver.transaction_state(), TransactionState::Active);
    run(
        &mut driver,
        "INSERT INTO dbo.rustable_sqlserver_smoke(id) VALUES(2)",
        false,
    );
    run(&mut driver, "ROLLBACK", false);
    assert_eq!(driver.transaction_state(), TransactionState::Idle);
    let count = run(
        &mut driver,
        "SELECT COUNT(*) FROM dbo.rustable_sqlserver_smoke",
        true,
    );
    assert_eq!(count.grids[0].rows, vec![vec![Value::Integer(1)]]);
    run(
        &mut driver,
        "CREATE TABLE #rustable_temp(id INT); INSERT INTO #rustable_temp VALUES(7)",
        false,
    );
    assert_eq!(
        run(&mut driver, "SELECT id FROM #rustable_temp", true).grids[0].rows,
        vec![vec![Value::Integer(7)]]
    );
    assert!(driver.execute("SELECT 1/0", true, &cancel).error.is_some());
    run(&mut driver, "SELECT 1", true);
    let flag = cancel.clone();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        flag.store(true, Ordering::Release);
    });
    let start = std::time::Instant::now();
    let cancelled = driver.execute("WAITFOR DELAY '00:00:10'; SELECT 1", false, &cancel);
    assert!(cancelled.error.is_some());
    eprintln!(
        "SQL Server cancellation elapsed={:?}, state={:?}, error={:?}",
        start.elapsed(),
        driver.transaction_state(),
        cancelled.error
    );
    assert!(
        start.elapsed() < Duration::from_secs(6),
        "cancellation was not bounded"
    );
    worker.join().unwrap();
    cancel.store(false, Ordering::Release);
    if driver.transaction_state() == TransactionState::Disconnected {
        assert!(cancelled.error.unwrap().contains("Reconnect"));
        assert!(driver.execute("SELECT 1", true, &cancel).error.is_some());
        // Explicit user-style reconnect only; never replay the interrupted SQL.
        driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    } else {
        assert_eq!(driver.transaction_state(), TransactionState::Idle);
    }
    let count = run(
        &mut driver,
        "SELECT COUNT(*) FROM dbo.rustable_sqlserver_smoke",
        true,
    );
    assert_eq!(count.grids[0].rows, vec![vec![Value::Integer(1)]]);
    run(
        &mut driver,
        "DROP TABLE dbo.rustable_sqlserver_smoke",
        false,
    );
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn generated_and_exact_column_metadata() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel).unwrap();
    driver.run("DROP TABLE IF EXISTS dbo.rustable_columns_qa; CREATE TABLE dbo.rustable_columns_qa(id INT IDENTITY PRIMARY KEY, label NVARCHAR(MAX) DEFAULT N'new', amount DECIMAL(38,12), stamp DATETIME2(3), version ROWVERSION, doubled AS (id*2), valid_from DATETIME2 GENERATED ALWAYS AS ROW START HIDDEN NOT NULL, valid_to DATETIME2 GENERATED ALWAYS AS ROW END HIDDEN NOT NULL, PERIOD FOR SYSTEM_TIME(valid_from, valid_to))").unwrap();
    let objects = driver.objects().unwrap();
    let table = objects
        .iter()
        .find(|o| o.name == "[dbo].[rustable_columns_qa]")
        .unwrap();
    for name in ["id", "version", "doubled", "valid_from", "valid_to"] {
        assert!(
            table
                .columns
                .iter()
                .find(|c| c.name == name)
                .unwrap()
                .generated,
            "{name}"
        );
    }
    for (name, data_type) in [
        ("label", "nvarchar(max)"),
        ("amount", "decimal(38,12)"),
        ("stamp", "datetime2(3)"),
    ] {
        let column = table.columns.iter().find(|c| c.name == name).unwrap();
        assert_eq!(column.data_type, data_type);
        assert!(!column.generated);
    }
    assert!(
        table
            .columns
            .iter()
            .find(|c| c.name == "label")
            .unwrap()
            .default
            .contains("new")
    );
    let grid = driver
        .browse(&Browse {
            table: "[dbo].[rustable_columns_qa]".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(grid.grid.columns.len(), grid.columns.len());
    assert!(grid.grid.columns.iter().any(|name| name == "valid_from"));
    driver.run("DROP TABLE dbo.rustable_columns_qa").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn bound_values_roundtrip_and_ordinary_session_reuse() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    let text = "日本 'quoted'; DROP TABLE never_execute; -- \0 tail";
    let parameters = vec![
        Value::Integer(i64::MIN),
        Value::Real(0.125),
        Value::Text(text.into()),
        Value::Blob(vec![0, 255, 127]),
        Value::Null,
        Value::Text("123456789012345678901234567890.12345678".into()),
    ];
    let results = driver.run_parameters("SELECT @P1 AS n, @P2 AS f, @P3 AS t, @P4 AS b, CAST(@P5 AS int) AS missing, CAST(@P6 AS decimal(38,8)) AS precise", &parameters).unwrap();
    assert_eq!(results[0].rows[0], parameters);
    assert_eq!(driver.state, TransactionState::Idle);
    assert!(
        driver
            .run_parameters("SELECT @P1", &[Value::Real(f64::NAN)])
            .is_err()
    );
    assert!(
        driver
            .run_parameters("SELECT @P1", &vec![Value::Null; 2101])
            .is_err()
    );
    assert_eq!(
        driver.first("SELECT 42 AS n").unwrap().rows,
        vec![vec![Value::Integer(42)]]
    );
    driver.run("BEGIN TRANSACTION").unwrap();
    let results = driver
        .run_parameters("SELECT @P1 AS n", &[Value::Integer(7)])
        .unwrap();
    assert_eq!(results[0].rows, vec![vec![Value::Integer(7)]]);
    assert_eq!(driver.state, TransactionState::Active);
    driver.run("ROLLBACK").unwrap();
    cancel.store(true, Ordering::Release);
    assert!(
        driver
            .run_parameters("SELECT @P1", &[Value::Integer(7)])
            .is_err()
    );
    cancel.store(false, Ordering::Release);
    assert_eq!(
        driver.first("SELECT 43 AS n").unwrap().rows,
        vec![vec![Value::Integer(43)]]
    );
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn schema_signatures_track_structure_not_data() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel).unwrap();
    let table = "[dbo].[rustable_signature_qa]";
    driver.run("DROP TABLE IF EXISTS dbo.rustable_signature_qa; CREATE TABLE dbo.rustable_signature_qa(id INT IDENTITY PRIMARY KEY, label NVARCHAR(40) DEFAULT N'original', doubled AS(id*2))").unwrap();
    let signature = |driver: &mut SqlServerDriver| {
        let (_, signatures) = driver.load_objects(true).unwrap();
        signatures
            .into_iter()
            .find(|(name, _)| name == table)
            .unwrap()
            .1
    };
    let initial = signature(&mut driver);
    driver
        .run("INSERT INTO dbo.rustable_signature_qa(label) VALUES(N'first'),(N'second')")
        .unwrap();
    assert_eq!(
        initial,
        signature(&mut driver),
        "ordinary data/identity increments must not invalidate schema"
    );
    driver
        .run("ALTER TABLE dbo.rustable_signature_qa ADD note VARCHAR(200)")
        .unwrap();
    let added_column = signature(&mut driver);
    assert_ne!(initial, added_column);
    driver
        .run("CREATE INDEX signature_label ON dbo.rustable_signature_qa(label) INCLUDE(note)")
        .unwrap();
    let indexed = signature(&mut driver);
    assert_ne!(added_column, indexed);
    driver.run("CREATE TRIGGER dbo.rustable_signature_trigger ON dbo.rustable_signature_qa AFTER UPDATE AS BEGIN SET NOCOUNT ON; END").unwrap();
    let triggered = signature(&mut driver);
    assert_ne!(indexed, triggered);
    driver
        .run("DISABLE TRIGGER dbo.rustable_signature_trigger ON dbo.rustable_signature_qa")
        .unwrap();
    assert_ne!(triggered, signature(&mut driver));
    driver.run("DROP TABLE dbo.rustable_signature_qa; CREATE TABLE dbo.rustable_signature_qa(id INT IDENTITY PRIMARY KEY, label NVARCHAR(40) DEFAULT N'original', doubled AS(id*2))").unwrap();
    assert_ne!(
        initial,
        signature(&mut driver),
        "drop/recreate is a different target even with matching shape"
    );
    driver.run("DROP TABLE dbo.rustable_signature_qa").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn reviewed_rows_preserve_exact_values_defaults_and_atomicity() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel).unwrap();
    let table = "[dbo].[rustable_edit_qa]";
    driver.run("DROP TABLE IF EXISTS dbo.rustable_edit_qa; CREATE TABLE dbo.rustable_edit_qa(id INT PRIMARY KEY, label NVARCHAR(100) DEFAULT N'default', amount DECIMAL(38,8), raw VARBINARY(10), derived AS(id*2), version ROWVERSION); INSERT INTO dbo.rustable_edit_qa(id,label,amount,raw) VALUES(1,N'before',123456789012345678901234567890.12345678,0x00FF),(2,N'delete',NULL,NULL)").unwrap();
    driver.objects().unwrap();
    let browse = Browse {
        table: table.into(),
        sort: Some(("id".into(), false)),
        ..Default::default()
    };
    let rows = driver.browse(&browse).unwrap().grid.rows;
    let changes = vec![
        Change::Cell {
            table: table.into(),
            column: "label".into(),
            original: rows[0].clone(),
            original_columns: None,
            value: Value::Text("日本 'quoted'\0 tail".into()),
        },
        Change::Cell {
            table: table.into(),
            column: "raw".into(),
            original: rows[0].clone(),
            original_columns: None,
            value: Value::Blob(vec![255, 0, 127]),
        },
        Change::DeleteRow {
            table: table.into(),
            original: rows[1].clone(),
        },
        Change::InsertRow {
            id: 1,
            table: table.into(),
            fields: vec![("id".into(), Value::Integer(3))],
        },
    ];
    let plan = driver.plan(&changes).unwrap();
    assert_eq!(plan.statements.len(), 3, "same-row cell edits merge");
    assert!(
        !plan.statements[0].sql.contains("日本"),
        "values stay bound"
    );
    driver.apply(&plan).unwrap();
    assert_eq!(driver.state, TransactionState::Idle);
    let after = driver.browse(&browse).unwrap().grid.rows;
    assert_eq!(after.len(), 2);
    assert_eq!(after[0][1], Value::Text("日本 'quoted'\0 tail".into()));
    assert_eq!(after[0][2], rows[0][2]);
    assert_eq!(after[0][3], Value::Blob(vec![255, 0, 127]));
    assert_eq!(after[1][0], Value::Integer(3));
    assert_eq!(after[1][1], Value::Text("default".into()));
    assert_eq!(after[1][4], Value::Integer(6));
    let failing = driver
        .plan(&[
            Change::Cell {
                table: table.into(),
                column: "label".into(),
                original: after[0].clone(),
                original_columns: None,
                value: Value::Text("must roll back".into()),
            },
            Change::InsertRow {
                id: 2,
                table: table.into(),
                fields: vec![("id".into(), Value::Integer(3))],
            },
        ])
        .unwrap();
    assert!(driver.apply(&failing).is_err());
    assert_eq!(driver.state, TransactionState::Idle);
    assert_eq!(driver.browse(&browse).unwrap().grid.rows, after);
    driver.run("DROP TABLE dbo.rustable_edit_qa").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn reviewed_rows_detect_binary_string_conflicts_and_schema_drift() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel).unwrap();
    let table = "[dbo].[rustable_conflict_qa]";
    driver.run("DROP TABLE IF EXISTS dbo.rustable_conflict_qa; CREATE TABLE dbo.rustable_conflict_qa(id INT PRIMARY KEY, label VARCHAR(50) COLLATE Latin1_General_100_CI_AS); INSERT INTO dbo.rustable_conflict_qa VALUES(1,'first'),(2,'same')").unwrap();
    driver.objects().unwrap();
    let browse = Browse {
        table: table.into(),
        sort: Some(("id".into(), false)),
        ..Default::default()
    };
    for concurrent in ["SAME", "same "] {
        driver
            .run("UPDATE dbo.rustable_conflict_qa SET label='same' WHERE id=2")
            .unwrap();
        let before = driver.browse(&browse).unwrap().grid.rows;
        let changes = before
            .iter()
            .map(|row| Change::Cell {
                table: table.into(),
                column: "label".into(),
                original: row.clone(),
                original_columns: None,
                value: Value::Text("reviewed".into()),
            })
            .collect::<Vec<_>>();
        let plan = driver.plan(&changes).unwrap();
        driver
            .run_parameters(
                "UPDATE dbo.rustable_conflict_qa SET label=@P1 WHERE id=2",
                &[Value::Text(concurrent.into())],
            )
            .unwrap();
        assert!(
            driver.apply(&plan).is_err(),
            "{concurrent:?} must conflict despite insensitive/trailing-space SQL equality"
        );
        let after = driver.browse(&browse).unwrap().grid.rows;
        assert_eq!(after[0], before[0], "earlier statement rolled back");
        assert_eq!(after[1][1], Value::Text(concurrent.into()));
    }
    let plan = driver
        .plan(&[Change::InsertRow {
            id: 1,
            table: table.into(),
            fields: vec![("id".into(), Value::Integer(3))],
        }])
        .unwrap();
    driver
        .run("ALTER TABLE dbo.rustable_conflict_qa ADD extra INT DEFAULT 4")
        .unwrap();
    assert!(driver.apply(&plan).is_err());
    assert_eq!(
        driver
            .first("SELECT COUNT(*) FROM dbo.rustable_conflict_qa WHERE id=3")
            .unwrap()
            .rows,
        vec![vec![Value::Integer(0)]]
    );
    driver.run("BEGIN TRANSACTION").unwrap();
    assert!(driver.apply(&plan).is_err());
    assert_eq!(driver.state, TransactionState::Active);
    driver
        .run("ROLLBACK; DROP TABLE dbo.rustable_conflict_qa")
        .unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn reviewed_rows_cancel_without_replay() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    let table = "[dbo].[rustable_cancel_edit_qa]";
    driver.run("DROP TABLE IF EXISTS dbo.rustable_cancel_edit_qa; CREATE TABLE dbo.rustable_cancel_edit_qa(id INT PRIMARY KEY, value INT); INSERT INTO dbo.rustable_cancel_edit_qa VALUES(1,10)").unwrap();
    driver.run("CREATE TRIGGER dbo.rustable_cancel_edit_trigger ON dbo.rustable_cancel_edit_qa AFTER UPDATE AS BEGIN SET NOCOUNT ON; WAITFOR DELAY '00:00:05'; END").unwrap();
    driver.objects().unwrap();
    let original = driver
        .browse(&Browse {
            table: table.into(),
            ..Default::default()
        })
        .unwrap()
        .grid
        .rows
        .remove(0);
    let plan = driver
        .plan(&[Change::Cell {
            table: table.into(),
            column: "value".into(),
            original,
            original_columns: None,
            value: Value::Integer(99),
        }])
        .unwrap();
    let stop = cancel.clone();
    let interrupter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Release);
    });
    assert!(driver.apply(&plan).is_err());
    interrupter.join().unwrap();
    drop(driver);
    let mut fresh =
        SqlServerDriver::open(config("localhost"), Arc::new(AtomicBool::new(false))).unwrap();
    assert_eq!(
        fresh
            .first("SELECT value FROM dbo.rustable_cancel_edit_qa")
            .unwrap()
            .rows,
        vec![vec![Value::Integer(10)]]
    );
    fresh.run("DROP TABLE dbo.rustable_cancel_edit_qa").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn reviewed_original_guard_retains_primary_key_seek() {
    let mut driver =
        SqlServerDriver::open(config("localhost"), Arc::new(AtomicBool::new(false))).unwrap();
    let table = "[dbo].[rustable_seek_qa]";
    driver.run("DROP TABLE IF EXISTS dbo.rustable_seek_qa; CREATE TABLE dbo.rustable_seek_qa(id INT PRIMARY KEY, label NVARCHAR(100)); INSERT INTO dbo.rustable_seek_qa SELECT TOP(10000) ROW_NUMBER() OVER(ORDER BY (SELECT NULL)), N'payload' FROM sys.all_objects a CROSS JOIN sys.all_objects b").unwrap();
    driver.objects().unwrap();
    let original = driver
        .first("SELECT * FROM dbo.rustable_seek_qa WHERE id=5000")
        .unwrap()
        .rows
        .remove(0);
    let plan = driver
        .plan(&[Change::Cell {
            table: table.into(),
            column: "label".into(),
            original,
            original_columns: None,
            value: Value::Text("edited".into()),
        }])
        .unwrap();
    let statement = &plan.statements[0];
    let predicate = statement.sql.split_once(" WHERE ").unwrap().1;
    let (predicate, _) = editing::number_parameters(predicate, 0);
    let query = format!(
        "SET STATISTICS XML ON; SELECT * FROM {table} WHERE {predicate}; SET STATISTICS XML OFF;"
    );
    let results = driver
        .run_parameters(&query, &statement.parameters[1..])
        .unwrap();
    assert!(results.iter().flat_map(|g| &g.rows).flatten().any(|value| matches!(value, Value::Text(xml) if xml.contains("PhysicalOp=\"Clustered Index Seek\"") && xml.contains("rustable_seek_qa"))), "exact-value guards must retain key lookup rather than scanning a large table");
    driver.run("DROP TABLE dbo.rustable_seek_qa").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn scoped_edit_metadata_preserves_unrelated_catalog() {
    let mut driver =
        SqlServerDriver::open(config("localhost"), Arc::new(AtomicBool::new(false))).unwrap();
    driver.run("DROP TABLE IF EXISTS dbo.[rustable_scope'qa]; DROP TABLE IF EXISTS dbo.rustable_scope_other; CREATE TABLE dbo.[rustable_scope'qa](id INT PRIMARY KEY); CREATE TABLE dbo.rustable_scope_other(id INT PRIMARY KEY)").unwrap();
    driver.load_objects(false).unwrap();
    let table = "[dbo].[rustable_scope'qa]".to_owned();
    let other = "[dbo].[rustable_scope_other]";
    let (objects, signatures) = driver
        .load_scoped_objects(true, std::slice::from_ref(&table))
        .unwrap();
    assert_eq!(objects.len(), 1);
    assert_eq!(objects[0].name, table);
    assert_eq!(signatures.len(), 1);
    assert_eq!(signatures[0].0, table);
    assert!(driver.objects.iter().any(|o| o.name == other));
    driver.run("DROP TABLE dbo.[rustable_scope'qa]").unwrap();
    let (objects, signatures) = driver
        .load_scoped_objects(true, std::slice::from_ref(&table))
        .unwrap();
    assert!(objects.is_empty() && signatures.is_empty());
    assert!(!driver.objects.iter().any(|o| o.name == table));
    assert!(driver.objects.iter().any(|o| o.name == other));
    driver.run("DROP TABLE dbo.rustable_scope_other").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn exported_sql_literals_roundtrip_exact_values() {
    use crate::db::{
        csv::Cell,
        sql_export::{Dialect, Spec},
    };
    let cancel = AtomicBool::new(false);
    let mut driver =
        SqlServerDriver::open(config("localhost"), Arc::new(AtomicBool::new(false))).unwrap();
    driver.run("DROP TABLE IF EXISTS dbo.rustable_export_literals; CREATE TABLE dbo.rustable_export_literals(label NVARCHAR(MAX), raw VARBINARY(MAX), amount DECIMAL(38,4))").unwrap();
    let spec = Spec {
        dialect: Dialect::SqlServer,
        table: "[dbo].[rustable_export_literals]".into(),
        columns: vec!["[label]".into(), "[raw]".into(), "[amount]".into()],
        included: vec![true; 3],
        after: String::new(),
    };
    let text = "日本 'quote' \\ 💡\0tail";
    let decimal = "1234567890123456789012345678901234.1234";
    let mut output = Vec::new();
    spec.begin(&mut output).unwrap();
    spec.row(
        &mut output,
        [
            Ok(Cell::Text(text)),
            Ok(Cell::Blob(&[0, 255, 39])),
            Ok(Cell::Decimal(decimal)),
        ],
        &cancel,
    )
    .unwrap();
    spec.row(
        &mut output,
        [
            Ok(Cell::Text("日本 ' 💡")),
            Ok(Cell::Blob(&[])),
            Ok(Cell::Null),
        ],
        &cancel,
    )
    .unwrap();
    spec.finish(&mut output).unwrap();
    driver.run(std::str::from_utf8(&output).unwrap()).unwrap();
    let grids = driver.run("SELECT label,raw,amount FROM dbo.rustable_export_literals ORDER BY CASE WHEN amount IS NULL THEN 1 ELSE 0 END").unwrap();
    assert_eq!(
        grids[0].rows,
        vec![
            vec![
                Value::Text(text.into()),
                Value::Blob(vec![0, 255, 39]),
                Value::Text(decimal.into())
            ],
            vec![
                Value::Text("日本 ' 💡".into()),
                Value::Blob(vec![]),
                Value::Null
            ],
        ]
    );
    driver
        .run("DROP TABLE dbo.rustable_export_literals")
        .unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn streaming_exports_all_rows_and_preserves_identity() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    driver.run("DROP TABLE IF EXISTS dbo.rustable_export_full; CREATE TABLE dbo.rustable_export_full(id INT IDENTITY(10,2) PRIMARY KEY,label NVARCHAR(100), doubled AS(id*2), raw VARBINARY(8)); INSERT INTO dbo.rustable_export_full(label,raw) SELECT TOP(6001) N'日本',0x00FF FROM sys.all_objects a CROSS JOIN sys.all_objects b").unwrap();
    driver.load_objects(false).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let browse = Browse {
        table: "[dbo].[rustable_export_full]".into(),
        offset: 1000,
        sort: Some(("id".into(), false)),
        ..Default::default()
    };
    let json = directory.path().join("all.json");
    driver
        .export_table(&json, &browse, &cancel, ExportFormat::Json)
        .unwrap();
    let rows: serde_json::Value = serde_json::from_slice(&std::fs::read(&json).unwrap()).unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 6001);
    assert_eq!(rows[0]["id"], 10);
    assert_eq!(rows[6000]["id"], 12010);
    assert_eq!(rows[0]["raw"], serde_json::json!([0, 255]));
    let sql = directory.path().join("all.sql");
    driver
        .export_table(&sql, &browse, &cancel, ExportFormat::Sql)
        .unwrap();
    driver
        .run("TRUNCATE TABLE dbo.rustable_export_full")
        .unwrap();
    driver.run(&std::fs::read_to_string(&sql).unwrap()).unwrap();
    let read = driver.run("SELECT COUNT(*),MIN(id),MAX(id),SUM(CASE WHEN doubled=id*2 THEN 1 ELSE 0 END) FROM dbo.rustable_export_full").unwrap();
    assert_eq!(
        read[0].rows[0],
        vec![
            Value::Integer(6001),
            Value::Integer(10),
            Value::Integer(12010),
            Value::Integer(6001)
        ]
    );
    let csv = directory.path().join("filtered.csv");
    let filtered = Browse {
        filter_column: Some("label".into()),
        filter: "absent".into(),
        ..browse.clone()
    };
    driver
        .export_table(&csv, &filtered, &cancel, ExportFormat::Csv)
        .unwrap();
    assert_eq!(std::fs::read_to_string(&csv).unwrap().lines().count(), 1);
    std::fs::write(&csv, b"previous file").unwrap();
    cancel.store(true, Ordering::Release);
    assert!(
        driver
            .export_table(&csv, &browse, &cancel, ExportFormat::Csv)
            .is_err()
    );
    assert_eq!(std::fs::read(&csv).unwrap(), b"previous file");
    cancel.store(false, Ordering::Release);
    // Publication can fail after a healthy response has drained; preserve session reuse.
    let occupied = directory.path().join("occupied");
    std::fs::create_dir(&occupied).unwrap();
    assert!(
        driver
            .export_table(&occupied, &filtered, &cancel, ExportFormat::Json)
            .is_err()
    );
    assert_eq!(driver.state, TransactionState::Idle);
    assert!(driver.run("SELECT 1").is_ok());
    driver.run("DROP TABLE dbo.rustable_export_full").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn streaming_export_exceeds_total_wire_budget_but_bounds_each_row() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    driver.run("DROP TABLE IF EXISTS dbo.rustable_export_large; CREATE TABLE dbo.rustable_export_large(id INT,label VARCHAR(MAX)); INSERT INTO dbo.rustable_export_large SELECT TOP(40) ROW_NUMBER() OVER(ORDER BY a.object_id),REPLICATE(CAST('x' AS varchar(max)),1048576) FROM sys.all_objects a").unwrap();
    driver.load_objects(false).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("large.csv");
    let browse = Browse {
        table: "[dbo].[rustable_export_large]".into(),
        ..Default::default()
    };
    driver
        .export_table(&path, &browse, &cancel, ExportFormat::Csv)
        .unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() > 40 * 1024 * 1024);
    assert_eq!(driver.state, TransactionState::Idle);
    assert!(driver.run("SELECT 1").is_ok());
    driver.run("TRUNCATE TABLE dbo.rustable_export_large; INSERT INTO dbo.rustable_export_large VALUES(1,REPLICATE(CAST('z' AS varchar(max)),24*1024*1024))").unwrap();
    std::fs::write(&path, b"keep original").unwrap();
    assert!(
        driver
            .export_table(&path, &browse, &cancel, ExportFormat::Csv)
            .is_err()
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"keep original");
    assert_eq!(driver.state, TransactionState::Disconnected);
    let mut cleanup = SqlServerDriver::open(config("localhost"), cancel).unwrap();
    cleanup.run("DROP TABLE dbo.rustable_export_large").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn streaming_export_cancels_blocked_select_without_publishing() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    driver.run("DROP TABLE IF EXISTS dbo.rustable_export_cancel; CREATE TABLE dbo.rustable_export_cancel(id INT PRIMARY KEY,label VARCHAR(20)); INSERT INTO dbo.rustable_export_cancel VALUES(1,'original')").unwrap();
    driver.load_objects(false).unwrap();
    let mut blocker =
        SqlServerDriver::open(config("localhost"), Arc::new(AtomicBool::new(false))).unwrap();
    blocker
        .run("BEGIN TRANSACTION; UPDATE dbo.rustable_export_cancel SET label='locked' WHERE id=1")
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cancel.csv");
    std::fs::write(&path, b"keep original").unwrap();
    let request = Browse {
        table: "[dbo].[rustable_export_cancel]".into(),
        ..Default::default()
    };
    let signal = cancel.clone();
    let trigger = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        signal.store(true, Ordering::Release);
    });
    let result = driver.export_table(&path, &request, &cancel, ExportFormat::Csv);
    trigger.join().unwrap();
    assert!(result.is_err());
    assert_eq!(driver.state, TransactionState::Disconnected);
    assert_eq!(std::fs::read(&path).unwrap(), b"keep original");
    blocker
        .run("ROLLBACK; DROP TABLE dbo.rustable_export_cancel")
        .unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn csv_import_batches_are_atomic_and_preserve_exact_values() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    driver.run("DROP TABLE IF EXISTS dbo.rustable_import_rows; CREATE TABLE dbo.rustable_import_rows(id INT PRIMARY KEY,label NVARCHAR(20),amount DECIMAL(5,2),raw VARBINARY(2), doubled AS(id*2))").unwrap();
    let object = driver
        .objects()
        .unwrap()
        .into_iter()
        .find(|o| o.name == "[dbo].[rustable_import_rows]")
        .unwrap();
    let request = |rows: String| csv_import::Request {
        source: Arc::new(
            csv_preview::Source::from_bytes("import.csv".into(), rows.into_bytes()).unwrap(),
        ),
        options: csv_preview::Options {
            header: false,
            ..Default::default()
        },
        table: object.name.clone(),
        schema: object.schema.clone(),
        columns: object.columns.clone(),
        destinations: vec![Some(0), Some(1), Some(2), Some(3)],
        empty_as_null: true,
        postgres_inserts: false,
    };
    let rows = (1..=70)
        .map(|i| format!("{i},日本,1.23,00FF\n"))
        .collect::<String>();
    assert_eq!(
        driver.import_csv(&request(rows.clone()), &cancel).unwrap(),
        70
    );
    let grid = driver
        .run("SELECT COUNT(*),SUM(amount),SUM(doubled) FROM dbo.rustable_import_rows")
        .unwrap();
    assert_eq!(
        grid[0].rows[0],
        vec![
            Value::Integer(70),
            Value::Text("86.10".into()),
            Value::Integer(4970)
        ]
    );
    driver
        .run("TRUNCATE TABLE dbo.rustable_import_rows; SET ANSI_WARNINGS OFF;")
        .unwrap();
    let duplicate = request(format!("{rows}1,duplicate,2.00,FFFF\n"));
    assert!(driver.import_csv(&duplicate, &cancel).is_err());
    let read = driver
        .run("SELECT COUNT(*),@@OPTIONS & 8 FROM dbo.rustable_import_rows")
        .unwrap();
    assert_eq!(read[0].rows[0], vec![Value::Integer(0), Value::Integer(0)]);
    let truncated = request(format!("{rows}71,{},2.00,FFFF\n", "x".repeat(30)));
    assert!(driver.import_csv(&truncated, &cancel).is_err());
    assert_eq!(
        driver
            .run("SELECT COUNT(*) FROM dbo.rustable_import_rows")
            .unwrap()[0]
            .rows[0],
        vec![Value::Integer(0)]
    );
    driver.run("BEGIN TRANSACTION").unwrap();
    assert!(driver.import_csv(&request(rows.clone()), &cancel).is_err());
    assert_eq!(driver.state, TransactionState::Active);
    driver
        .run("ROLLBACK; ALTER TABLE dbo.rustable_import_rows ADD note INT")
        .unwrap();
    assert!(driver.import_csv(&request(rows), &cancel).is_err());
    driver.run("DROP TABLE dbo.rustable_import_rows").unwrap();
}

#[test]
#[ignore = "requires opt-in official SQL Server fixture43322 with generated TLS CA"]
fn csv_import_temporal_exponents_and_actual_column_collations() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = SqlServerDriver::open(config("localhost"), cancel.clone()).unwrap();
    driver.run("DROP TABLE IF EXISTS dbo.rustable_import_types; CREATE TABLE dbo.rustable_import_types(id INT, amount DECIMAL(38,7), day DATE, clock TIME(7), precise DATETIME2(4), zoned DATETIMEOFFSET(7), legacy DATETIME, small SMALLDATETIME, latin VARCHAR(20) COLLATE Latin1_General_100_CI_AS, utf8 VARCHAR(20) COLLATE Latin1_General_100_CI_AS_SC_UTF8)").unwrap();
    let object = driver
        .objects()
        .unwrap()
        .into_iter()
        .find(|o| o.name == "[dbo].[rustable_import_types]")
        .unwrap();
    let request = |latin: &str, utf8: &str| {
        csv_import::Request {
        source:Arc::new(csv_preview::Source::from_bytes("types.csv".into(),format!("1e1,1.234e10,2024-02-29,12:34:56.1234567,2024-02-29 12:34:56.1234,2024-02-29T12:34:56.1234567+05:30,2024-02-29T12:34:56.003,2024-02-29T12:34:00,{latin},{utf8}\n").into_bytes()).unwrap()),
        options:csv_preview::Options{header:false,..Default::default()},table:object.name.clone(),schema:object.schema.clone(),columns:object.columns.clone(),destinations:(0..10).map(Some).collect(),empty_as_null:false,postgres_inserts:false,
    }
    };
    assert_eq!(
        driver
            .import_csv(&request("café", "日本"), &cancel)
            .unwrap(),
        1
    );
    let result=driver.run("SELECT id,amount,CONVERT(varchar(40),day,23),CONVERT(varchar(40),clock),CONVERT(varchar(40),precise,126),DATEPART(TZOFFSET,zoned),CONVERT(varchar(40),legacy,126),DATEPART(SECOND,small),latin,utf8 FROM dbo.rustable_import_types").unwrap();
    let row = &result[0].rows[0];
    assert_eq!(row[0], Value::Integer(10));
    assert_eq!(row[1], Value::Text("12340000000.0000000".into()));
    assert_eq!(row[2], Value::Text("2024-02-29".into()));
    assert_eq!(row[3], Value::Text("12:34:56.1234567".into()));
    assert_eq!(row[4], Value::Text("2024-02-29T12:34:56.1234".into()));
    assert_eq!(row[5], Value::Integer(330));
    assert_eq!(row[6], Value::Text("2024-02-29T12:34:56.003".into()));
    assert_eq!(row[7], Value::Integer(0));
    assert_eq!(row[8], Value::Text("café".into()));
    assert_eq!(row[9], Value::Text("日本".into()));
    assert!(
        driver
            .import_csv(&request("日本", "日本"), &cancel)
            .is_err()
    );
    assert!(
        driver
            .import_csv(&request("café", "日本日本日本日"), &cancel)
            .is_err()
    );
    assert_eq!(
        driver
            .run("SELECT COUNT(*) FROM dbo.rustable_import_types")
            .unwrap()[0]
            .rows[0],
        vec![Value::Integer(1)]
    );
    driver.run("DROP TABLE dbo.rustable_import_types").unwrap();
}
