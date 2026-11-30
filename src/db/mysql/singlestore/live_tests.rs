//! Fixed disposable endpoint only; never accepts arbitrary server credentials.
use super::*;
#[test]
#[ignore = "requires opt-in disposable SingleStore fixture on port 43321"]
fn disposable_singlestore_session_catalog_and_rollback() {
    assert_eq!(std::env::var("RUSTABLE_SINGLESTORE_QA").as_deref(), Ok("1"));
    let mut config = MysqlConfig {
        host: "127.0.0.1".into(),
        port: 43321,
        user: "root".into(),
        password: "rustable-singlestore-test-only".into(),
        database: String::new(),
        tls: false,
        read_timeout: Duration::from_secs(20),
        ..Default::default()
    };
    let mut admin = Conn::new(OptsBuilder::from(&config)).unwrap();
    let version: Option<String> = admin.query_first("SELECT @@memsql_version").unwrap();
    eprintln!(
        "SingleStore fixture version: {}",
        version.unwrap_or_default()
    );
    admin
        .query_drop("CREATE DATABASE IF NOT EXISTS rustable_qa")
        .unwrap();
    config.database = "rustable_qa".into();
    let cancel = Arc::new(AtomicBool::new(false));
    // Force a mode where the first script's double-quoted identifier must not
    // use backslash string escapes. Restore the disposable server's default
    // immediately after opening the test connection, even when open fails.
    let previous: String = admin
        .query_first("SELECT @@GLOBAL.sql_mode")
        .unwrap()
        .unwrap();
    admin
        .query_drop("SET GLOBAL sql_mode='ANSI_QUOTES'")
        .unwrap();
    let first = open(&config, cancel.clone());
    admin
        .exec_drop("SET GLOBAL sql_mode=?", (&previous,))
        .unwrap();
    let mut first = first.unwrap();
    let result = first.execute(r#"SELECT 1 AS "a\"; SELECT 2 AS b"#, true, &cancel);
    assert!(
        result.error.is_none(),
        "first script must use server sql_mode: {:?}",
        result.error
    );
    assert_eq!(result.grids.len(), 2);
    assert_eq!(result.grids[0].columns, ["a\\"]);
    assert_eq!(result.grids[1].rows, vec![vec![Value::Integer(2)]]);
    drop(first);
    let mut driver = open(&config, cancel.clone()).unwrap();
    driver.objects().unwrap();
    assert_eq!(
        driver.schema_catalog().selected.as_deref(),
        Some("rustable_qa")
    );
    let run = |driver: &mut Box<dyn Driver>, sql: &str, safe| {
        let result = driver.execute(sql, safe, &cancel);
        assert!(result.error.is_none(), "{sql}: {:?}", result.error);
        result
    };
    run(
        &mut driver,
        "DROP TABLE IF EXISTS rustable_connector_smoke",
        false,
    );
    run(
        &mut driver,
        "CREATE ROWSTORE TABLE rustable_connector_smoke(id INT PRIMARY KEY, label VARCHAR(80))",
        false,
    );
    let insert = run(
        &mut driver,
        "INSERT INTO rustable_connector_smoke VALUES (1,'first')",
        false,
    );
    assert_eq!(insert.grids.first().unwrap().affected, 1);
    let empty = run(
        &mut driver,
        "SELECT id,label FROM rustable_connector_smoke WHERE 1=0",
        true,
    );
    assert_eq!(empty.grids[0].columns, ["id", "label"]);
    assert!(empty.grids[0].rows.is_empty());
    let objects = driver.objects().unwrap();
    let object = objects
        .iter()
        .find(|o| o.name == "rustable_connector_smoke")
        .unwrap();
    assert_eq!(object.columns.len(), 2);
    let browse = driver
        .browse(&Browse {
            table: object.name.clone(),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(browse.grid.rows.len(), 1);
    assert!(
        driver
            .definition(&object.name)
            .unwrap()
            .contains("rustable_connector_smoke")
    );
    assert!(
        driver
            .execute("DELETE FROM rustable_connector_smoke", true, &cancel)
            .error
            .is_some()
    );
    assert!(
        driver
            .execute("SELECT `count`()", true, &cancel)
            .error
            .is_some()
    );
    run(&mut driver, "BEGIN", false);
    assert_eq!(driver.transaction_state(), TransactionState::Active);
    run(
        &mut driver,
        "INSERT INTO rustable_connector_smoke VALUES(2,'rolled back')",
        false,
    );
    run(&mut driver, "ROLLBACK", true);
    assert_eq!(driver.transaction_state(), TransactionState::Idle);
    let count = run(
        &mut driver,
        "SELECT COUNT(*) FROM rustable_connector_smoke",
        true,
    );
    assert_eq!(count.grids[0].rows, vec![vec![Value::Integer(1)]]);
    run(
        &mut driver,
        "SET sql_mode='ANSI_QUOTES,NO_BACKSLASH_ESCAPES'; SELECT \"id\" FROM rustable_connector_smoke",
        false,
    );
    let mode_result = run(&mut driver, "SELECT @@sql_mode", false);
    let Value::Text(mode) = &mode_result.grids[0].rows[0][0] else {
        panic!("missing SQL mode")
    };
    eprintln!("SingleStore accepted SQL mode: {mode}");
    // SingleStore 9.0 ignores NO_BACKSLASH_ESCAPES; use the authoritative
    // server response instead of imposing MySQL's mode support on it.
    assert!(parse_mode(mode).ansi_quotes);
    assert_eq!(
        driver.sql_dialect(),
        crate::sql::Dialect::Mysql(parse_mode(mode))
    );
    assert!(
        driver
            .execute("SELECT missing_connector_column", false, &cancel)
            .error
            .is_some()
    );
    run(&mut driver, "SELECT 1", true); // Error suffix recovery must leave connection usable.
    run(&mut driver, "DROP TABLE rustable_connector_smoke", false);
}
