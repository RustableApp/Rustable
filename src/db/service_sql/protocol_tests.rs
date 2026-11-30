use super::*;
use std::io::{Read, Write};

fn fixture(
    engine: Engine,
    response: &'static str,
) -> (ServiceSqlDriver, std::thread::JoinHandle<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        let header = String::from_utf8(request.clone()).unwrap();
        let size: usize = header
            .lines()
            .find_map(|line| {
                line.to_lowercase()
                    .strip_prefix("content-length:")
                    .map(str::trim)
                    .map(str::to_owned)
            })
            .unwrap()
            .parse()
            .unwrap();
        let mut body = vec![0; size];
        socket.read_exact(&mut body).unwrap();
        request.extend(body);
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
        String::from_utf8(request).unwrap()
    });
    let mut settings = crate::service_connection::Settings::new(engine);
    settings.endpoint = format!("http://127.0.0.1:{port}");
    settings.account_id = "account".into();
    settings.database = "database".into();
    (
        ServiceSqlDriver::open(
            settings.with_secret("test-secret".into()),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap(),
        served,
    )
}
#[test]
fn one_exchange_carries_metadata_readonly_enforcement_and_stream_cleanup() {
    for (engine, body) in [
        (
            Engine::ClickHouse,
            r#"{"meta":[{"name":"empty","type":"String"}],"data":[],"rows":0}"#,
        ),
        (
            Engine::CloudflareD1,
            r#"{"success":true,"result":[{"success":true,"results":{"columns":["empty"],"rows":[]},"meta":{"changes":0}}]}"#,
        ),
    ] {
        let (mut driver, server) = fixture(engine, body);
        let result = driver.execute(
            "SELECT 'x' AS empty WHERE 0=1",
            true,
            &AtomicBool::new(false),
        );
        assert!(result.error.is_none(), "{:?}", result.error);
        assert_eq!(result.grids[0].columns, ["empty"]);
        assert!(result.grids[0].rows.is_empty());
        let request = server.join().unwrap();
        // The fixture accepts exactly one exchange; a ping/describe/cleanup
        // request would fail rather than silently expanding the budget.
        match engine {
            Engine::ClickHouse => {
                assert!(request.contains("readonly=1"));
                assert!(request.contains("default_format=JSONCompact"));
            }
            Engine::Libsql => unreachable!(),
            Engine::CloudflareD1 => {
                assert!(request.starts_with("POST /accounts/account/d1/database/database/raw "))
            }
        }
    }
}
#[test]
fn cancelled_write_drops_transport_and_requires_reconnect_without_replay() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut settings = crate::service_connection::Settings::new(Engine::Libsql);
    settings.endpoint = format!("http://{}", listener.local_addr().unwrap());
    let cancel = Arc::new(AtomicBool::new(false));
    let server_cancel = cancel.clone();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut bytes = [0; 4096];
        assert!(socket.read(&mut bytes).unwrap() > 0);
        server_cancel.store(true, Ordering::Release);
        // The client must drop the connection instead of leaving a background
        // request alive or claiming that a server-side write was rolled back.
        while socket.read(&mut bytes).unwrap_or(0) > 0 {}
    });
    let mut driver =
        ServiceSqlDriver::open(settings.with_secret("test-secret".into()), cancel.clone()).unwrap();
    let started = std::time::Instant::now();
    let result = driver.execute("INSERT INTO t VALUES (1)", false, &cancel);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(result.error.unwrap().contains("verify writes"));
    assert_eq!(driver.transaction_state(), TransactionState::Disconnected);
    cancel.store(false, Ordering::Release);
    assert!(
        driver
            .request("INSERT INTO t VALUES (1)", false)
            .unwrap_err()
            .contains("Reconnect")
    );
    server.join().unwrap();
}

#[test]
fn libsql_unsafe_execution_and_close_share_one_exchange() {
    let (mut driver, server) = fixture(
        Engine::Libsql,
        r#"{"baton":null,"results":[{"type":"ok","response":{"type":"execute","result":{"cols":[{"name":"empty"}],"rows":[],"affected_row_count":0}}},{"type":"ok","response":{"type":"close"}}]}"#,
    );
    let result = driver.execute("SELECT 1 AS empty WHERE 0", false, &AtomicBool::new(false));
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(result.grids[0].columns, ["empty"]);
    let request = server.join().unwrap();
    let body: Json = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["requests"][0]["type"], "execute");
    assert_eq!(body["requests"][1]["type"], "close");
}

#[test]
fn libsql_missing_close_disables_reuse_after_submitted_write() {
    let (mut driver, server) = fixture(
        Engine::Libsql,
        r#"{"baton":"still-open","results":[{"type":"ok","response":{"type":"execute","result":{"cols":[],"rows":[],"affected_row_count":1}}}]}"#,
    );
    let result = driver.execute("INSERT INTO t VALUES(1)", false, &AtomicBool::new(false));
    assert!(result.error.unwrap().contains("closure"));
    assert_eq!(driver.transaction_state(), TransactionState::Disconnected);
    assert!(
        driver
            .request("SELECT 1", true)
            .unwrap_err()
            .contains("Reconnect")
    );
    server.join().unwrap();
}
