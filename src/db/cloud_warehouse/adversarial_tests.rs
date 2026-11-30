use super::tests::{config, read, reply};
use super::*;
use std::{net::TcpListener, thread};
#[test]
fn cancelling_stalled_status_cleans_up_known_jobs_without_replay() {
    for engine in [Engine::BigQuery, Engine::Snowflake] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let server = thread::spawn(move || {
            let (socket, line, _) = read(listener.accept().unwrap().0);
            assert!(line.starts_with("POST "));
            match engine {
                Engine::BigQuery => reply(
                    socket,
                    200,
                    json!({"jobReference":{"jobId":"fixture-job","location":"US"},"jobComplete":false}),
                ),
                Engine::Snowflake => reply(socket, 202, json!({"statementHandle":"fixture-job"})),
            }
            let (stalled, line, _) = read(listener.accept().unwrap().0);
            assert!(line.starts_with("GET "));
            assert!(line.contains("fixture-job"));
            flag.store(true, Ordering::Relaxed);
            let (socket, line, _) = read(listener.accept().unwrap().0);
            assert!(line.starts_with("POST "));
            assert!(line.contains("fixture-job/cancel"));
            reply(socket, 200, json!({}));
            drop(stalled);
            listener.set_nonblocking(true).unwrap();
            assert!(listener.accept().is_err());
        });
        let mut driver = CloudWarehouseDriver::open(config(engine, endpoint), cancel).unwrap();
        let started = Instant::now();
        let error = driver.run("SELECT 1", true).err().unwrap();
        assert!(error.contains("cancellation requested"), "{error}");
        assert!(driver.uncertain, "job final status is still unconfirmed");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "stalled status must not wait35seconds"
        );
        server.join().unwrap();
    }
}
#[test]
fn failed_status_poll_cleans_up_and_redacts_server_error_body() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (socket, _, _) = read(listener.accept().unwrap().0);
        reply(
            socket,
            200,
            json!({"jobReference":{"jobId":"fixture-job","location":"US"},"jobComplete":false}),
        );
        let (socket, _, _) = read(listener.accept().unwrap().0);
        reply(
            socket,
            503,
            json!({"error":"fixture-access-token secret query value"}),
        );
        let (socket, line, _) = read(listener.accept().unwrap().0);
        assert!(line.contains("fixture-job/cancel"));
        reply(socket, 200, json!({}));
    });
    let mut driver = CloudWarehouseDriver::open(
        config(Engine::BigQuery, endpoint),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    let error = driver.run("SELECT 1", true).err().unwrap();
    assert!(error.contains("503"));
    assert!(!error.contains("fixture-access-token"));
    assert!(error.contains("cancellation requested"));
    assert!(driver.uncertain);
    server.join().unwrap();
}
#[test]
fn bigquery_nonterminal_warning_does_not_abandon_running_job() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (socket, _, _) = read(listener.accept().unwrap().0);
        reply(
            socket,
            200,
            json!({"jobReference":{"jobId":"fixture-job","location":"US"},"jobComplete":false,"errors":[{"reason":"warning","message":"private query details"}]}),
        );
        let (socket, line, _) = read(listener.accept().unwrap().0);
        assert!(line.starts_with("GET "));
        reply(
            socket,
            200,
            json!({"jobComplete":true,"schema":{"fields":[{"name":"n","type":"INTEGER"}]},"rows":[{"f":[{"v":"1"}]}]}),
        );
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    });
    let mut driver = CloudWarehouseDriver::open(
        config(Engine::BigQuery, endpoint),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    assert_eq!(
        driver.run("SELECT 1", true).unwrap().rows[0][0],
        Value::Text("1".into())
    );
    server.join().unwrap();
}

#[test]
fn malformed_submission_ids_never_become_requests_or_echoed_errors() {
    for engine in [Engine::BigQuery, Engine::Snowflake] {
        for id in ["../private-secret".to_string(), "x".repeat(1025)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server = thread::spawn(move || {
                let (socket, _, _) = read(listener.accept().unwrap().0);
                let body = match engine {
                    Engine::BigQuery => {
                        json!({"jobReference":{"jobId":id,"location":"US"},"jobComplete":false})
                    }
                    Engine::Snowflake => json!({"statementHandle":id}),
                };
                reply(socket, 202, body);
                listener.set_nonblocking(true).unwrap();
                assert!(listener.accept().is_err());
            });
            let mut driver = CloudWarehouseDriver::open(
                config(engine, endpoint),
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
            let error = driver.run("SELECT 1", true).err().unwrap();
            assert!(error.contains("invalid"), "{error}");
            assert!(!error.contains("private-secret"));
            assert!(driver.uncertain);
            server.join().unwrap();
        }
    }
}

#[test]
fn snowflake_async_owns_job_before_immediate_result_poll() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (socket, line, _) = read(listener.accept().unwrap().0);
            assert!(line.starts_with("POST /api/v2/statements?"));
            assert!(line.contains("async=true"));
            thread::sleep(Duration::from_millis(40));
            reply(
                socket,
                202,
                json!({"statementHandle":"fixture-job","statementStatusUrl":"https://untrusted.invalid/ignored"}),
            );
            let (socket, line, _) = read(listener.accept().unwrap().0);
            assert!(line.starts_with("GET /api/v2/statements/fixture-job "));
            thread::sleep(Duration::from_millis(40));
            reply(
                socket,
                200,
                json!({"resultSetMetaData":{"rowType":[{"name":"VALUE","type":"fixed"}],"partitionInfo":[{"rowCount":1}]},"data":[["1"]]}),
            );
        }
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    });
    let mut driver = CloudWarehouseDriver::open(
        config(Engine::Snowflake, endpoint),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();
    for phase in ["first", "repeat"] {
        let started = Instant::now();
        let grid = driver.run("SELECT 1", true).unwrap();
        assert_eq!(grid.rows.len(), 1);
        let elapsed = started.elapsed();
        eprintln!(
            "Snowflake async mock {phase}: 2 sequential exchanges with40ms delay each: {elapsed:?}; synchronous reference budget1exchange40ms"
        );
        assert!(
            elapsed < Duration::from_millis(450),
            "Unexpected first-poll delay: {elapsed:?}"
        );
    }
    server.join().unwrap();
}
