use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};
fn read(socket: TcpStream) -> (TcpStream, String) {
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut input = BufReader::new(socket);
    let mut length = 0;
    let mut operation = String::new();
    loop {
        let mut line = String::new();
        input.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().unwrap();
            }
            if key.eq_ignore_ascii_case("x-amz-target") {
                operation = value.trim().into();
            }
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body).unwrap();
    (input.into_inner(), operation)
}
fn reply(mut socket: TcpStream, value: Json) {
    let body = value.to_string();
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}
#[test]
fn cancellation_during_submission_or_stalled_poll_stops_exact_known_job() {
    for during_submission in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let server = thread::spawn(move || {
            let (socket, operation) = read(listener.accept().unwrap().0);
            assert!(operation.ends_with("StartQueryExecution"));
            if during_submission {
                flag.store(true, Ordering::Relaxed);
            }
            reply(socket, json!({"QueryExecutionId":"fixture-query"}));
            let stalled = if !during_submission {
                let (socket, operation) = read(listener.accept().unwrap().0);
                assert!(operation.ends_with("GetQueryExecution"));
                flag.store(true, Ordering::Relaxed);
                Some(socket)
            } else {
                None
            };
            let (socket, operation) = read(listener.accept().unwrap().0);
            assert!(operation.ends_with("StopQueryExecution"));
            reply(socket, json!({}));
            drop(stalled);
            listener.set_nonblocking(true).unwrap();
            assert!(listener.accept().is_err());
        });
        let mut settings = crate::aws_connection::AthenaSettings::default();
        settings.aws.endpoint = endpoint;
        let credentials = crate::aws_connection::Credentials {
            access_key_id: "fixture".into(),
            secret_access_key: "fixture-secret".into(),
            session_token: String::new(),
        };
        let mut driver = AthenaDriver::open(
            AthenaConfig {
                settings,
                credentials,
            },
            cancel,
        )
        .unwrap();
        let start = Instant::now();
        let error = driver.run("SELECT 1", true).err().unwrap();
        assert!(
            error
                .to_ascii_lowercase()
                .contains("cancellation requested"),
            "{error}"
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        server.join().unwrap();
    }
}
