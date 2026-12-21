use super::*;

fn with_progressive<T>(run: impl FnOnce() -> T) -> T {
    let _scope = crate::db::progressive::Scope::enter(
        Arc::new(crate::db::progressive::Mailbox::default()),
        Arc::new(|| {}),
    );
    run()
}

#[test]
#[ignore = "manual latency measurement against opted-in disposable PostgreSQL QA"]
fn query_completion_latency() {
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = PostgresDriver::open(
        &crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port: 54329,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        },
        cancel.clone(),
    )
    .unwrap();
    let mut samples = Vec::new();
    for index in 0..55 {
        let start = Instant::now();
        let report = driver.execute("SELECT 42", true, &cancel);
        assert!(report.error.is_none(), "{:?}", report.error);
        if index >= 5 {
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    samples.sort_by(f64::total_cmp);
    eprintln!(
        "PostgreSQL SELECT42 roundtrip (50 samples,5 warmups): p50={:.3}ms p95={:.3}ms p99={:.3}ms",
        samples[24], samples[47], samples[49]
    );
}

/// Measure real PostgreSQL traffic under controlled WAN latency, without touching
/// a user's server. Each direction adds15ms to a local disposable connection.
#[test]
#[ignore = "opted-in disposable PostgreSQL latency benchmark"]
fn editor_wan_latency_comparison() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let proxy = std::thread::spawn(move || {
        let (downstream, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect("127.0.0.1:54329").unwrap();
        upstream.set_nodelay(true).unwrap();
        downstream.set_nodelay(true).unwrap();
        fn forward(mut source: TcpStream, mut target: TcpStream) {
            // Delay arrival, not every sequential read: packets already in
            // flight must overlap just as they do on a real network link.
            let shutdown = source.try_clone().unwrap();
            let (send, receive) = std::sync::mpsc::sync_channel(64);
            let reader = std::thread::spawn(move || {
                let mut bytes = [0u8; 65536];
                while let Ok(length) = source.read(&mut bytes) {
                    if length == 0 {
                        break;
                    }
                    let deadline = Instant::now() + Duration::from_millis(15);
                    if send.send((deadline, bytes[..length].to_vec())).is_err() {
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
        let reverse = std::thread::spawn(move || forward(reverse_source, reverse_target));
        forward(downstream, upstream);
        reverse.join().unwrap();
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = PostgresDriver::open(
        &crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        },
        cancel.clone(),
    )
    .unwrap();
    driver.client.batch_execute("CREATE TEMP TABLE latency_address(id bigint PRIMARY KEY, address text); INSERT INTO latency_address VALUES(2,'latency fixture')").unwrap();
    let sql = "SELECT * FROM latency_address WHERE id = 2";
    let mut legacy = Vec::new();
    let mut current = Vec::new();
    let mut single = Vec::new();
    let mut describe_first = Vec::new();
    let mut readback_times = Vec::new();
    let readback = RowReadback {
        table: "latency_address".into(), columns: vec!["id".into(), "address".into()],
        originals: vec![vec![Value::Integer(2), Value::Text("latency fixture".into())]],
        sql: "SELECT 0 AS __rustable_row, latency_address.* FROM latency_address WHERE id=$1::text::bigint".into(),
        parameters: vec![Value::Text("2".into())],
    };
    for index in 0..9 {
        let timer = Instant::now();
        let mut tx = driver
            .client
            .build_transaction()
            .read_only(true)
            .start()
            .unwrap();
        tx.batch_execute("SET LOCAL standard_conforming_strings = on")
            .unwrap();
        let prepared = tx.prepare(sql).unwrap();
        let columns = prepared
            .columns()
            .iter()
            .map(|c| c.name().to_owned())
            .collect();
        let grid = collect(
            tx.query_raw(&prepared, std::iter::empty::<&(dyn ToSql + Sync)>())
                .unwrap(),
            columns,
            QUERY_LIMIT,
            BYTE_LIMIT,
            &cancel,
        )
        .unwrap();
        assert_eq!(grid.rows.len(), 1);
        tx.commit().unwrap();
        let old_ms = timer.elapsed().as_secs_f64() * 1000.0;
        let timer = Instant::now();
        let rows = driver
            .client
            .query_typed_raw_with_prefix(
                sql,
                std::iter::empty::<(&(dyn ToSql + Sync), Type)>(),
                &[
                    "SET LOCAL standard_conforming_strings = on",
                    "SET LOCAL transaction_read_only = on",
                ],
            )
            .unwrap();
        let columns = rows
            .columns()
            .iter()
            .map(|column| column.name().to_owned())
            .collect();
        let previous = collect(rows, columns, QUERY_LIMIT, BYTE_LIMIT, &cancel).unwrap();
        assert_eq!(previous.rows, grid.rows);
        let describe_ms = timer.elapsed().as_secs_f64() * 1000.0;
        let timer = Instant::now();
        let result = with_progressive(|| driver.execute(sql, true, &cancel));
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.grids[0].rows, grid.rows);
        let new_ms = timer.elapsed().as_secs_f64() * 1000.0;
        let timer = Instant::now();
        // Simple Query is genuinely one exchange. query_typed_raw now uses
        // Describe then Execute, so it is not a single-round-trip baseline.
        let messages = driver.client.simple_query(sql).unwrap();
        assert_eq!(
            messages
                .iter()
                .filter(|message| matches!(message, ::postgres::SimpleQueryMessage::Row(_)))
                .count(),
            1
        );
        let wire_ms = timer.elapsed().as_secs_f64() * 1000.0;
        let timer = Instant::now();
        let refreshed = driver.readback(&readback, BYTE_LIMIT).unwrap();
        assert_eq!(&refreshed.rows[0][1..], grid.rows[0].as_slice());
        let readback_ms = timer.elapsed().as_secs_f64() * 1000.0;
        if index >= 2 {
            readback_times.push(readback_ms);
            legacy.push(old_ms);
            current.push(new_ms);
            single.push(wire_ms);
            describe_first.push(describe_ms);
        }
    }
    for values in [&mut legacy, &mut current, &mut single, &mut describe_first] {
        values.sort_by(f64::total_cmp);
    }
    eprintln!(
        "30ms simulated RTT, indexed lookup,7samples: legacy p50={:.1}ms p95={:.1}ms; optimized p50={:.1}ms p95={:.1}ms; single-exchange reference p50={:.1}ms; describe-first p50={:.1}ms",
        legacy[3], legacy[6], current[3], current[6], single[3], describe_first[3]
    );
    readback_times.sort_by(f64::total_cmp);
    eprintln!(
        "Bound affected-row readback p50={:.1}ms p95={:.1}ms",
        readback_times[3], readback_times[6]
    );
    assert!(
        readback_times[3] < single[3] * 1.5,
        "saved-row readback added a second exchange"
    );
    assert!(
        current[3] < describe_first[3] * 0.75,
        "editor still pays a description round trip"
    );
    assert!(
        current[3] < legacy[3] * 0.8,
        "round-trip reduction must lower measured latency"
    );
    // Origins are part of RowDescription, including with aliases, duplicate labels,
    // and a gap in the physical attribute numbers. No follow-up lookup is needed.
    driver.client.batch_execute("CREATE TEMP TABLE latency_orders(discard int, address_id bigint REFERENCES latency_address(id)); ALTER TABLE latency_orders DROP COLUMN discard; INSERT INTO latency_orders VALUES(2)").unwrap();
    driver.schemas.selected = Some(
        driver
            .client
            .query_one(
                "SELECT nspname FROM pg_namespace WHERE oid=pg_my_temp_schema()",
                &[],
            )
            .unwrap()
            .get(0),
    );
    let catalog = driver.selected_objects().unwrap();
    let joined = "SELECT o.address_id AS id, a.id FROM latency_orders o JOIN latency_address a ON a.id=o.address_id";
    let mut join_times = Vec::new();
    let mut join_reference = Vec::new();
    for _ in 0..7 {
        let timer = Instant::now();
        let result = with_progressive(|| driver.execute(joined, true, &cancel));
        assert!(result.error.is_none(), "{:?}", result.error);
        let grid = &result.grids[0];
        let links =
            crate::result_links::joined(joined, driver.sql_dialect(), &catalog, grid).unwrap();
        join_times.push(timer.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(links[0].as_ref().unwrap().slots, [0]);
        assert!(links[1].is_none());
        assert_eq!(grid.rows, [vec![Value::Integer(2), Value::Integer(2)]]);
        let timer = Instant::now();
        let messages = driver.client.simple_query(joined).unwrap();
        join_reference.push(timer.elapsed().as_secs_f64() * 1000.0);
        assert!(messages.iter().any(|m| matches!(m, ::postgres::SimpleQueryMessage::Row(r) if r.get(0)==Some("2") && r.get(1)==Some("2"))));
    }
    eprintln!("joined result first use {:.1}ms", join_times[0]);
    join_times.sort_by(f64::total_cmp);
    join_reference.sort_by(f64::total_cmp);
    eprintln!(
        "joined result p50={:.1}ms p95={:.1}ms; one-exchange reference p50={:.1}ms",
        join_times[3], join_times[6], join_reference[3]
    );
    assert!(
        join_times[3] < join_reference[3] * 1.5,
        "joined origins added a second exchange"
    );

    // Complete disk-backed results retain one exchange, even beyond the former
    // 5,000-row ceiling. Compare the same 6,000 values over the delayed link.
    let mut spooled = Vec::new();
    let mut reference = Vec::new();
    for index in 0..9 {
        let sql = "SELECT generate_series(1,6000) AS id";
        let start = Instant::now();
        let baseline = driver.client.simple_query(sql).unwrap();
        assert_eq!(
            baseline
                .iter()
                .filter(|m| matches!(m, ::postgres::SimpleQueryMessage::Row(_)))
                .count(),
            6000
        );
        let baseline_ms = start.elapsed().as_secs_f64() * 1000.0;
        let start = Instant::now();
        let rows = driver
            .client
            .query_typed_raw_spooled_with_prefix(
                sql,
                std::iter::empty::<(&(dyn ToSql + Sync), Type)>(),
                &[
                    "SET LOCAL standard_conforming_strings = on",
                    "SET LOCAL transaction_read_only = on",
                ],
                1024,
            )
            .unwrap();
        let grid =
            with_progressive(|| collect_complete(rows, vec!["id".into()], 1024, &cancel)).unwrap();
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        assert!(grid.is_stored());
        assert_eq!(grid.row_count(), 6000);
        let (_, last) = grid
            .stored
            .as_ref()
            .unwrap()
            .page(5999, false, &cancel)
            .unwrap();
        assert_eq!(last[0][0], Value::Integer(6000));
        if index >= 2 {
            spooled.push(elapsed);
            reference.push(baseline_ms);
        }
    }
    spooled.sort_by(f64::total_cmp);
    reference.sort_by(f64::total_cmp);
    eprintln!(
        "30ms simulated RTT, complete 6000 rows,7samples: spooled p50={:.1}ms p95={:.1}ms; single-exchange reference p50={:.1}ms p95={:.1}ms",
        spooled[3], spooled[6], reference[3], reference[6]
    );
    assert!(
        spooled[3] < reference[3] + 25.0,
        "disk-backed results added an exchange or excessive local overhead"
    );
    drop(driver);
    proxy.join().unwrap();
}

#[test]
#[ignore = "opted-in disposable PostgreSQL latency benchmark"]
fn browse_wan_latency_comparison() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let ssh_directory = std::env::var_os("RUSTABLE_SSH_QA_DIR");
    let upstream_port = if ssh_directory.is_some() {
        54328
    } else {
        54329
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let proxy = std::thread::spawn(move || {
        let (downstream, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect(("127.0.0.1", upstream_port)).unwrap();
        upstream.set_nodelay(true).unwrap();
        downstream.set_nodelay(true).unwrap();
        fn forward(mut source: TcpStream, mut target: TcpStream) {
            // Delay arrival, not every sequential read: packets already in
            // flight must overlap just as they do on a real network link.
            let shutdown = source.try_clone().unwrap();
            let (send, receive) = std::sync::mpsc::sync_channel(64);
            let reader = std::thread::spawn(move || {
                let mut bytes = [0u8; 65536];
                while let Ok(length) = source.read(&mut bytes) {
                    if length == 0 {
                        break;
                    }
                    let deadline = Instant::now() + Duration::from_millis(15);
                    if send.send((deadline, bytes[..length].to_vec())).is_err() {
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
        let reverse = std::thread::spawn(move || forward(reverse_source, reverse_target));
        forward(downstream, upstream);
        reverse.join().unwrap();
    });
    // Optional local SSH fixture exercises the real tunnel implementation too.
    let known_hosts = tempfile::NamedTempFile::new().unwrap();
    let ssh = ssh_directory.map(|directory| {
        let directory = std::path::PathBuf::from(directory);
        assert!(directory.starts_with("/tmp"));
        std::fs::write(
            known_hosts.path(),
            format!(
                "[127.0.0.1]:{port} {}",
                std::fs::read_to_string(directory.join("host.pub")).unwrap()
            ),
        )
        .unwrap();
        crate::ssh_tunnel::Config {
            host: "127.0.0.1".into(),
            port,
            user: std::env::var("USER").unwrap(),
            identity_file: Some(directory.join("client")),
            known_hosts_file: Some(known_hosts.path().to_owned()),
            config_file: Some("/dev/null".into()),
            remote_host: "127.0.0.1".into(),
            remote_port: 54329,
        }
    });
    eprintln!(
        "browse transport: {}",
        if ssh.is_some() {
            "SSH over delayed TCP"
        } else {
            "delayed TCP"
        }
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = PostgresDriver::open(
        &crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port: if ssh.is_some() { 54329 } else { port },
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh,
        },
        cancel.clone(),
    )
    .unwrap();
    driver.client.batch_execute("CREATE TEMP TABLE latency_address(id bigint PRIMARY KEY, address text); INSERT INTO latency_address VALUES(2,'latency fixture')").unwrap();
    let request = Browse {
        table: "latency_address".into(),
        ..Default::default()
    };
    let mut legacy = Vec::new();
    let mut current = Vec::new();
    let mut sequential = Vec::new();
    let mut revisited = Vec::new();
    let mut cold = Vec::new();
    let mut baseline = Vec::new();
    driver
        .client
        .batch_execute("CREATE TEMP TABLE latency_other(id integer)")
        .unwrap();
    for index in 0..9 {
        let timer = Instant::now();
        let old = legacy_browse(&mut driver, &request).unwrap();
        let old_ms = timer.elapsed().as_secs_f64() * 1000.0;
        driver.browse_catalog.clear();
        driver.browse_hints.clear();
        let timer = Instant::now();
        let first = with_progressive(|| driver.browse(&request)).unwrap();
        let first_ms = timer.elapsed().as_secs_f64() * 1000.0;
        // Sidebar column hints exist before a normal first open; clear the
        // browse catalog to prove that this does not depend on a previous page.
        driver.browse_catalog.clear();
        let timer = Instant::now();
        let cold_page = with_progressive(|| driver.browse(&request)).unwrap();
        let cold_ms = timer.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(cold_page.grid.rows, first.grid.rows);
        let timer = Instant::now();
        driver
            .client
            .simple_query("SELECT * FROM latency_address ORDER BY id LIMIT 501 OFFSET 0")
            .unwrap();
        let baseline_ms = timer.elapsed().as_secs_f64() * 1000.0;
        let timer = Instant::now();
        let new = with_progressive(|| driver.browse(&request)).unwrap();
        let new_ms = timer.elapsed().as_secs_f64() * 1000.0;
        driver
            .browse(&Browse {
                table: "latency_other".into(),
                ..Default::default()
            })
            .unwrap();
        let timer = Instant::now();
        let revisit = with_progressive(|| driver.browse(&request)).unwrap();
        let revisit_ms = timer.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(revisit.grid.rows, new.grid.rows);
        assert_eq!(first.grid.rows, new.grid.rows);
        assert_eq!(old.grid.rows, new.grid.rows);
        assert_eq!(old.grid.columns, new.grid.columns);
        assert_eq!(old.columns, new.columns);
        let (indexes, triggers) = driver.table_details(&request.table).unwrap();
        assert_eq!(old.indexes.len(), indexes.len());
        assert_eq!(old.triggers.len(), triggers.len());
        if index >= 2 {
            cold.push(cold_ms);
            baseline.push(baseline_ms);
            legacy.push(old_ms);
            current.push(new_ms);
            sequential.push(first_ms);
            revisited.push(revisit_ms);
        }
    }
    cold.sort_by(f64::total_cmp);
    baseline.sort_by(f64::total_cmp);
    revisited.sort_by(f64::total_cmp);
    sequential.sort_by(f64::total_cmp);
    legacy.sort_by(f64::total_cmp);
    current.sort_by(f64::total_cmp);
    eprintln!(
        "30ms simulated RTT browse/refresh7samples: legacy p50={:.1}ms p95={:.1}ms; optimized p50={:.1}ms p95={:.1}ms",
        legacy[3], legacy[6], current[3], current[6]
    );
    assert!(
        current[3] < legacy[3] * 0.5,
        "fresh metadata plus data should remove serial RTTs"
    );
    eprintln!(
        "fresh sequential p50={:.1}ms p95={:.1}ms; validated pipeline p50={:.1}ms p95={:.1}ms",
        sequential[3], sequential[6], current[3], current[6]
    );
    assert!(
        current[3] < sequential[3] * 0.8,
        "pipelined refresh must remove a network wait"
    );
    eprintln!(
        "table revisit p50={:.1}ms p95={:.1}ms",
        revisited[3], revisited[6]
    );
    assert!(
        revisited[3] < sequential[3] * 0.8,
        "table revisits must retain the pipeline benefit"
    );
    eprintln!(
        "first sidebar table load p50={:.1}ms p95={:.1}ms; one-exchange reference p50={:.1}ms",
        cold[3], cold[6], baseline[3]
    );
    assert!(
        cold[3] < sequential[3] * 0.8,
        "first sidebar load must remove the metadata wait"
    );
    assert!(
        cold[3] < baseline[3] * 1.5,
        "first sidebar load must remain near one exchange"
    );
    // Idle requests exercise a different transport pattern from burst refreshes.
    // Compare the complete browse operation with a genuine one-exchange query
    // after the same pause; do not attribute shared network idle latency to SQL.
    for pause_ms in [0, 1000, 3000] {
        let mut browse_samples = Vec::new();
        let mut reference_samples = Vec::new();
        for _ in 0..3 {
            std::thread::sleep(Duration::from_millis(pause_ms));
            let timer = Instant::now();
            let page = driver.browse(&request).unwrap();
            browse_samples.push(timer.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(page.grid.rows[0][0], Value::Integer(2));
            std::thread::sleep(Duration::from_millis(pause_ms));
            let timer = Instant::now();
            driver
                .client
                .simple_query("SELECT * FROM latency_address ORDER BY id LIMIT 501 OFFSET 0")
                .unwrap();
            reference_samples.push(timer.elapsed().as_secs_f64() * 1000.0);
        }
        browse_samples.sort_by(f64::total_cmp);
        reference_samples.sort_by(f64::total_cmp);
        eprintln!(
            "after {pause_ms}ms idle: browse={browse_samples:?}ms; one-exchange reference={reference_samples:?}ms"
        );
        assert!(
            browse_samples[1] < reference_samples[1] * 1.5,
            "idle browse should remain near the reference without adding exchanges"
        );
    }
    // Explicit schema refresh does more work than data refresh: discover the
    // catalog, then reload the selected table without reconnecting or replaying SQL.
    driver.client.batch_execute("CREATE SCHEMA rustable_schema_refresh_latency; CREATE TABLE rustable_schema_refresh_latency.item(id integer PRIMARY KEY); INSERT INTO rustable_schema_refresh_latency.item VALUES(1)").unwrap();
    driver.schemas.selected = Some("rustable_schema_refresh_latency".into());
    driver.objects().unwrap();
    driver.client.batch_execute("ALTER TABLE rustable_schema_refresh_latency.item ADD COLUMN added text; CREATE TABLE rustable_schema_refresh_latency.new_table(id integer)").unwrap();
    let refreshed_request = Browse {
        table: "\"rustable_schema_refresh_latency\".\"item\"".into(),
        ..Default::default()
    };
    let mut catalog_only = Vec::new();
    let mut catalog_and_table = Vec::new();
    for sample in 0..9 {
        let timer = Instant::now();
        let objects = driver.objects().unwrap();
        let catalog_ms = timer.elapsed().as_secs_f64() * 1000.0;
        assert!(
            objects
                .iter()
                .any(|object| object.display_name() == "new_table")
        );
        assert!(
            objects
                .iter()
                .find(|object| object.display_name() == "item")
                .unwrap()
                .columns
                .iter()
                .any(|column| column.name == "added")
        );
        driver.browse_catalog.clear(); // First open and cached revisit use the same catalog hints.
        let timer = Instant::now();
        driver.objects().unwrap();
        let page = with_progressive(|| driver.browse(&refreshed_request)).unwrap();
        let complete_ms = timer.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(page.grid.columns, ["id", "added"]);
        assert_eq!(page.grid.rows, [vec![Value::Integer(1), Value::Null]]);
        if sample >= 2 {
            catalog_only.push(catalog_ms);
            catalog_and_table.push(complete_ms);
        }
    }
    catalog_only.sort_by(f64::total_cmp);
    catalog_and_table.sort_by(f64::total_cmp);
    eprintln!(
        "explicit schema refresh,30ms RTT,7samples: catalog-only p50={:.1}ms p95={:.1}ms; catalog+current-table p50={:.1}ms p95={:.1}ms",
        catalog_only[3], catalog_only[6], catalog_and_table[3], catalog_and_table[6]
    );
    assert!(
        catalog_and_table[3] < catalog_only[3] + baseline[3] * 1.5,
        "explicit refresh adds only the existing one-exchange table load"
    );
    driver
        .client
        .batch_execute("DROP SCHEMA rustable_schema_refresh_latency CASCADE")
        .unwrap();
    drop(driver);
    proxy.join().unwrap();
}

fn legacy_browse(driver: &mut PostgresDriver, request: &Browse) -> Result<TableData, String> {
    driver.check_tunnel()?;
    let _watch = driver.watch();
    let started = Instant::now();
    // Only catalogue-returned names enter SQL; user input never becomes an identifier unchecked.
    let rows = driver.client.query("SELECT n.nspname,c.relname,CASE WHEN c.relkind IN ('r','p','m') THEN c.reltuples::double precision ELSE NULL END FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE c.oid=pg_catalog.to_regclass($1) AND c.relkind IN ('r','p','v','m','f')", &[&request.table]).map_err(error)?;
    let row = rows.first().ok_or("Table no longer exists")?;
    let table = format!("{}.{}", quote(row.get(0)), quote(row.get(1)));
    let estimate = row
        .get::<_, Option<f64>>(2)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .filter(|_| request.filter_column.is_none())
        .map(|value| value.round() as u64);
    let columns = driver.columns(&table)?;
    // Preparing the shape fetches PostgreSQL's actual type metadata without
    // reading rows. Unsupported wire encodings use the server's lossless
    // text output (arrays, ranges, intervals, composite/extension types).
    let shape = driver
        .client
        .prepare(&format!("SELECT * FROM {table} LIMIT 0"))
        .map_err(error)?;
    let projection = shape
        .columns()
        .iter()
        .map(|column| {
            let source = format!("{table}.{}", quote(column.name()));
            if native_display_type(column.type_()) {
                source
            } else {
                format!(
                    "CAST({source} AS pg_catalog.text) AS {}",
                    quote(column.name())
                )
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut sql = format!("SELECT {projection} FROM {table}");
    let mut parameters = Vec::new();
    if let Some(column) = &request.filter_column {
        if !columns.iter().any(|c| &c.name == column) {
            return Err("Filter column no longer exists".into());
        }
        sql.push_str(&format!(
            " WHERE pg_catalog.strpos(CAST({} AS text), $1) > 0",
            quote(column)
        ));
        parameters.push(Value::Text(request.filter.clone()));
    }
    let sort = request.sort.clone().or_else(|| {
        columns
            .iter()
            .find(|c| c.pk)
            .map(|c| (c.name.clone(), false))
    });
    if let Some((column, descending)) = sort {
        if !columns.iter().any(|c| c.name == column) {
            return Err("Sort column no longer exists".into());
        }
        sql.push_str(&format!(
            " ORDER BY {table}.{} {}",
            quote(&column),
            if descending { "DESC" } else { "ASC" }
        ));
    }
    let limit = (PAGE_SIZE + 1) as i64;
    let offset = i64::try_from(request.offset).map_err(|_| "Page offset is too large")?;
    sql.push_str(&format!(
        " LIMIT ${} OFFSET ${}",
        parameters.len() + 1,
        parameters.len() + 2
    ));
    let mut values: Vec<&(dyn ToSql + Sync)> = Vec::new();
    if request.filter_column.is_some() {
        values.push(&request.filter);
    }
    values.push(&limit);
    values.push(&offset);
    parameters.push(Value::Integer(limit));
    parameters.push(Value::Integer(offset));
    let prepared = driver.client.prepare(&sql).map_err(error)?;
    let names = prepared
        .columns()
        .iter()
        .map(|c| c.name().to_owned())
        .collect();
    let mut grid = collect(
        driver.client.query_raw(&prepared, values).map_err(error)?,
        names,
        PAGE_SIZE,
        BYTE_LIMIT,
        &driver.cancel,
    )?;
    grid.set_browse_total(request.offset, estimate);
    grid.elapsed = started.elapsed();
    let index_rows=driver.client.query("SELECT ci.relname,i.indisunique,i.indisprimary,i.indpred IS NOT NULL,pg_catalog.pg_get_indexdef(i.indexrelid), ARRAY(SELECT pg_catalog.pg_get_indexdef(i.indexrelid,k,true) FROM pg_catalog.generate_series(1,i.indnkeyatts) AS k), EXISTS(SELECT 1 FROM pg_catalog.pg_constraint con WHERE con.conindid=i.indexrelid AND con.contype IN ('u','x')) FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class ci ON ci.oid=i.indexrelid WHERE i.indrelid=pg_catalog.to_regclass($1) ORDER BY ci.relname", &[&table]).map_err(error)?;
    let indexes = index_rows
        .into_iter()
        .map(|r| Index {
            name: r.get(0),
            unique: r.get(1),
            origin: if r.get::<_, bool>(2) {
                "pk"
            } else if r.get::<_, bool>(6) {
                "u"
            } else {
                "c"
            }
            .into(),
            partial: r.get(3),
            columns: r.get(5),
            ddl: r.get(4),
        })
        .collect();
    let trigger_rows=driver.client.query("SELECT tgname,pg_catalog.pg_get_triggerdef(oid) FROM pg_catalog.pg_trigger WHERE tgrelid=pg_catalog.to_regclass($1) AND NOT tgisinternal ORDER BY tgname", &[&table]).map_err(error)?;
    let triggers = trigger_rows
        .into_iter()
        .map(|r| Object {
            schema: None,
            display_name: None,
            name: r.get(0),
            kind: "trigger".into(),
            ddl: r.get(1),
            columns: Vec::new(),
            foreign_keys: vec![],
            metadata_error: None,
        })
        .collect();
    Ok(TableData {
        details_loaded: true,
        foreign_keys: vec![],
        sql,
        parameters,
        grid,
        columns,
        indexes,
        triggers,
    })
}

#[test]
#[ignore = "opted-in disposable PostgreSQL catalog latency benchmark"]
fn catalog_wan_latency_comparison() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let proxy = std::thread::spawn(move || {
        let (downstream, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect("127.0.0.1:54329").unwrap();
        upstream.set_nodelay(true).unwrap();
        downstream.set_nodelay(true).unwrap();
        fn forward(mut source: TcpStream, mut target: TcpStream) {
            // Delay arrival, not every sequential read: packets already in
            // flight must overlap just as they do on a real network link.
            let shutdown = source.try_clone().unwrap();
            let (send, receive) = std::sync::mpsc::sync_channel(64);
            let reader = std::thread::spawn(move || {
                let mut bytes = [0u8; 65536];
                while let Ok(length) = source.read(&mut bytes) {
                    if length == 0 {
                        break;
                    }
                    let deadline = Instant::now() + Duration::from_millis(15);
                    if send.send((deadline, bytes[..length].to_vec())).is_err() {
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
        let reverse = std::thread::spawn(move || forward(reverse_source, reverse_target));
        forward(downstream, upstream);
        reverse.join().unwrap();
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = PostgresDriver::open(
        &crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        },
        cancel.clone(),
    )
    .unwrap();

    driver.client.batch_execute("BEGIN; CREATE SCHEMA rustable_catalog_latency; CREATE TABLE rustable_catalog_latency.item(id integer PRIMARY KEY, name text NOT NULL DEFAULT 'test', parent integer REFERENCES rustable_catalog_latency.item(id))").unwrap();
    driver.schemas.selected = Some("rustable_catalog_latency".into());
    let schema = "rustable_catalog_latency";
    let mut legacy = Vec::new();
    let mut current = Vec::new();
    for index in 0..9 {
        let timer = Instant::now();
        let names = driver.client.query("SELECT nspname FROM pg_catalog.pg_namespace WHERE pg_catalog.has_schema_privilege(oid,'USAGE') AND nspname NOT LIKE 'pg_toast%' AND nspname NOT LIKE 'pg_temp_%' ORDER BY nspname", &[]).unwrap();
        assert!(names.iter().any(|r| r.get::<_, &str>(0) == schema));
        let relations = driver.client.query("SELECT c.relname,c.relkind::text FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname=$1 AND c.relkind IN ('r','p','v','m','f') ORDER BY c.relname", &[&schema]).unwrap();
        let columns = driver.client.query("SELECT c.relname,a.attname,pg_catalog.format_type(a.atttypid,a.atttypmod),a.attnotnull, COALESCE(pg_catalog.pg_get_expr(d.adbin,d.adrelid),''), EXISTS(SELECT 1 FROM pg_catalog.pg_index i WHERE i.indrelid=a.attrelid AND i.indisprimary AND a.attnum=ANY(i.indkey)), (a.attgenerated <> '' OR a.attidentity <> '') FROM pg_catalog.pg_attribute a JOIN pg_catalog.pg_class c ON c.oid=a.attrelid JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum WHERE n.nspname=$1 AND c.relkind IN ('r','p','v','m','f') AND a.attnum>0 AND NOT a.attisdropped ORDER BY c.relname,a.attnum", &[&schema]).unwrap();
        let old_ms = timer.elapsed().as_secs_f64() * 1000.0;
        let timer = Instant::now();
        let objects = driver.objects().unwrap();
        let new_ms = timer.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(objects.len(), relations.len());
        assert_eq!(objects[0].display_name(), relations[0].get::<_, &str>(0));
        assert_eq!(objects[0].columns.len(), columns.len());
        assert_eq!(objects[0].foreign_keys.len(), 1);
        assert_eq!(objects[0].foreign_keys[0].columns, ["parent"]);
        for (actual, expected) in objects[0].columns.iter().zip(&columns) {
            assert_eq!(
                actual,
                &Column {
                    name: expected.get(1),
                    data_type: expected.get(2),
                    not_null: expected.get(3),
                    default: expected.get(4),
                    pk: expected.get(5),
                    generated: expected.get(6)
                }
            );
        }
        if index >= 2 {
            legacy.push(old_ms);
            current.push(new_ms);
        }
    }
    legacy.sort_by(f64::total_cmp);
    current.sort_by(f64::total_cmp);
    eprintln!(
        "30ms simulated RTT catalog,7samples: legacy p50={:.1}ms p95={:.1}ms; streamed typed p50={:.1}ms p95={:.1}ms",
        legacy[3], legacy[6], current[3], current[6]
    );
    assert!(current[3] < legacy[3] * 0.65);
    driver.client.batch_execute("ROLLBACK").unwrap();
    drop(driver);
    proxy.join().unwrap();
}

#[test]
#[ignore = "opted-in disposable PostgreSQL bulk export latency comparison"]
fn bulk_export_wan_latency_comparison() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let proxy = std::thread::spawn(move || {
        let (downstream, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect("127.0.0.1:54329").unwrap();
        upstream.set_nodelay(true).unwrap();
        downstream.set_nodelay(true).unwrap();
        fn forward(mut source: TcpStream, mut target: TcpStream) {
            // Delay arrival, not every sequential read: packets already in
            // flight must overlap just as they do on a real network link.
            let shutdown = source.try_clone().unwrap();
            let (send, receive) = std::sync::mpsc::sync_channel(64);
            let reader = std::thread::spawn(move || {
                let mut bytes = [0u8; 65536];
                while let Ok(length) = source.read(&mut bytes) {
                    if length == 0 {
                        break;
                    }
                    let deadline = Instant::now() + Duration::from_millis(15);
                    if send.send((deadline, bytes[..length].to_vec())).is_err() {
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
        let reverse = std::thread::spawn(move || forward(reverse_source, reverse_target));
        forward(downstream, upstream);
        reverse.join().unwrap();
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = PostgresDriver::open(
        &crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        },
        cancel.clone(),
    )
    .unwrap();
    driver.client.batch_execute("CREATE TEMP TABLE bulk_export_rows(id integer PRIMARY KEY, value numeric, label text); INSERT INTO bulk_export_rows SELECT n, 12345678901234567890.12, '日本' FROM generate_series(1,130) n; CREATE TEMP TABLE bulk_export_empty(value text)").unwrap();
    let tables = vec![
        ("bulk_export_rows".into(), "rows".into()),
        ("bulk_export_empty".into(), "empty".into()),
    ];
    let destination = tempfile::tempdir().unwrap();
    for format in [
        ExportFormat::Json,
        ExportFormat::Sql,
        ExportFormat::CsvCustom(crate::db::csv_options::Options {
            decimal_comma: true,
            ..Default::default()
        }),
    ] {
        let mut individual = Vec::new();
        let mut batch = Vec::new();
        for iteration in 0..4 {
            for bulk in if iteration % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            } {
                let started = Instant::now();
                let paths = if bulk {
                    let directory = crate::db::table_export::export(
                        &mut driver,
                        destination.path(),
                        &tables,
                        format,
                        &cancel,
                    )
                    .unwrap();
                    tables
                        .iter()
                        .enumerate()
                        .map(|(index, (_, label))| {
                            directory.join(crate::db::table_export::filename(label, index, format))
                        })
                        .collect::<Vec<_>>()
                } else {
                    tables
                        .iter()
                        .enumerate()
                        .map(|(index, (name, _))| {
                            let path = destination.path().join(format!("individual-{index}.json"));
                            driver
                                .export_table(
                                    &path,
                                    &Browse {
                                        table: name.clone(),
                                        ..Default::default()
                                    },
                                    &cancel,
                                    format,
                                )
                                .unwrap();
                            path
                        })
                        .collect::<Vec<_>>()
                };
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                eprintln!(
                    "bulk export format={format:?} iteration={iteration} batch={bulk} complete_ms={elapsed:.3}"
                );
                if iteration > 0 {
                    if bulk {
                        batch.push(elapsed);
                    } else {
                        individual.push(elapsed);
                    }
                }
                if format == ExportFormat::Sql {
                    let sql = std::fs::read_to_string(&paths[0]).unwrap();
                    assert_eq!(
                        sql.lines()
                            .filter(|line| line.starts_with("INSERT INTO"))
                            .count(),
                        130
                    );
                    assert!(sql.contains("12345678901234567890.12"));
                    assert!(
                        !std::fs::read_to_string(&paths[1])
                            .unwrap()
                            .contains("INSERT INTO")
                    );
                } else if format.is_csv() {
                    let mut reader = ::csv::Reader::from_path(&paths[0]).unwrap();
                    let records = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
                    assert_eq!(records.len(), 130);
                    assert_eq!(&records[0][1], "12345678901234567890,12");
                    assert_eq!(
                        ::csv::Reader::from_path(&paths[1])
                            .unwrap()
                            .records()
                            .count(),
                        0
                    );
                } else {
                    let rows: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(&paths[0]).unwrap()).unwrap();
                    assert_eq!(rows.as_array().unwrap().len(), 130);
                    assert_eq!(rows[0]["value"], "12345678901234567890.12");
                    assert_eq!(rows[0]["label"], "日本");
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(
                            &std::fs::read(&paths[1]).unwrap()
                        )
                        .unwrap(),
                        serde_json::json!([])
                    );
                }
            }
        }
        individual.sort_by(f64::total_cmp);
        batch.sort_by(f64::total_cmp);
        eprintln!(
            "30ms RTT, two full {format:?} exports: individual median={:.3}ms batch median={:.3}ms",
            individual[1], batch[1]
        );
        assert!(
            batch[1] < individual[1] * 1.15,
            "batch orchestration added a serial network wait"
        );
    }
    let (mut separate_sql, mut bundled_sql) = (Vec::new(), Vec::new());
    for iteration in 0..4 {
        for bundle in if iteration % 2 == 0 {
            [false, true]
        } else {
            [true, false]
        } {
            let started = Instant::now();
            if bundle {
                let path = destination.path().join("all.sql");
                crate::db::table_export::sql_bundle(
                    &mut driver,
                    &path,
                    &tables,
                    true,
                    true,
                    &cancel,
                )
                .unwrap();
                let script = std::fs::read_to_string(path).unwrap();
                assert_eq!(
                    script
                        .lines()
                        .filter(|line| line.starts_with("INSERT INTO"))
                        .count(),
                    130
                );
            } else {
                crate::db::table_export::export_schema(
                    &mut driver,
                    destination.path(),
                    &tables,
                    Some(ExportFormat::Sql),
                    &cancel,
                )
                .unwrap();
            }
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "combined SQL iteration={iteration} bundle={bundle} complete_ms={elapsed:.3}"
            );
            if iteration > 0 {
                if bundle {
                    bundled_sql.push(elapsed);
                } else {
                    separate_sql.push(elapsed);
                }
            }
        }
    }
    separate_sql.sort_by(f64::total_cmp);
    bundled_sql.sort_by(f64::total_cmp);
    eprintln!(
        "30ms RTT SQL separate={:.3}ms single-file={:.3}ms",
        separate_sql[1], bundled_sql[1]
    );
    assert!(
        bundled_sql[1] < separate_sql[1] * 1.15,
        "SQL bundle added a sequential wait"
    );
    let mut direct_schema = Vec::new();
    let mut file_schema = Vec::new();
    for iteration in 0..4 {
        for to_file in if iteration % 2 == 0 {
            [false, true]
        } else {
            [true, false]
        } {
            let started = Instant::now();
            if to_file {
                let directory = crate::db::table_export::export_schema(
                    &mut driver,
                    destination.path(),
                    &tables,
                    None,
                    &cancel,
                )
                .unwrap();
                let ddl = std::fs::read_to_string(directory.join("001_rows.sql")).unwrap();
                assert!(ddl.contains("PRIMARY KEY"));
                assert!(ddl.contains("numeric"));
            } else {
                // Match the export's atomic disk writes; comparing against only
                // in-memory DDL would measure fsync cost as a network regression.
                let directory = tempfile::tempdir_in(destination.path()).unwrap();
                for (index, (name, label)) in tables.iter().enumerate() {
                    let ddl = driver.export_definition(name).unwrap();
                    assert!(ddl.contains("CREATE"));
                    let path = directory.path().join(
                        std::path::Path::new(&crate::db::table_export::filename(
                            label,
                            index,
                            crate::db::ExportFormat::Csv,
                        ))
                        .with_extension("sql"),
                    );
                    crate::db::csv::publish(&path, &cancel, |writer| {
                        use std::io::Write;
                        writer.write_all(b"-- Rustable selected-object schema export.\n-- Restore dependencies first. This is not a complete database backup.\n\n")?;
                        writer.write_all(ddl.trim_end().as_bytes())?;
                        if !ddl.trim_end().ends_with(';') { writer.write_all(b";")?; }
                        writer.write_all(b"\n")
                    }).unwrap();
                }
            }
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            eprintln!("schema iteration={iteration} to_file={to_file} complete_ms={elapsed:.3}");
            if iteration > 0 {
                if to_file {
                    file_schema.push(elapsed);
                } else {
                    direct_schema.push(elapsed);
                }
            }
        }
    }
    direct_schema.sort_by(f64::total_cmp);
    file_schema.sort_by(f64::total_cmp);
    eprintln!(
        "30ms RTT schema direct={:.3}ms file={:.3}ms",
        direct_schema[1], file_schema[1]
    );
    assert!(
        file_schema[1] < direct_schema[1] * 1.15,
        "schema file export added a network wait"
    );
    let ddl = driver
        .definition("bulk_export_rows")
        .unwrap()
        .replace("bulk_export_rows", "bulk_schema_restore_rows");
    driver.client.batch_execute(&ddl).unwrap();
    assert_eq!(
        driver
            .client
            .query_one("SELECT count(*) FROM bulk_schema_restore_rows", &[])
            .unwrap()
            .get::<_, i64>(0),
        0
    );
    drop(driver);
    proxy.join().unwrap();
}

#[test]
#[ignore = "opted-in disposable PostgreSQL progressive result measurement"]
fn progressive_query_and_browse_first_rows() {
    use crate::db::progressive::{Mailbox, Scope};
    use std::sync::Mutex;
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = PostgresDriver::open(
        &crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port: 54329,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        },
        cancel.clone(),
    )
    .unwrap();
    driver.client.batch_execute("CREATE TEMP VIEW progressive_rows AS SELECT i, repeat('x',4096) AS payload FROM generate_series(1,300) i WHERE pg_sleep(0.002) IS NOT NULL").unwrap();
    let table = "progressive_rows".to_owned();
    driver
        .browse(&Browse {
            table: table.clone(),
            ..Default::default()
        })
        .unwrap();
    driver.browse_catalog.clear();
    for browse in [false, true] {
        for repetition in 0..2 {
            let mailbox = Arc::new(Mailbox::default());
            let first = Arc::new(Mutex::new(None));
            let started = Instant::now();
            let _scope = Scope::enter(mailbox.clone(), {
                let mailbox = mailbox.clone();
                let first = first.clone();
                Arc::new(move || {
                    if let Some(grid) = mailbox.take()
                        && grid.row_count() > 0
                    {
                        first
                            .lock()
                            .unwrap()
                            .get_or_insert((started.elapsed(), grid.row_count()));
                        assert!(grid.fetching);
                    }
                })
            });
            let grid = if browse {
                driver
                    .browse(&Browse {
                        table: table.clone(),
                        ..Default::default()
                    })
                    .unwrap()
                    .grid
            } else {
                let report = driver.execute("SELECT * FROM progressive_rows", true, &cancel);
                assert!(report.error.is_none(), "{:?}", report.error);
                Arc::unwrap_or_clone(report.grids[0].clone())
            };
            let elapsed = started.elapsed();
            let (first, rows) = first.lock().unwrap().expect("no partial rows published");
            assert_eq!(grid.row_count(), 300);
            assert!(!grid.fetching);
            assert!(rows < 300);
            assert!(first < elapsed / 2, "first={first:?}, complete={elapsed:?}");
            assert_eq!(driver.client.transaction_status(), Some(b'I'));
            eprintln!(
                "progressive browse={browse} repetition={repetition}: first={first:?}, complete={elapsed:?}, initial_rows={rows}"
            );
        }
    }
}

#[test]
#[ignore = "opted-in disposable PostgreSQL batched-delete latency comparison"]
fn delete_wan_latency_comparison() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let proxy = std::thread::spawn(move || {
        let (downstream, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect("127.0.0.1:54329").unwrap();
        upstream.set_nodelay(true).unwrap();
        downstream.set_nodelay(true).unwrap();
        fn forward(mut source: TcpStream, mut target: TcpStream) {
            // Delay arrival, not every sequential read: packets already in
            // flight must overlap just as they do on a real network link.
            let shutdown = source.try_clone().unwrap();
            let (send, receive) = std::sync::mpsc::sync_channel(64);
            let reader = std::thread::spawn(move || {
                let mut bytes = [0u8; 65536];
                while let Ok(length) = source.read(&mut bytes) {
                    if length == 0 {
                        break;
                    }
                    let deadline = Instant::now() + Duration::from_millis(15);
                    if send.send((deadline, bytes[..length].to_vec())).is_err() {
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
        let reverse = std::thread::spawn(move || forward(reverse_source, reverse_target));
        forward(downstream, upstream);
        reverse.join().unwrap();
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = PostgresDriver::open(
        &crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        },
        cancel.clone(),
    )
    .unwrap();

    driver.client.batch_execute("CREATE TEMP TABLE delete_batch_latency(a integer,b text,n integer,PRIMARY KEY(a,b)); INSERT INTO delete_batch_latency SELECT n,'key',0 FROM generate_series(1,8) n").unwrap();
    let changes: Vec<_> = (1..=8)
        .map(|id| Change::DeleteRow {
            table: "delete_batch_latency".into(),
            original: vec![
                Value::Integer(id),
                Value::Text("key".into()),
                Value::Integer(0),
            ],
        })
        .collect();
    let mut separate = ChangePlan::default();
    for change in &changes {
        let mut single = driver.plan(std::slice::from_ref(change)).unwrap();
        if separate.schemas.is_empty() {
            separate.schemas = single.schemas.clone();
        }
        single.preconditions[0].before_statement = separate.statements.len();
        separate.preconditions.extend(single.preconditions);
        separate.statements.extend(single.statements);
    }
    let grouped = driver.plan(&changes).unwrap();
    assert_eq!(grouped.statements.len(), 1);
    assert_eq!(grouped.statements[0].expected_rows, Some(8));
    assert!(grouped.statements[0].sql.contains("$16::"));
    assert_eq!(grouped.preconditions.len(), 8);
    let mut timings = [Vec::new(), Vec::new()];
    for sample in 0..5 {
        for index in if sample % 2 == 0 { [0, 1] } else { [1, 0] } {
            driver.client.batch_execute("TRUNCATE delete_batch_latency; INSERT INTO delete_batch_latency SELECT n,'key',0 FROM generate_series(1,8) n").unwrap();
            let start = Instant::now();
            driver
                .apply(if index == 0 { &separate } else { &grouped })
                .unwrap();
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "delete save sample={sample} grouped={} complete_ms={ms:.2}",
                index == 1
            );
            timings[index].push(ms);
            assert_eq!(
                driver
                    .client
                    .query_one("SELECT count(*) FROM delete_batch_latency", &[])
                    .unwrap()
                    .get::<_, i64>(0),
                0
            );
        }
    }
    for values in &mut timings {
        values.sort_by(f64::total_cmp);
    }
    eprintln!(
        "delete save 8 rows, 30ms simulated RTT: separate median={:.2}ms grouped median={:.2}ms",
        timings[0][2], timings[1][2]
    );
    assert!(timings[1][2] < timings[0][2] * 0.90);
    driver.client.batch_execute("INSERT INTO delete_batch_latency SELECT n,'key',0 FROM generate_series(1,8) n; UPDATE delete_batch_latency SET n=1 WHERE a=8").unwrap();
    assert!(driver.apply(&grouped).unwrap_err().contains("row changed"));
    assert_eq!(
        driver
            .client
            .query_one("SELECT count(*) FROM delete_batch_latency", &[])
            .unwrap()
            .get::<_, i64>(0),
        8
    );
    driver.client.batch_execute("BEGIN").unwrap();
    assert!(driver.apply(&grouped).is_err());
    driver.client.batch_execute("ROLLBACK").unwrap();
    drop(driver);
    proxy.join().unwrap();
}

#[test]
#[ignore = "opted-in disposable PostgreSQL edit planning latency comparison"]
fn edit_planning_wan_latency_comparison() {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    assert_eq!(std::env::var("RUSTABLE_POSTGRES_QA").as_deref(), Ok("1"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let groups = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let proxy_groups = groups.clone();
    let proxy = std::thread::spawn(move || {
        let (downstream, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect("127.0.0.1:54329").unwrap();
        upstream.set_nodelay(true).unwrap();
        downstream.set_nodelay(true).unwrap();
        fn forward(
            mut source: TcpStream,
            mut target: TcpStream,
            groups: Option<Arc<std::sync::atomic::AtomicUsize>>,
        ) {
            // Delay arrival, not every sequential read: packets already in
            // flight must overlap just as they do on a real network link.
            let shutdown = source.try_clone().unwrap();
            let (send, receive) = std::sync::mpsc::sync_channel(64);
            let reader = std::thread::spawn(move || {
                let mut bytes = [0u8; 65536];
                let mut wire = Vec::new();
                let mut startup = true;
                while let Ok(length) = source.read(&mut bytes) {
                    if length == 0 {
                        break;
                    }
                    if let Some(groups) = &groups {
                        wire.extend_from_slice(&bytes[..length]);
                        loop {
                            let offset = usize::from(!startup);
                            if wire.len() < offset + 4 {
                                break;
                            }
                            let size =
                                u32::from_be_bytes(wire[offset..offset + 4].try_into().unwrap())
                                    as usize;
                            assert!(
                                (4..=1024 * 1024).contains(&size),
                                "invalid fixture protocol message"
                            );
                            if wire.len() < offset + size {
                                break;
                            }
                            if !startup && matches!(wire[0], b'S' | b'Q') {
                                groups.fetch_add(1, Ordering::SeqCst);
                            }
                            wire.drain(..offset + size);
                            startup = false;
                        }
                    }
                    let deadline = Instant::now() + Duration::from_millis(15);
                    if send.send((deadline, bytes[..length].to_vec())).is_err() {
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
        let reverse = std::thread::spawn(move || forward(reverse_source, reverse_target, None));
        forward(downstream, upstream, Some(proxy_groups));
        reverse.join().unwrap();
    });
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver = PostgresDriver::open(
        &crate::connection::PostgresConfig {
            host: "127.0.0.1".into(),
            port,
            database: "rustable_qa".into(),
            user: "postgres".into(),
            password: "rustable_qa_only".into(),
            tls: crate::connection::PostgresTlsMode::Disable,
            ssh: None,
        },
        cancel.clone(),
    )
    .unwrap();

    driver.client.batch_execute("CREATE TEMP TABLE planning_latency(id int PRIMARY KEY, n int); INSERT INTO planning_latency VALUES(1,0)").unwrap();
    let changes = vec![Change::Cell {
        table: "planning_latency".into(),
        original_columns: None,
        original: vec![Value::Integer(1), Value::Integer(0)],
        column: "n".into(),
        value: Value::Integer(1),
    }];
    let mut planning = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let mut saving = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    for sample in 0..6 {
        let mut plans = Vec::new();
        for index in if sample % 2 == 0 {
            [3, 2, 1, 0]
        } else {
            [0, 1, 2, 3]
        } {
            driver
                .client
                .batch_execute("UPDATE planning_latency SET n=0")
                .unwrap();
            groups.store(0, Ordering::SeqCst);
            let start = Instant::now();
            let plan = if index == 0 {
                changes::plan_legacy(&mut driver, &changes)
            } else {
                driver.plan(&changes)
            }
            .unwrap();
            let preview_ms = start.elapsed().as_secs_f64() * 1000.0;
            if index == 0 {
                changes::apply_legacy(&mut driver, &plan)
            } else if index == 1 {
                changes::apply_previous(&mut driver, &plan)
            } else if index == 2 {
                changes::apply_six_exchanges(&mut driver, &plan)
            } else {
                driver.apply(&plan)
            }
            .unwrap();
            let save_ms = start.elapsed().as_secs_f64() * 1000.0;
            if index == 2 {
                assert_eq!(groups.load(Ordering::SeqCst), 6);
            }
            if index == 3 {
                assert_eq!(
                    groups.load(Ordering::SeqCst),
                    3,
                    "one planning group + BEGIN/server guards and writes + COMMIT"
                );
            }
            eprintln!(
                "planning sample={sample} path={index} preview_ms={preview_ms:.2} plan_and_apply_ms={save_ms:.2}"
            );
            if sample > 0 {
                planning[index].push(preview_ms);
                saving[index].push(save_ms);
            }
            plans.push(serde_json::to_value(plan).unwrap());
            assert_eq!(
                driver
                    .client
                    .query_one("SELECT n FROM planning_latency", &[])
                    .unwrap()
                    .get::<_, i32>(0),
                1
            );
        }
        assert_eq!(plans[0], plans[3]);
        assert_eq!(plans[0], plans[2]);
        assert_eq!(
            plans[0], plans[1],
            "optimization must generate the exact same plan and guards"
        );
    }
    for samples in planning.iter_mut().chain(saving.iter_mut()) {
        samples.sort_by(f64::total_cmp);
    }
    eprintln!(
        "30ms RTT: preview old={:.2}ms new={:.2}ms; plan+apply old={:.2}ms new={:.2}ms",
        planning[0][2], planning[1][2], saving[0][2], saving[1][2]
    );
    assert!(
        planning[1][2] < planning[0][2] * 0.35,
        "preview must remove at least 65% of WAN delay"
    );
    assert!(
        saving[1][2] < saving[0][2] * 0.60,
        "full save must retain the metadata improvement"
    );
    eprintln!(
        "30ms RTT: metadata-only plan+apply={:.2}ms; transaction-optimized={:.2}ms",
        saving[1][2], saving[2][2]
    );
    assert!(
        saving[2][2] < saving[1][2] * 0.75,
        "transaction path must remove at least 25% of the remaining delay"
    );
    eprintln!(
        "30ms RTT: six-exchange plan+apply={:.2}ms; server-checks={:.2}ms",
        saving[2][2], saving[3][2]
    );
    assert!(
        saving[3][2] < saving[2][2] * 0.75,
        "server checks must remove at least 25% of the remaining delay"
    );
    for sample in 0..3 {
        driver.client.batch_execute("TRUNCATE planning_latency; INSERT INTO planning_latency SELECT id,0 FROM generate_series(1,128) AS id").unwrap();
        let changes = (1..=128)
            .map(|id| Change::Cell {
                table: "planning_latency".into(),
                original_columns: None,
                original: vec![Value::Integer(id), Value::Integer(0)],
                column: "n".into(),
                value: Value::Integer(1),
            })
            .collect::<Vec<_>>();
        groups.store(0, Ordering::SeqCst);
        let start = Instant::now();
        let plan = driver.plan(&changes).unwrap();
        driver.apply(&plan).unwrap();
        eprintln!(
            "128 independent edits sample={sample} plan+apply_ms={:.2}",
            start.elapsed().as_secs_f64() * 1000.0
        );
        assert_eq!(
            groups.load(Ordering::SeqCst),
            3,
            "row count must not add network waits"
        );
        assert_eq!(
            driver
                .client
                .query_one("SELECT count(*) FROM planning_latency WHERE n=1", &[])
                .unwrap()
                .get::<_, i64>(0),
            128
        );
    }
    driver.client.batch_execute("CREATE TEMP TABLE planning_other(id int PRIMARY KEY,n int); INSERT INTO planning_other VALUES(1,0)").unwrap();
    let edits = [
        Change::Cell {
            table: "planning_latency".into(),
            original_columns: None,
            original: vec![Value::Integer(1), Value::Integer(1)],
            column: "n".into(),
            value: Value::Integer(2),
        },
        Change::Cell {
            table: "planning_other".into(),
            original_columns: None,
            original: vec![Value::Integer(1), Value::Integer(0)],
            column: "n".into(),
            value: Value::Integer(2),
        },
    ];
    groups.store(0, Ordering::SeqCst);
    let start = Instant::now();
    let plan = driver.plan(&edits).unwrap();
    driver.apply(&plan).unwrap();
    eprintln!(
        "two-table plan+apply_ms={:.2}",
        start.elapsed().as_secs_f64() * 1000.0
    );
    assert_eq!(
        groups.load(Ordering::SeqCst),
        3,
        "multiple tables must not add network waits"
    );
    assert_eq!(
        driver
            .client
            .query_one("SELECT n FROM planning_other", &[])
            .unwrap()
            .get::<_, i32>(0),
        2
    );
    let table = plan.schemas[0].0.clone();
    driver.client.batch_execute("SELECT 1").unwrap(); // Drain baseline statement cleanup outside timing.
    for sample in 0..6 {
        let edits = [Change::Cell {
            table: table.clone(),
            original_columns: None,
            original: vec![Value::Integer(1), Value::Integer(2 + sample)],
            column: "n".into(),
            value: Value::Integer(3 + sample),
        }];
        groups.store(0, Ordering::SeqCst);
        let start = Instant::now();
        let plan = driver.plan(&edits).unwrap();
        let preview_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(
            groups.load(Ordering::SeqCst),
            0,
            "cached preparation must be local"
        );
        driver.apply(&plan).unwrap();
        eprintln!(
            "cached sample={sample} preview_ms={preview_ms:.3} plan+apply_ms={:.2}",
            start.elapsed().as_secs_f64() * 1000.0
        );
        assert_eq!(
            groups.load(Ordering::SeqCst),
            2,
            "warm save needs only guarded execution and commit"
        );
        assert_eq!(
            driver
                .client
                .query_typed(&format!("SELECT n FROM {table} WHERE id=1"), &[])
                .unwrap()[0]
                .get::<_, i32>(0),
            3 + sample as i32
        );
    }
    drop(driver);
    proxy.join().unwrap();
}
