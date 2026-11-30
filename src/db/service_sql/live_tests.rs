//! Fixed opt-in disposable services only; never accepts arbitrary endpoints.
use super::*;
#[test]
#[ignore = "requires ClickHouse fixture on loopback48123 and RUSTABLE_CLICKHOUSE_QA=1"]
fn clickhouse_native_http_readonly_catalog_and_browse() {
    assert_eq!(std::env::var("RUSTABLE_CLICKHOUSE_QA").as_deref(), Ok("1"));
    let cancel = Arc::new(AtomicBool::new(false));
    let config = crate::service_connection::Settings {
        engine: Engine::ClickHouse,
        endpoint: "http://127.0.0.1:48123".into(),
        database: "rustable_qa".into(),
        username: "rustable".into(),
        account_id: String::new(),
    }
    .with_secret("rustable-clickhouse-test-only".into());
    let mut driver = ServiceSqlDriver::open(config, cancel.clone()).unwrap();
    assert_eq!(driver.sql_dialect(), crate::sql::Dialect::ClickHouse);
    let run = |driver: &mut ServiceSqlDriver, sql: &str, safe| {
        let result = driver.execute(sql, safe, &cancel);
        assert!(result.error.is_none(), "{sql}: {:?}", result.error);
        result
    };
    let version = run(&mut driver, "SELECT version()", true);
    eprintln!("ClickHouse version: {:?}", version.grids[0].rows);
    run(
        &mut driver,
        "DROP TABLE IF EXISTS rustable_connector_smoke",
        false,
    );
    run(
        &mut driver,
        "CREATE TABLE rustable_connector_smoke(id UInt64, label String, amount Decimal(18,4), optional Nullable(String)) ENGINE=Memory",
        false,
    );
    run(
        &mut driver,
        "INSERT INTO rustable_connector_smoke VALUES(1,'first',12345678901234.1234,NULL)",
        false,
    );
    let empty = run(
        &mut driver,
        "SELECT id,label FROM rustable_connector_smoke WHERE 0",
        true,
    );
    assert_eq!(empty.grids[0].columns, ["id", "label"]);
    assert!(empty.grids[0].rows.is_empty());
    assert!(
        driver
            .objects()
            .unwrap()
            .iter()
            .any(|o| o.name == "rustable_connector_smoke")
    );
    assert!(
        driver
            .definition("rustable_connector_smoke")
            .unwrap()
            .contains("Memory")
    );
    let data = driver
        .browse(&Browse {
            table: "rustable_connector_smoke".into(),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(data.grid.rows.len(), 1);
    assert_eq!(data.grid.rows[0][3], Value::Null);
    assert_eq!(
        data.grid.rows[0][2],
        Value::Text("12345678901234.1234".into())
    );
    // This goes directly through HTTP readonly=1, proving server enforcement,
    // not just the application's SQL classifier.
    assert!(
        driver
            .request(
                "INSERT INTO rustable_connector_smoke VALUES(2,'forbidden',1,NULL)",
                true
            )
            .is_err()
    );
    let count = run(
        &mut driver,
        "SELECT count() FROM rustable_connector_smoke",
        true,
    );
    assert_eq!(text(count.grids[0].rows[0].first()), "1");
    // The server resource limit must throw rather than silently truncate a grid.
    assert!(
        driver
            .request("SELECT number FROM numbers(100000)", true)
            .is_err()
    );
    run(&mut driver, "SELECT 1", true);
    run(&mut driver, "DROP TABLE rustable_connector_smoke", false);
}

#[test]
#[ignore = "requires libSQL fixture on loopback48081 and RUSTABLE_LIBSQL_QA=1"]
fn libsql_native_hrana_readonly_and_catalog() {
    assert_eq!(std::env::var("RUSTABLE_LIBSQL_QA").as_deref(), Ok("1"));
    let cancel = Arc::new(AtomicBool::new(false));
    let config = crate::service_connection::Settings {
        engine: Engine::Libsql,
        endpoint: "http://127.0.0.1:48081".into(),
        database: String::new(),
        username: String::new(),
        account_id: String::new(),
    }
    .with_secret(String::new());
    let mut driver = ServiceSqlDriver::open(config, cancel.clone()).unwrap();
    let run = |driver: &mut ServiceSqlDriver, sql: &str, safe| {
        let result = driver.execute(sql, safe, &cancel);
        assert!(result.error.is_none(), "{sql}: {:?}", result.error);
        result
    };
    let version = run(&mut driver, "SELECT sqlite_version()", true);
    eprintln!("libSQL SQLite version: {:?}", version.grids[0].rows);
    run(
        &mut driver,
        "DROP TABLE IF EXISTS rustable_connector_smoke",
        false,
    );
    run(
        &mut driver,
        "CREATE TABLE rustable_connector_smoke(id INTEGER PRIMARY KEY,label TEXT,raw BLOB)",
        false,
    );
    run(
        &mut driver,
        "INSERT INTO rustable_connector_smoke VALUES(1,'first',X'00FF')",
        false,
    );
    let empty = run(
        &mut driver,
        "SELECT id,label FROM rustable_connector_smoke WHERE 0",
        true,
    );
    assert_eq!(empty.grids[0].columns, ["id", "label"]);
    assert!(empty.grids[0].rows.is_empty());
    assert!(
        driver
            .objects()
            .unwrap()
            .iter()
            .any(|o| o.name == "rustable_connector_smoke")
    );
    let data = driver
        .browse(&Browse {
            table: "rustable_connector_smoke".into(),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(data.grid.rows[0][2], Value::Blob(vec![0, 255]));
    assert!(
        driver
            .request(
                "INSERT INTO rustable_connector_smoke VALUES(2,'forbidden',NULL)",
                true
            )
            .is_err()
    );
    let count = run(
        &mut driver,
        "SELECT count(*) FROM rustable_connector_smoke",
        true,
    );
    assert_eq!(count.grids[0].rows, vec![vec![Value::Integer(1)]]);
    // Safe requests close their stream; later explicit writes still work.
    run(&mut driver, "DROP TABLE rustable_connector_smoke", false);
}

#[test]
#[ignore = "requires libSQL fixture48081 plus delayed HTTP proxy48082 and RUSTABLE_LIBSQL_QA=1"]
fn libsql_native_delayed_classification_budget() {
    assert_eq!(std::env::var("RUSTABLE_LIBSQL_QA").as_deref(), Ok("1"));
    let make = || {
        let mut settings = crate::service_connection::Settings::new(Engine::Libsql);
        settings.endpoint = "http://127.0.0.1:48082".into();
        ServiceSqlDriver::open(
            settings.with_secret(String::new()),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap()
    };
    let mut unsafe_driver = make();
    let mut safe_driver = make();
    let mut baseline = Vec::new();
    let mut protected = Vec::new();
    for i in 0..10 {
        let start = std::time::Instant::now();
        let a = unsafe_driver.request("SELECT 42 AS answer", false).unwrap();
        let elapsed_a = start.elapsed().as_secs_f64() * 1000.;
        let start = std::time::Instant::now();
        let b = safe_driver.request("SELECT 42 AS answer", true).unwrap();
        let elapsed_b = start.elapsed().as_secs_f64() * 1000.;
        assert_eq!(a.rows, b.rows);
        assert_eq!(a.columns, b.columns);
        if i == 0 {
            eprintln!("libSQL 30ms HTTP RTT cold: unsafe={elapsed_a:.1}ms safe={elapsed_b:.1}ms");
        }
        if i >= 3 {
            baseline.push(elapsed_a);
            protected.push(elapsed_b);
        }
    }
    baseline.sort_by(f64::total_cmp);
    protected.sort_by(f64::total_cmp);
    eprintln!(
        "libSQL 30ms HTTP RTT warm (7 samples, 3 warmups): unsafe p50={:.1}ms p95={:.1}ms; Safe p50={:.1}ms p95={:.1}ms; expected request counts 10+20",
        baseline[3], baseline[6], protected[3], protected[6]
    );
    assert!(
        protected[3] < baseline[3] + 65.,
        "unexpected extra sequential wait"
    );
    assert!(
        safe_driver
            .request("SELECT missing_column FROM missing_table", true)
            .is_err()
    );
    assert!(safe_driver.request("SELECT 42 AS answer", true).is_ok());
}
