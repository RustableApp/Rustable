use super::compatible::*;
use super::*;
use crate::pg_compatible::Engine;
use std::sync::atomic::AtomicUsize;

#[test]
fn compatible_products_have_distinct_native_safety_prefixes() {
    assert_eq!(
        super::compatible::prefixes(Engine::Redshift, "SELECT 1", true),
        ["BEGIN READ ONLY"]
    );
    assert_eq!(
        super::compatible::prefixes(Engine::Redshift, "SELECT 1", false),
        &[] as &[&str]
    );
    assert!(
        super::compatible::prefixes(Engine::Cockroach, "SELECT 1", true)
            .contains(&"BEGIN READ ONLY")
    );
    assert!(super::compatible::prefixes(Engine::Greenplum, "ROLLBACK", true).is_empty());
}

/// One socket proxy delays each direction15ms and counts actual ReadyForQuery
/// messages, not SQL calls/TCP packets. Runs only against disposable port54329.
fn proxy() -> (u16, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    proxy_to(54329)
}
fn proxy_to(target_port: u16) -> (u16, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    assert!([54329, 54330].contains(&target_port));
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let groups = Arc::new(AtomicUsize::new(0));
    let count = groups.clone();
    let thread = std::thread::spawn(move || {
        let (downstream, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect(("127.0.0.1", target_port)).unwrap();
        downstream.set_nodelay(true).unwrap();
        upstream.set_nodelay(true).unwrap();
        fn forward(mut source: TcpStream, mut target: TcpStream, count: Option<Arc<AtomicUsize>>) {
            let shutdown = source.try_clone().unwrap();
            let (send, receive) = std::sync::mpsc::sync_channel(64);
            let reader = std::thread::spawn(move || {
                let mut buffer = [0u8; 65536];
                let mut pending = Vec::new();
                while let Ok(n) = source.read(&mut buffer) {
                    if n == 0 {
                        break;
                    }
                    if let Some(count) = &count {
                        pending.extend_from_slice(&buffer[..n]);
                        let mut offset = 0;
                        while pending.len() - offset >= 5 {
                            let length = u32::from_be_bytes(
                                pending[offset + 1..offset + 5].try_into().unwrap(),
                            ) as usize;
                            if pending.len() - offset < length + 1 {
                                break;
                            }
                            if pending[offset] == b'Z' {
                                count.fetch_add(1, Ordering::SeqCst);
                            }
                            offset += length + 1;
                        }
                        pending.drain(..offset);
                    }
                    if send
                        .send((
                            Instant::now() + Duration::from_millis(15),
                            buffer[..n].to_vec(),
                        ))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            while let Ok((deadline, bytes)) = receive.recv() {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                if target.write_all(&bytes).is_err() {
                    break;
                }
            }
            drop(receive);
            let _ = shutdown.shutdown(std::net::Shutdown::Both);
            let _ = target.shutdown(std::net::Shutdown::Both);
            reader.join().unwrap();
        }
        let reverse_source = upstream.try_clone().unwrap();
        let reverse_target = downstream.try_clone().unwrap();
        let reverse =
            std::thread::spawn(move || forward(reverse_source, reverse_target, Some(count)));
        forward(downstream, upstream, None);
        reverse.join().unwrap();
    });
    (port, groups, thread)
}

#[test]
#[ignore = "opted-in disposable PostgreSQL fixture; validates compatible protocol, not vendor service parity"]
fn compatible_text_protocol_and_wan_budget() {
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let (port, groups, proxy) = proxy();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = CompatibleDriver::open(
        crate::pg_compatible::Config {
            engine: Engine::Greenplum,
            connection: crate::connection::PostgresConfig {
                host: "127.0.0.1".into(),
                port,
                database: "rustable_qa".into(),
                user: "postgres".into(),
                password: "rustable_qa_only".into(),
                tls: crate::connection::PostgresTlsMode::Disable,
                ssh: None,
            },
        },
        cancel.clone(),
    )
    .unwrap();
    driver.inner.client.batch_execute("CREATE TEMP TABLE rustable_compat_probe(n int); CREATE TYPE pg_temp.rustable_compat_color AS ENUM ('red','blue')").unwrap();
    let mut baseline = Vec::new();
    let mut optimized = Vec::new();
    for i in 0..9 {
        let start = Instant::now();
        driver.inner.client.simple_query("SELECT 42").unwrap();
        let reference = start.elapsed().as_secs_f64() * 1000.;
        groups.store(0, Ordering::SeqCst);
        let start = Instant::now();
        let result = driver.execute("SELECT 42 AS answer", true, &cancel);
        let elapsed = start.elapsed().as_secs_f64() * 1000.;
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.grids[0].rows[0][0], Value::Integer(42));
        assert_eq!(
            groups.load(Ordering::SeqCst),
            1,
            "prefix/metadata/cleanup must share one exchange"
        );
        if i >= 2 {
            baseline.push(reference);
            optimized.push(elapsed);
        }
    }
    baseline.sort_by(f64::total_cmp);
    optimized.sort_by(f64::total_cmp);
    eprintln!(
        "Compatible text query,30ms RTT,7samples: p50={:.2}ms p95={:.2}ms; genuine single-exchange reference p50={:.2}ms",
        optimized[3], optimized[6], baseline[3]
    );
    assert!(
        optimized[3] < baseline[3] * 1.5,
        "unexpected extra exchange"
    );
    for query in [
        "SELECT 'red'::pg_temp.rustable_compat_color AS color WHERE false",
        "SELECT 'red'::pg_temp.rustable_compat_color AS color",
    ] {
        groups.store(0, Ordering::SeqCst);
        let result = driver.execute(query, true, &cancel);
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.grids[0].columns, ["color"]);
        assert_eq!(
            groups.load(Ordering::SeqCst),
            1,
            "custom type must not cause lookup"
        );
    }
    let bad = driver.inner.client.query_text_bounded_with_prefix(
        "INSERT INTO rustable_compat_probe VALUES (1)",
        std::iter::empty::<(&(dyn ToSql + Sync), Type)>(),
        &["SET LOCAL rustable_missing_parameter=1"],
        5000,
        BYTE_LIMIT,
    );
    assert!(bad.is_err());
    let count = driver.execute("SELECT count(*) FROM rustable_compat_probe", true, &cancel);
    assert!(count.error.is_none(), "{:?}", count.error);
    assert_eq!(
        count.grids[0].rows[0][0],
        Value::Integer(0),
        "failed setup must skip user statement"
    );
    groups.store(0, Ordering::SeqCst);
    let objects = driver.objects().unwrap();
    assert_eq!(
        groups.load(Ordering::SeqCst),
        1,
        "schema and columns share one catalog exchange"
    );
    if let Some(object) = objects.iter().find(|o| o.kind == "table") {
        groups.store(0, Ordering::SeqCst);
        let page = driver
            .browse(&Browse {
                table: object.name.clone(),
                limit: 2,
                ..Default::default()
            })
            .unwrap();
        assert!(page.grid.rows.len() <= 2);
        assert_eq!(
            groups.load(Ordering::SeqCst),
            1,
            "browse must not describe or resolve result types"
        );
    }
    let begin = driver.execute("BEGIN", false, &cancel);
    assert!(begin.error.is_none(), "{:?}", begin.error);
    assert_eq!(driver.transaction_state(), TransactionState::Active);
    let rollback = driver.execute("ROLLBACK", true, &cancel);
    assert!(rollback.error.is_none());
    assert_eq!(driver.transaction_state(), TransactionState::Idle);
    drop(driver);
    proxy.join().unwrap();
}

#[test]
#[ignore = "requires CockroachDB fixture on loopback54330 and RUSTABLE_COCKROACH_QA=1"]
fn cockroach_native_catalog_readonly_and_transactions() {
    assert_eq!(std::env::var("RUSTABLE_COCKROACH_QA").as_deref(), Ok("1"));
    let cancel = Arc::new(AtomicBool::new(false));
    let (port, groups, proxy_thread) = proxy_to(54330);
    let mut driver = CompatibleDriver::open(
        crate::pg_compatible::Config {
            engine: Engine::Cockroach,
            connection: crate::connection::PostgresConfig {
                host: "127.0.0.1".into(),
                port,
                database: "defaultdb".into(),
                user: "root".into(),
                password: String::new(),
                tls: crate::connection::PostgresTlsMode::Disable,
                ssh: None,
            },
        },
        cancel.clone(),
    )
    .unwrap();
    let run = |driver: &mut CompatibleDriver, sql: &str, safe| {
        groups.store(0, Ordering::SeqCst);
        let result = driver.execute(sql, safe, &cancel);
        assert!(result.error.is_none(), "{sql}: {:?}", result.error);
        assert_eq!(
            groups.load(Ordering::SeqCst),
            1,
            "one ReadyForQuery exchange for {sql}"
        );
        result
    };
    let version = run(&mut driver, "SELECT version()", true);
    eprintln!("CockroachDB version: {:?}", version.grids[0].rows);
    run(
        &mut driver,
        "DROP TABLE IF EXISTS rustable_connector_smoke",
        false,
    );
    run(
        &mut driver,
        "CREATE TABLE rustable_connector_smoke(id INT PRIMARY KEY,label STRING, amount DECIMAL)",
        false,
    );
    run(
        &mut driver,
        "INSERT INTO rustable_connector_smoke VALUES(1,'first',12345678901234567890.1234)",
        false,
    );
    let empty = run(
        &mut driver,
        "SELECT id,label FROM rustable_connector_smoke WHERE false",
        true,
    );
    assert_eq!(empty.grids[0].columns, ["id", "label"]);
    assert!(empty.grids[0].rows.is_empty());
    groups.store(0, Ordering::SeqCst);
    let objects = driver.objects().unwrap();
    assert_eq!(groups.load(Ordering::SeqCst), 1, "one catalog exchange");
    let object = objects
        .iter()
        .find(|o| o.display_name.as_deref() == Some("rustable_connector_smoke"))
        .unwrap();
    assert_eq!(object.columns.len(), 3);
    groups.store(0, Ordering::SeqCst);
    let data = driver
        .browse(&Browse {
            table: object.name.clone(),
            limit: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(groups.load(Ordering::SeqCst), 1, "one browse exchange");
    assert_eq!(data.grid.rows.len(), 1);
    assert_eq!(
        data.grid.rows[0][2],
        Value::Text("12345678901234567890.1234".into())
    );
    assert!(
        driver
            .definition(&object.name)
            .unwrap()
            .contains("rustable_connector_smoke")
    );
    // Bypass the application classifier to prove native BEGIN READ ONLY
    // enforcement inside the same extended-protocol Sync group.
    let forbidden = driver.inner.client.query_text_bounded_read_only(
        "INSERT INTO rustable_connector_smoke VALUES(2,'forbidden',0)",
        std::iter::empty::<(&(dyn ToSql + Sync), Type)>(),
        10,
        4096,
    );
    assert!(
        forbidden.is_err(),
        "server must reject a write under read-only prefixes"
    );
    driver.inner.client.check_connection().unwrap();
    driver.inner.client.batch_execute("ROLLBACK").unwrap();
    let count = run(
        &mut driver,
        "SELECT count(*) FROM rustable_connector_smoke",
        true,
    );
    assert_eq!(count.grids[0].rows, vec![vec![Value::Integer(1)]]);
    run(&mut driver, "BEGIN", false);
    assert_eq!(driver.transaction_state(), TransactionState::Active);
    assert!(
        driver.execute("SELECT 1", true, &cancel).error.is_some(),
        "Safe mode must not commit or roll back the user's transaction"
    );
    run(
        &mut driver,
        "INSERT INTO rustable_connector_smoke VALUES(3,'rollback',0)",
        false,
    );
    run(&mut driver, "ROLLBACK", true);
    assert_eq!(driver.transaction_state(), TransactionState::Idle);
    let count = run(
        &mut driver,
        "SELECT count(*) FROM rustable_connector_smoke",
        true,
    );
    assert_eq!(count.grids[0].rows, vec![vec![Value::Integer(1)]]);
    assert!(
        driver
            .execute("SELECT missing_connector_column", true, &cancel)
            .error
            .is_some()
    );
    assert_eq!(
        driver.transaction_state(),
        TransactionState::Idle,
        "owned error cleanup must finish"
    );
    run(
        &mut driver,
        "INSERT INTO rustable_connector_smoke VALUES(7,'safe off after error',0)",
        false,
    );
    let mut reference = Vec::new();
    let mut protected = Vec::new();
    for sample in 0..9 {
        groups.store(0, Ordering::SeqCst);
        let started = Instant::now();
        driver.inner.client.simple_query("SELECT 42").unwrap();
        let baseline = started.elapsed().as_secs_f64() * 1000.;
        assert_eq!(groups.load(Ordering::SeqCst), 1);
        let started = Instant::now();
        run(&mut driver, "SELECT 42", true);
        let elapsed = started.elapsed().as_secs_f64() * 1000.;
        if sample >= 2 {
            reference.push(baseline);
            protected.push(elapsed);
        }
    }
    reference.sort_by(f64::total_cmp);
    protected.sort_by(f64::total_cmp);
    eprintln!(
        "Cockroach real-server 30ms proxy: reference p50={:.1}ms; protected p50={:.1}ms p95={:.1}ms; 7 samples,2warmups; each1exchange",
        reference[3], protected[3], protected[6]
    );
    assert!(
        protected[3] < reference[3] + 20.,
        "owned read-only wrapper must not add a sequential RTT"
    );
    run(&mut driver, "DROP TABLE rustable_connector_smoke", false);
    drop(driver);
    proxy_thread.join().unwrap();
}

#[test]
#[ignore = "opted-in disposable PostgreSQL54329; verifies compatible wrapper protocol, not Redshift/Greenplum parity"]
fn owned_readonly_compatible_wrappers_gate_mutations_and_cleanup() {
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    for engine in [Engine::Redshift, Engine::Greenplum] {
        let (port, groups, proxy_thread) = proxy();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut driver = CompatibleDriver::open(
            crate::pg_compatible::Config {
                engine,
                connection: crate::connection::PostgresConfig {
                    host: "127.0.0.1".into(),
                    port,
                    database: "rustable_qa".into(),
                    user: "postgres".into(),
                    password: "rustable_qa_only".into(),
                    tls: crate::connection::PostgresTlsMode::Disable,
                    ssh: None,
                },
            },
            cancel.clone(),
        )
        .unwrap();
        let run = |driver: &mut CompatibleDriver, sql: &str, safe| {
            groups.store(0, Ordering::SeqCst);
            let result = driver.execute(sql, safe, &cancel);
            assert!(
                result.error.is_none(),
                "{engine:?} {sql}: {:?}",
                result.error
            );
            assert_eq!(
                groups.load(Ordering::SeqCst),
                1,
                "healthy operation must use one exchange"
            );
            result
        };
        run(
            &mut driver,
            "DROP TABLE IF EXISTS public.rustable_owned_readonly_probe",
            false,
        );
        run(
            &mut driver,
            "CREATE TABLE public.rustable_owned_readonly_probe(id INT)",
            false,
        );
        for _ in 0..2 {
            let empty = run(
                &mut driver,
                "SELECT id FROM public.rustable_owned_readonly_probe WHERE false",
                true,
            );
            assert_eq!(empty.grids[0].columns, ["id"]);
            assert!(empty.grids[0].rows.is_empty());
            assert_eq!(driver.transaction_state(), TransactionState::Idle);
        }
        groups.store(0, Ordering::SeqCst);
        let failed=driver.execute("WITH changed AS (INSERT INTO public.rustable_owned_readonly_probe VALUES(1) RETURNING id) SELECT * FROM changed",true,&cancel);
        assert!(
            failed.error.is_some(),
            "mutation hidden in read-shaped statement must fail server-side"
        );
        assert_eq!(
            groups.load(Ordering::SeqCst),
            2,
            "failed operation plus exceptional rollback"
        );
        assert_eq!(driver.transaction_state(), TransactionState::Idle);
        let count = run(
            &mut driver,
            "SELECT COUNT(*) FROM public.rustable_owned_readonly_probe",
            true,
        );
        assert_eq!(count.grids[0].rows, vec![vec![Value::Integer(0)]]);
        run(&mut driver, "BEGIN", false);
        groups.store(0, Ordering::SeqCst);
        assert!(
            driver
                .execute("SELECT 1", true, &cancel)
                .error
                .unwrap()
                .contains("Finish the current transaction")
        );
        assert_eq!(
            groups.load(Ordering::SeqCst),
            0,
            "user transaction must be untouched"
        );
        run(&mut driver, "ROLLBACK", true);
        run(
            &mut driver,
            "INSERT INTO public.rustable_owned_readonly_probe VALUES(2)",
            false,
        );
        let rows = run(
            &mut driver,
            "SELECT id FROM public.rustable_owned_readonly_probe",
            true,
        );
        assert_eq!(rows.grids[0].rows, vec![vec![Value::Integer(2)]]);
        groups.store(0, Ordering::SeqCst);
        let objects = driver.objects().unwrap();
        assert_eq!(
            groups.load(Ordering::SeqCst),
            1,
            "catalog must share owned transaction exchange"
        );
        let object = objects
            .iter()
            .find(|o| o.display_name.as_deref() == Some("rustable_owned_readonly_probe"))
            .unwrap();
        groups.store(0, Ordering::SeqCst);
        let page = driver
            .browse(&Browse {
                table: object.name.clone(),
                limit: 10,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            groups.load(Ordering::SeqCst),
            1,
            "browse must share owned transaction exchange"
        );
        assert_eq!(page.grid.rows, vec![vec![Value::Integer(2)]]);
        run(
            &mut driver,
            "DROP TABLE public.rustable_owned_readonly_probe",
            false,
        );
        drop(driver);
        proxy_thread.join().unwrap();
        eprintln!(
            "{engine:?} owned transaction protocol: healthy1Sync,error+cleanup2Sync,active-user-tx refusal0Sync"
        );
    }
}

#[test]
#[ignore = "requires pinned disposable genuine Greenplum7.1 fixture on loopback43323"]
fn genuine_greenplum_catalog_browse_safety_transactions_and_cancel() {
    assert_eq!(std::env::var("RUSTABLE_GREENPLUM_QA").as_deref(), Ok("1"));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = CompatibleDriver::open(
        crate::pg_compatible::Config {
            engine: Engine::Greenplum,
            connection: crate::connection::PostgresConfig {
                host: "127.0.0.1".into(),
                port: 43323,
                database: "rustable_qa".into(),
                user: "gpadmin".into(),
                password: "rustable-disposable-only".into(),
                tls: crate::connection::PostgresTlsMode::Disable,
                ssh: None,
            },
        },
        cancel.clone(),
    )
    .unwrap();
    fn run(
        driver: &mut CompatibleDriver,
        cancel: &AtomicBool,
        sql: &str,
        safe: bool,
    ) -> ScriptResult {
        let result = driver.execute(sql, safe, cancel);
        assert!(result.error.is_none(), "{sql}: {:?}", result.error);
        result
    }
    let version = run(&mut driver, &cancel, "SELECT version()", true);
    let version = super::super::display(&version.grids[0].rows[0][0]);
    assert!(
        version.contains("Greenplum Database 7.1.0"),
        "must be genuine pinned engine: {version}"
    );
    eprintln!("Actual server: {version}");
    run(&mut driver, &cancel, "SET statement_timeout = '5s'", false);
    run(
        &mut driver,
        &cancel,
        "DROP TABLE IF EXISTS public.rustable_greenplum_probe",
        false,
    );
    run(
        &mut driver,
        &cancel,
        "CREATE TABLE public.rustable_greenplum_probe(id INT, label TEXT, amount NUMERIC(20,4)) DISTRIBUTED BY (id)",
        false,
    );
    run(
        &mut driver,
        &cancel,
        "INSERT INTO public.rustable_greenplum_probe VALUES (1,'日本',123.4500)",
        false,
    );
    let objects = driver.objects().unwrap();
    let table = objects
        .iter()
        .find(|object| object.display_name() == "rustable_greenplum_probe")
        .expect("native catalog table")
        .name
        .clone();
    let browsed = driver
        .browse(&Browse {
            table,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(browsed.grid.columns, ["id", "label", "amount"]);
    assert_eq!(browsed.grid.rows[0][1], Value::Text("日本".into()));
    assert_eq!(browsed.grid.rows[0][2], Value::Text("123.4500".into()));
    let empty = run(
        &mut driver,
        &cancel,
        "SELECT id,label FROM public.rustable_greenplum_probe WHERE false",
        true,
    );
    assert_eq!(empty.grids[0].columns, ["id", "label"]);
    assert!(empty.grids[0].rows.is_empty());
    run(
        &mut driver,
        &cancel,
        "CREATE OR REPLACE FUNCTION public.rustable_greenplum_mutation() RETURNS INT AS $$ BEGIN INSERT INTO public.rustable_greenplum_probe VALUES(9,'hidden',0); RETURN 9; END $$ LANGUAGE plpgsql VOLATILE",
        false,
    );
    let denied = driver.execute("SELECT public.rustable_greenplum_mutation()", true, &cancel);
    let error = denied
        .error
        .expect("server must refuse hidden write in Safe query");
    assert!(
        error.to_ascii_lowercase().contains("read-only"),
        "actual server enforcement: {error}"
    );
    assert_eq!(driver.transaction_state(), TransactionState::Idle);
    run(&mut driver, &cancel, "BEGIN", false);
    assert_eq!(driver.transaction_state(), TransactionState::Active);
    assert!(driver.execute("SELECT 1", true, &cancel).error.is_some());
    run(
        &mut driver,
        &cancel,
        "INSERT INTO public.rustable_greenplum_probe VALUES(2,'rolled back',0)",
        false,
    );
    run(&mut driver, &cancel, "ROLLBACK", true);
    let count = run(
        &mut driver,
        &cancel,
        "SELECT COUNT(*) FROM public.rustable_greenplum_probe",
        true,
    );
    assert_eq!(count.grids[0].rows[0][0], Value::Integer(1));
    assert!(
        driver
            .execute(
                "SELECT * FROM public.rustable_missing_greenplum_table",
                true,
                &cancel
            )
            .error
            .is_some()
    );
    run(&mut driver, &cancel, "SELECT 1", true);
    let signal = cancel.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        signal.store(true, Ordering::Release);
    });
    let started = Instant::now();
    let stopped = driver.execute("SELECT pg_sleep(20)", true, &cancel);
    thread.join().unwrap();
    assert!(stopped.error.is_some());
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "cancel must beat fixture statement_timeout"
    );
    cancel.store(false, Ordering::Release);
    run(&mut driver, &cancel, "SELECT 1", true);
    run(
        &mut driver,
        &cancel,
        "DROP FUNCTION public.rustable_greenplum_mutation()",
        false,
    );
    run(
        &mut driver,
        &cancel,
        "DROP TABLE public.rustable_greenplum_probe",
        false,
    );
    eprintln!(
        "Greenplum native catalog/browse/empty typing/server read-only/explicit rollback/error/cancel recovery passed"
    );
}

#[test]
#[ignore = "requires disposable genuine Greenplum TLS fixture and isolated fixture CA"]
fn genuine_greenplum_tls_identity_and_verified_safe_query() {
    use crate::connection::PostgresTlsMode;
    assert_eq!(std::env::var("RUSTABLE_GREENPLUM_QA").as_deref(), Ok("1"));
    let cancel = Arc::new(AtomicBool::new(false));
    let config = crate::pg_compatible::Config {
        engine: Engine::Greenplum,
        connection: crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port: 43323,
            database: "rustable_qa".into(),
            user: "gpadmin".into(),
            password: "rustable-disposable-only".into(),
            tls: PostgresTlsMode::Require,
            ssh: None,
        },
    };
    // Public factory exercises real encryption, but Require deliberately does not verify identity.
    let mut driver = CompatibleDriver::open(config.clone(), cancel.clone()).unwrap();
    let encrypted = driver.execute(
        "SELECT ssl FROM pg_stat_ssl WHERE pid=pg_backend_pid()",
        true,
        &cancel,
    );
    assert!(encrypted.error.is_none(), "{:?}", encrypted.error);
    assert_eq!(encrypted.grids[0].rows[0][0], Value::Integer(1));
    for mode in [PostgresTlsMode::VerifyCa, PostgresTlsMode::VerifyFull] {
        let mut untrusted = config.clone();
        untrusted.connection.tls = mode;
        assert!(
            CompatibleDriver::open(untrusted, cancel.clone()).is_err(),
            "untrusted fixture CA must fail {mode:?}"
        );
    }
    // Custom-CA profile configuration is not currently exposed. Inject trust only into this
    // test's native connector, preserving real hostname validation and production driver queries.
    let certificate =
        std::fs::read(std::env::var_os("RUSTABLE_GREENPLUM_TEST_CA").expect("fixture CA path"))
            .unwrap();
    let tls = native_tls::TlsConnector::builder()
        .add_root_certificate(native_tls::Certificate::from_pem(&certificate).unwrap())
        .build()
        .unwrap();
    let connector = MakeTlsConnector::new(tls);
    let connection = |host: &str| {
        let mut c = ::postgres::Config::new();
        c.host(host)
            .hostaddr(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
            .port(43323)
            .dbname("rustable_qa")
            .user("gpadmin")
            .password("rustable-disposable-only")
            .connect_timeout(Duration::from_secs(5))
            .ssl_mode(tokio_postgres::config::SslMode::Require);
        c
    };
    assert!(
        connection("127.0.0.1").connect(connector.clone()).is_err(),
        "trusted CA must not bypass wrong hostname"
    );
    driver.inner.client = connection("localhost")
        .connect(connector.clone())
        .expect("trusted CA and matching DNS name");
    driver.inner.config.host = "localhost".into();
    driver.inner.config.tls = PostgresTlsMode::VerifyFull;
    driver.inner.tls = Some(connector);
    let version = driver.execute(
        "SELECT version(), ssl FROM pg_stat_ssl WHERE pid=pg_backend_pid()",
        true,
        &cancel,
    );
    assert!(version.error.is_none(), "{:?}", version.error);
    assert!(
        super::super::display(&version.grids[0].rows[0][0]).contains("Greenplum Database 7.1.0")
    );
    assert_eq!(version.grids[0].rows[0][1], Value::Integer(1));
    driver.objects().unwrap();
    let signal = cancel.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        signal.store(true, Ordering::Release);
    });
    let start = Instant::now();
    let result = driver.execute("SELECT pg_sleep(20)", true, &cancel);
    thread.join().unwrap();
    assert!(result.error.is_some());
    assert!(start.elapsed() < Duration::from_secs(4));
    cancel.store(false, Ordering::Release);
    assert!(driver.execute("SELECT 1", true, &cancel).error.is_none());
    eprintln!(
        "Genuine Greenplum7.1: encrypted public factory, untrusted CA rejection, isolated trusted CA+DNS success, trusted CA+wrong DNS rejection, verified Safe/catalog/cancel/reuse PASS"
    );
}
