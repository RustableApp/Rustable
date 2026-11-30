use super::*;
use std::io::{Read, Write};
fn request(listener: &std::net::TcpListener) -> (std::net::TcpStream, Json) {
    listener.set_nonblocking(true).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut socket = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "expected cleanup request"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("{e}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut header = Vec::new();
    let mut byte = [0];
    while !header.ends_with(b"\r\n\r\n") {
        assert!(header.len() < 16384);
        socket.read_exact(&mut byte).unwrap();
        header.push(byte[0]);
    }
    let text = String::from_utf8(header).unwrap();
    let size: usize = text
        .lines()
        .find_map(|s| {
            s.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|n| n.trim().parse().unwrap())
        })
        .unwrap();
    assert!(size < 16384);
    let mut body = vec![0; size];
    socket.read_exact(&mut body).unwrap();
    (socket, serde_json::from_slice(&body).unwrap())
}
fn respond(mut socket: std::net::TcpStream, body: Json) {
    let body = body.to_string();
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
}
#[test]
fn libsql_description_gates_execution_and_redirects_never_forward_secrets() {
    for (classification, route, execute) in [
        (json!(true), Json::Null, true),
        (json!(false), Json::Null, false),
        (Json::Null, Json::Null, false),
        (
            json!(true),
            json!("https://different.example/v2/pipeline"),
            true,
        ),
    ] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (socket, body) = request(&listener);
            assert_eq!(body["requests"][0]["type"], "describe");
            respond(
                socket,
                json!({"baton":null,"base_url":route,"results":[{"type":"ok","response":{"type":"describe","result":{"is_readonly":classification}}},{"type":"ok","response":{"type":"close"}}]}),
            );
            assert_eq!(body["requests"][1]["type"], "close");
            if execute {
                let (socket, body) = request(&listener);
                assert!(body.get("baton").is_none());
                assert_eq!(body["requests"][0]["type"], "execute");
                assert_eq!(body["requests"][1]["type"], "close");
                respond(
                    socket,
                    json!({"baton":null,"results":[{"type":"ok","response":{"type":"execute","result":{"cols":[{"name":"n"}],"rows":[],"affected_row_count":0}}},{"type":"ok","response":{"type":"close"}}]}),
                );
            }
        });
        let mut settings = crate::service_connection::Settings::new(Engine::Libsql);
        settings.endpoint = endpoint;
        let mut driver = ServiceSqlDriver::open(
            settings.with_secret("must-not-leak".into()),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let result = driver.request("SELECT 1 AS n", true);
        assert_eq!(result.is_ok(), execute, "{result:?}");
        server.join().unwrap();
    }
}
#[test]
fn libsql_cancelled_execution_already_queues_close() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let cancel = Arc::new(AtomicBool::new(false));
    let server_cancel = cancel.clone();
    let server = std::thread::spawn(move || {
        let (socket, _) = request(&listener);
        respond(
            socket,
            json!({"baton":null,"results":[{"type":"ok","response":{"type":"describe","result":{"is_readonly":true}}},{"type":"ok","response":{"type":"close"}}]}),
        );
        let (socket, body) = request(&listener);
        assert_eq!(body["requests"][0]["type"], "execute");
        assert_eq!(body["requests"][1]["type"], "close");
        server_cancel.store(true, Ordering::Release);
        drop(socket);
    });
    let mut settings = crate::service_connection::Settings::new(Engine::Libsql);
    settings.endpoint = endpoint;
    let mut driver = ServiceSqlDriver::open(settings.with_secret(String::new()), cancel).unwrap();
    let start = std::time::Instant::now();
    assert!(driver.request("SELECT 1", true).is_err());
    assert!(start.elapsed() < Duration::from_secs(3));
    server.join().unwrap();
}
