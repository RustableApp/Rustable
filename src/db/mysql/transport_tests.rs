//! Fault injection against disposable local MySQL/MariaDB servers only.
use super::*;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};

fn packet(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header)?;
    let length =
        usize::from(header[0]) | (usize::from(header[1]) << 8) | (usize::from(header[2]) << 16);
    if length > 1024 * 1024 {
        return Err(std::io::Error::other("fault fixture packet exceeds 1 MiB"));
    }
    let mut bytes = vec![0; length + 4];
    bytes[..4].copy_from_slice(&header);
    stream.read_exact(&mut bytes[4..])?;
    Ok(bytes)
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn lost_mysql_commit_reply_reports_unknown_outcome_without_replay() {
    lost_transaction_reply(true, false, false);
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn lost_mysql_rollback_reply_disconnects_without_claiming_cleanup_succeeded() {
    lost_transaction_reply(false, false, false);
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn lost_csv_commit_reply_reports_unknown_outcome_without_replay() {
    lost_transaction_reply(true, true, false);
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn lost_csv_rollback_reply_disconnects_without_claiming_cleanup_succeeded() {
    lost_transaction_reply(false, true, false);
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn stalled_mysql_commit_reply_aborts_on_cancel_without_replay() {
    lost_transaction_reply(true, false, true);
}
#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn stalled_mysql_rollback_reply_aborts_on_cancel_without_claiming_confirmation() {
    lost_transaction_reply(false, false, true);
}
#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn stalled_csv_commit_reply_aborts_on_cancel_without_replay() {
    lost_transaction_reply(true, true, true);
}
#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn stalled_csv_rollback_reply_aborts_on_cancel_without_claiming_confirmation() {
    lost_transaction_reply(false, true, true);
}

fn lost_transaction_reply(commit: bool, csv: bool, stall: bool) {
    let table = match (commit, csv) {
        (true, false) => "lost_commit_probe",
        (false, false) => "lost_rollback_probe",
        (true, true) => "lost_csv_commit_probe",
        (false, true) => "lost_csv_rollback_probe",
    };
    let command = if commit {
        b"COMMIT".as_slice()
    } else {
        b"ROLLBACK".as_slice()
    };
    let target_port = std::env::var("RUSTABLE_MYSQL_TEST_PORT")
        .unwrap()
        .parse()
        .unwrap();
    assert!([43316, 43317].contains(&target_port));
    let config = MysqlConfig {
        host: "127.0.0.1".into(),
        port: target_port,
        user: "rustable".into(),
        password: "rustable-test-only".into(),
        database: "rustable_test".into(),
        tls: false,
        read_timeout: Duration::from_secs(if stall { 120 } else { 5 }),
        ..Default::default()
    };
    let mut observer = Conn::new(OptsBuilder::from(&config)).unwrap();
    observer
        .query_drop(format!("DROP TABLE IF EXISTS {table}"))
        .unwrap();
    observer.query_drop(format!("CREATE TABLE {table}(id INT AUTO_INCREMENT PRIMARY KEY, label VARCHAR(20)) ENGINE=InnoDB")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let armed = Arc::new(AtomicBool::new(false));
    let (sent, received) = std::sync::mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_proxy = cancel.clone();
    let proxy = std::thread::spawn(move || {
        let (mut downstream, _) = listener.accept().unwrap();
        let mut upstream = TcpStream::connect(("127.0.0.1", target_port)).unwrap();
        upstream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        downstream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut input = downstream.try_clone().unwrap();
        let mut output = upstream.try_clone().unwrap();
        let request_armed = armed.clone();
        let (closed, closure) = std::sync::mpsc::channel();
        let requests = std::thread::spawn(move || {
            while let Ok(bytes) = packet(&mut input) {
                // COM_QUERY, followed by the exact command emitted by apply.
                if bytes.get(4) == Some(&3) && bytes.get(5..) == Some(command) {
                    request_armed.store(true, Ordering::Release);
                }
                if output.write_all(&bytes).is_err() {
                    break;
                }
            }
            let _ = output.shutdown(Shutdown::Both);
            let _ = closed.send(());
        });
        while let Ok(bytes) = packet(&mut upstream) {
            if armed.load(Ordering::Acquire) {
                // Consume the real server reply, but never let the client see it.
                let _ = sent.send(bytes);
                if stall {
                    // The real transaction already finished. Keep its reply
                    // hidden and socket open until client-side cancellation.
                    cancel_proxy.store(true, Ordering::Release);
                    closure.recv_timeout(Duration::from_secs(4)).expect(
                        "client must close stalled finalization before its120s read timeout",
                    );
                }
                break;
            }
            if downstream.write_all(&bytes).is_err() {
                break;
            }
        }
        let _ = downstream.shutdown(Shutdown::Both);
        let _ = upstream.shutdown(Shutdown::Both);
        requests.join().unwrap();
    });
    let mut proxy_config = config.clone();
    proxy_config.port = port;
    let mut driver = MysqlDriver::connect(&proxy_config).unwrap();
    driver.set_cancellation(cancel.clone());
    // Non-strict truncation forces apply to roll back after the insert executes.
    if !commit {
        driver
            .conn()
            .unwrap()
            .query_drop("SET sql_mode=''")
            .unwrap();
    }
    let label = if commit {
        "saved once"
    } else {
        "this value is longer than twenty characters"
    };
    let (request, plan) = if csv {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), format!("label\n{label}\n")).unwrap();
        let preview = csv_preview::load(
            file.path(),
            Default::default(),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        (
            Some(csv_import::Request {
                source: preview.source.unwrap(),
                options: preview.options,
                table: table.into(),
                schema: Some("rustable_test".into()),
                columns: driver
                    .catalog_objects(Some(table))
                    .unwrap()
                    .remove(0)
                    .columns,
                destinations: vec![Some(1)],
                empty_as_null: false,
                postgres_inserts: false,
            }),
            ChangePlan::default(),
        )
    } else {
        (
            None,
            driver
                .plan(&[Change::InsertRow {
                    id: 1,
                    table: table.into(),
                    fields: vec![("label".into(), Value::Text(label.into()))],
                }])
                .unwrap(),
        )
    };
    let run = |driver: &mut MysqlDriver| match &request {
        Some(request) => driver.import_csv(request, &cancel).map(|_| ()),
        None => driver.apply(&plan),
    };
    let started = std::time::Instant::now();
    let error = run(&mut driver).unwrap_err();
    if stall {
        assert!(started.elapsed() < Duration::from_secs(3), "{error}");
    }
    assert!(
        error.to_lowercase().contains(if commit {
            "commit outcome is unknown"
        } else {
            "rollback could not be confirmed"
        }),
        "{error}"
    );
    assert_eq!(driver.transaction_state(), TransactionState::Disconnected);
    let reply = received.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(
        reply.get(4),
        Some(&0),
        "server actually acknowledged the transaction command with an OK packet"
    );
    proxy.join().unwrap();
    let rows: Vec<String> = observer
        .query(format!("SELECT label FROM {table}"))
        .unwrap();
    assert_eq!(rows, if commit { vec!["saved once"] } else { vec![] });
    cancel.store(false, Ordering::Release);
    assert!(
        run(&mut driver).unwrap_err().contains("disconnected"),
        "disconnected session cannot replay the batch"
    );
    let count: Option<u64> = observer
        .query_first(format!("SELECT COUNT(*) FROM {table}"))
        .unwrap();
    assert_eq!(count, Some(if commit { 1 } else { 0 }));
    observer.query_drop(format!("DROP TABLE {table}")).unwrap();
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture; simulates 30 ms request latency"]
fn metadata_batch_uses_one_wire_request() {
    let target_port = std::env::var("RUSTABLE_MYSQL_TEST_PORT")
        .unwrap()
        .parse()
        .unwrap();
    assert!([43316, 43317].contains(&target_port));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let enabled = Arc::new(AtomicBool::new(false));
    let commands = Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let protocol = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let proxy_protocol = protocol.clone();
    let proxy_enabled = enabled.clone();
    let proxy_commands = commands.clone();
    let proxy = std::thread::spawn(move || {
        let (mut downstream, _) = listener.accept().unwrap();
        let mut upstream = TcpStream::connect(("127.0.0.1", target_port)).unwrap();
        for socket in [&upstream, &downstream] {
            socket.set_nodelay(true).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
        }
        let mut input = downstream.try_clone().unwrap();
        let mut output = upstream.try_clone().unwrap();
        let requests = std::thread::spawn(move || {
            while let Ok(bytes) = packet(&mut input) {
                if proxy_enabled.load(Ordering::Acquire) {
                    let command = bytes[4];
                    proxy_protocol.lock().unwrap().push(command);
                    if command == 3 {
                        proxy_commands.lock().unwrap().push(bytes[5..].to_vec());
                    }
                    if matches!(command, 3 | 22 | 23) {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                }
                if output.write_all(&bytes).is_err() {
                    break;
                }
            }
            let _ = output.shutdown(Shutdown::Both);
        });
        while let Ok(bytes) = packet(&mut upstream) {
            if downstream.write_all(&bytes).is_err() {
                break;
            }
        }
        let _ = downstream.shutdown(Shutdown::Both);
        let _ = upstream.shutdown(Shutdown::Both);
        requests.join().unwrap();
    });
    let config = MysqlConfig {
        host: "127.0.0.1".into(),
        port,
        user: "rustable".into(),
        password: "rustable-test-only".into(),
        database: "rustable_test".into(),
        tls: false,
        read_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    let mut driver = MysqlDriver::connect(&config).unwrap();
    driver.conn().unwrap().query_drop("CREATE TEMPORARY TABLE wire_metadata_probe(id INT PRIMARY KEY, label VARCHAR(20), INDEX by_label(label))").unwrap();
    let definition = "SHOW CREATE TABLE `rustable_test`.`wire_metadata_probe`";
    let indexes = "SHOW INDEX FROM `rustable_test`.`wire_metadata_probe`";
    let triggers = "SELECT TRIGGER_NAME FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA='rustable_test' AND EVENT_OBJECT_TABLE='wire_metadata_probe' ORDER BY TRIGGER_NAME";
    enabled.store(true, Ordering::Release);
    let mut separate_times = Vec::new();
    let mut batched_times = Vec::new();
    for _ in 0..5 {
        commands.lock().unwrap().clear();
        let started = std::time::Instant::now();
        let mut separate = driver.metadata_query_sets(definition).unwrap();
        separate.extend(driver.metadata_query_sets(indexes).unwrap());
        separate.extend(driver.metadata_query_sets(triggers).unwrap());
        separate_times.push(started.elapsed());
        assert_eq!(commands.lock().unwrap().len(), 3);
        commands.lock().unwrap().clear();
        let started = std::time::Instant::now();
        let batched = driver
            .metadata_query_sets(&format!("{definition}; {indexes}; {triggers}"))
            .unwrap();
        batched_times.push(started.elapsed());
        assert_eq!(
            commands.lock().unwrap().as_slice(),
            [format!("{definition}; {indexes}; {triggers}").into_bytes()]
        );
        assert_eq!(
            batched, separate,
            "batching preserves all three complete result sets"
        );
    }
    separate_times.sort();
    batched_times.sort();
    eprintln!(
        "30 ms simulated request delay: separate median {:?}; batched median {:?}",
        separate_times[2], batched_times[2]
    );
    commands.lock().unwrap().clear();
    let (indexes, _) = driver
        .table_metadata("rustable_test", "wire_metadata_probe")
        .unwrap();
    assert!(indexes.iter().any(|index| index.name == "by_label"));
    let captured = commands.lock().unwrap().clone();
    assert_eq!(
        captured
            .iter()
            .filter(|query| query.starts_with(b"SHOW "))
            .count(),
        1
    );
    assert_eq!(
        captured.len(),
        1,
        "definition, indexes and trigger list share one request"
    );
    let metadata_sql = String::from_utf8(captured[0].clone()).unwrap();
    assert!(metadata_sql.starts_with(&format!(
        "{definition}; SHOW INDEX FROM `rustable_test`.`wire_metadata_probe`; SELECT TRIGGER_NAME"
    )));
    enabled.store(false, Ordering::Release);
    let values = (0..502)
        .map(|id| format!("({id},'row')"))
        .collect::<Vec<_>>()
        .join(",");
    driver
        .conn()
        .unwrap()
        .query_drop(format!("INSERT INTO wire_metadata_probe VALUES {values}"))
        .unwrap();
    enabled.store(true, Ordering::Release);
    protocol.lock().unwrap().clear();
    let started = std::time::Instant::now();
    commands.lock().unwrap().clear();
    let first = driver
        .browse(&Browse {
            table: "wire_metadata_probe".into(),
            sort: Some(("id".into(), false)),
            ..Default::default()
        })
        .unwrap();
    let first_elapsed = started.elapsed();
    assert_eq!(first.grid.rows.len(), 500);
    let browse_queries = commands
        .lock()
        .unwrap()
        .iter()
        .map(|query| String::from_utf8_lossy(query).into_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        browse_queries
            .iter()
            .map(|query| query.matches("SHOW CREATE TABLE").count())
            .sum::<usize>(),
        1,
        "browse must not fetch the same definition twice: {browse_queries:?}"
    );
    assert!(
        first
            .indexes
            .iter()
            .any(|index| index.name == "by_label" && index.ddl.contains("wire_metadata_probe"))
    );

    assert_eq!(
        protocol
            .lock()
            .unwrap()
            .iter()
            .filter(|&&command| command == 22)
            .count(),
        1
    );
    protocol.lock().unwrap().clear();
    let started = std::time::Instant::now();
    let next = driver
        .browse(&Browse {
            table: "wire_metadata_probe".into(),
            sort: Some(("id".into(), false)),
            offset: 500,
            ..Default::default()
        })
        .unwrap();
    let next_elapsed = started.elapsed();
    assert_eq!(next.grid.rows.len(), 2);
    assert_eq!(next.grid.rows[0][0], Value::Integer(500));
    let captured = protocol.lock().unwrap().clone();
    assert!(
        !captured.contains(&22),
        "next page must reuse the prepared statement: {captured:?}"
    );
    assert_eq!(captured.iter().filter(|&&command| command == 23).count(), 1);
    assert_eq!(first.sql, next.sql);
    assert_eq!(next.parameters.last(), Some(&Value::Integer(500)));
    eprintln!(
        "30 ms simulated request delay: first browse {first_elapsed:?}; next page {next_elapsed:?}"
    );
    enabled.store(false, Ordering::Release);
    driver
        .conn()
        .unwrap()
        .query_drop("DROP TABLE IF EXISTS wire_trigger_batch_probe")
        .unwrap();
    driver
        .conn()
        .unwrap()
        .query_drop(
            "CREATE TABLE wire_trigger_batch_probe(id INT PRIMARY KEY, n INT) ENGINE=InnoDB",
        )
        .unwrap();
    let names = (0..65)
        .map(|i| format!("wire_trigger_batch_{i:03}"))
        .collect::<Vec<_>>();
    for name in &names {
        driver.conn().unwrap().query_drop(format!("CREATE TRIGGER {} BEFORE INSERT ON wire_trigger_batch_probe FOR EACH ROW SET NEW.n=COALESCE(NEW.n,0)", quote(name))).unwrap();
    }
    let mut serial = Vec::new();
    let mut batched = Vec::new();
    enabled.store(true, Ordering::Release);
    for _ in 0..3 {
        commands.lock().unwrap().clear();
        let started = std::time::Instant::now();
        let expected = names
            .iter()
            .map(|name| {
                let row: ::mysql::Row = driver
                    .conn()
                    .unwrap()
                    .query_first(format!("SHOW CREATE TRIGGER {}", quote(name)))
                    .unwrap()
                    .unwrap();
                row.get::<String, _>("SQL Original Statement").unwrap()
            })
            .collect::<Vec<_>>();
        serial.push(started.elapsed());
        assert_eq!(commands.lock().unwrap().len(), 65);
        commands.lock().unwrap().clear();
        let started = std::time::Instant::now();
        let (_, triggers) = driver
            .table_metadata("rustable_test", "wire_trigger_batch_probe")
            .unwrap();
        batched.push(started.elapsed());
        assert_eq!(triggers.len(), 65);
        for ((trigger, name), ddl) in triggers.iter().zip(&names).zip(expected) {
            assert_eq!(&trigger.name, name);
            assert_eq!(trigger.ddl, ddl);
            assert!(trigger.metadata_error.is_none());
        }
        let captured = commands.lock().unwrap();
        assert_eq!(
            captured.len(),
            3,
            "one catalog batch plus two trigger-definition batches"
        );
        assert_eq!(
            captured
                .iter()
                .filter(|sql| sql.starts_with(b"SHOW CREATE TRIGGER "))
                .count(),
            2
        );
    }
    serial.sort();
    batched.sort();
    eprintln!(
        "30 ms simulated request delay, 65 triggers: serial definitions median {:?}; batched full metadata median {:?}",
        serial[1], batched[1]
    );
    enabled.store(false, Ordering::Release);
    driver
        .conn()
        .unwrap()
        .query_drop("DROP TABLE wire_trigger_batch_probe")
        .unwrap();
    drop(driver);
    proxy.join().unwrap();
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn stalled_session_refresh_is_cancellable_before_user_sql_dispatch() {
    let target_port: u16 = std::env::var("RUSTABLE_MYSQL_TEST_PORT")
        .unwrap()
        .parse()
        .unwrap();
    assert!([43316, 43317].contains(&target_port));
    let cancel = Arc::new(AtomicBool::new(false));
    let (port, queries, proxy) = stalled_response_proxy(
        target_port,
        "SELECT @@SESSION.sql_mode, @@SESSION.session_track_system_variables",
        cancel.clone(),
    );
    let config = MysqlConfig {
        host: "127.0.0.1".into(),
        port,
        user: "rustable".into(),
        password: "rustable-test-only".into(),
        database: "rustable_test".into(),
        tls: false,
        read_timeout: Duration::from_secs(120),
        ..Default::default()
    };
    let mut driver = MysqlDriver::connect(&config).unwrap();
    driver.session_dirty = true;
    let started = std::time::Instant::now();
    let result = driver.execute("SELECT 987 AS must_not_dispatch", false, &cancel);
    assert!(result.error.is_some());
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(driver.transaction_state(), TransactionState::Disconnected);
    assert!(
        !queries
            .lock()
            .unwrap()
            .iter()
            .any(|sql| sql.contains("must_not_dispatch"))
    );
    proxy.join().unwrap();
}

type CapturedQueries = Arc<std::sync::Mutex<Vec<String>>>;
fn stalled_response_proxy(
    target_port: u16,
    prefix: &'static str,
    cancel: Arc<AtomicBool>,
) -> (u16, CapturedQueries, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let proxy_cancel = cancel;
    let armed = Arc::new(AtomicBool::new(false));
    let queries = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen = queries.clone();
    let proxy = std::thread::spawn(move || {
        let (mut downstream, _) = listener.accept().unwrap();
        let mut upstream = TcpStream::connect(("127.0.0.1", target_port)).unwrap();
        downstream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        upstream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut input = downstream.try_clone().unwrap();
        let mut output = upstream.try_clone().unwrap();
        let active = armed.clone();
        let (closed, closure) = std::sync::mpsc::channel();
        let requests = std::thread::spawn(move || {
            while let Ok(bytes) = packet(&mut input) {
                if prefix == "__PING__" && bytes.get(4) == Some(&14) {
                    active.store(true, Ordering::Release);
                    seen.lock().unwrap().push("__PING__".into());
                }
                if bytes.get(4) == Some(&3) {
                    let sql = String::from_utf8_lossy(&bytes[5..]).into_owned();
                    if sql.starts_with(prefix) {
                        active.store(true, Ordering::Release);
                    }
                    seen.lock().unwrap().push(sql);
                }
                if output.write_all(&bytes).is_err() {
                    break;
                }
            }
            let _ = output.shutdown(Shutdown::Both);
            let _ = closed.send(());
        });
        while let Ok(bytes) = packet(&mut upstream) {
            if armed.load(Ordering::Acquire) {
                proxy_cancel.store(true, Ordering::Release);
                // Keep the primary response hidden. A potential KILL control
                // handshake is also stalled; finalization must open none.
                closure.recv_timeout(Duration::from_secs(4)).unwrap();
                break;
            }
            if downstream.write_all(&bytes).is_err() {
                break;
            }
        }
        let _ = downstream.shutdown(Shutdown::Both);
        let _ = upstream.shutdown(Shutdown::Both);
        requests.join().unwrap();
    });
    (port, queries, proxy)
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn stalled_safe_rollback_reply_aborts_on_cancel() {
    let target_port: u16 = std::env::var("RUSTABLE_MYSQL_TEST_PORT")
        .unwrap()
        .parse()
        .unwrap();
    assert!([43316, 43317].contains(&target_port));
    let cancel = Arc::new(AtomicBool::new(false));
    let (port, _, proxy) = stalled_response_proxy(
        target_port,
        "ROLLBACK AND NO CHAIN NO RELEASE",
        cancel.clone(),
    );
    let config = MysqlConfig {
        host: "127.0.0.1".into(),
        port,
        user: "rustable".into(),
        password: "rustable-test-only".into(),
        database: "rustable_test".into(),
        tls: false,
        read_timeout: Duration::from_secs(120),
        ..Default::default()
    };
    let mut driver = MysqlDriver::connect(&config).unwrap();
    let started = std::time::Instant::now();
    let result = driver.execute("SELECT rustable_missing_column", true, &cancel);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|error| error.contains("Safe mode cleanup failed")),
        "{:?}",
        result.error
    );
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(driver.transaction_state(), TransactionState::Disconnected);
    proxy.join().unwrap();
}

#[test]
#[ignore = "requires disposable MySQL/MariaDB fixture"]
fn stalled_export_error_ping_is_cancellable_and_preserves_destination() {
    let target_port: u16 = std::env::var("RUSTABLE_MYSQL_TEST_PORT")
        .unwrap()
        .parse()
        .unwrap();
    assert!([43316, 43317].contains(&target_port));
    let cancel = Arc::new(AtomicBool::new(false));
    let (port, queries, proxy) = stalled_response_proxy(target_port, "__PING__", cancel.clone());
    let mut config = MysqlConfig {
        host: "127.0.0.1".into(),
        port,
        user: "rustable".into(),
        password: "rustable-test-only".into(),
        database: "rustable_test".into(),
        tls: false,
        read_timeout: Duration::from_secs(120),
        ..Default::default()
    };
    let mut driver = MysqlDriver::connect(&config).unwrap();
    driver.set_cancellation(cancel.clone());
    driver
        .conn()
        .unwrap()
        .query_drop("CREATE OR REPLACE VIEW export_ping_probe AS SELECT 1 AS id")
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("preserve-directory");
    std::fs::create_dir(&destination).unwrap();
    std::fs::write(destination.join("keep.txt"), "untouched").unwrap();
    // Query succeeds, but atomic publication over a directory fails. The
    // exceptional synchronization ping then stalls with its real OK withheld.
    let started = std::time::Instant::now();
    let result = driver.export_table(
        &destination,
        &Browse {
            table: "export_ping_probe".into(),
            ..Default::default()
        },
        &cancel,
        ExportFormat::Csv,
    );
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(driver.transaction_state(), TransactionState::Disconnected);
    assert_eq!(
        std::fs::read_to_string(destination.join("keep.txt")).unwrap(),
        "untouched"
    );
    assert!(queries.lock().unwrap().iter().any(|sql| sql == "__PING__"));
    proxy.join().unwrap();
    config.port = target_port;
    Conn::new(OptsBuilder::from(&config))
        .unwrap()
        .query_drop("DROP VIEW export_ping_probe")
        .unwrap();
}
