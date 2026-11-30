//! A scoped graceful cancel with a bounded, socket-specific abort fallback.
use super::*;
use std::sync::{Condvar, Mutex};
const CANCEL_DEADLINE: Duration = Duration::from_secs(2);
struct State {
    primary: ::mysql::ShutdownHandle,
    control: Option<::mysql::ShutdownHandle>,
    completed: bool,
    aborted: bool,
}
impl State {
    fn abort(&mut self) {
        if !self.completed {
            self.aborted = true;
            // Stop control first so it cannot issue a later KILL after this
            // primary connection has been torn down and its ID becomes reusable.
            if let Some(control) = &self.control {
                let _ = control.shutdown();
            }
            let _ = self.primary.shutdown();
        }
    }
}
type Registry = Arc<(Mutex<State>, Condvar)>;
fn abort(registry: &Registry) {
    let (lock, wake) = &**registry;
    lock.lock().unwrap_or_else(|e| e.into_inner()).abort();
    wake.notify_all();
}
/// No control connection/deadline worker on healthy operations. The send gate
/// keeps the primary borrowed until any in-flight KILL has finished; completion
/// prohibits further KILLs. Both scoped workers finish before caller reuse/drop.
pub(super) fn with_cancel<T>(
    config: &MysqlConfig,
    _destination: Option<std::net::SocketAddr>,
    id: u32,
    primary: ::mysql::ShutdownHandle,
    cancel: &AtomicBool,
    run: impl FnOnce() -> T,
) -> (T, Option<String>, bool) {
    let registry = Arc::new((
        Mutex::new(State {
            primary,
            control: None,
            completed: false,
            aborted: false,
        }),
        Condvar::new(),
    ));
    let gate = Mutex::new(());
    std::thread::scope(|scope| {
        let (done, completion) = std::sync::mpsc::channel::<()>();
        let state = registry.clone();
        let gate = &gate;
        let watch = scope.spawn(move || -> Result<(), String> {
            loop {
                match completion.recv_timeout(Duration::from_millis(10)) {
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                }
                if cancel.load(Ordering::Acquire) {
                    break;
                }
            }
            // Scoped and created only after cancellation. Even a panic or slow
            // handshake cannot leave a detached control worker behind.
            std::thread::scope(|deadline_scope| {
                let deadline_state = state.clone();
                deadline_scope.spawn(move || {
                    let (lock, wake) = &*deadline_state;
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let (mut guard, _) = wake
                        .wait_timeout_while(guard, CANCEL_DEADLINE, |s| !s.completed && !s.aborted)
                        .unwrap_or_else(|e| e.into_inner());
                    if !guard.completed && !guard.aborted {
                        guard.abort();
                        wake.notify_all();
                    }
                });
                let result = (|| {
                    let peer = {
                        let guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
                        if guard.completed {
                            return Ok(());
                        }
                        guard
                            .primary
                            .peer_addr()
                            .map_err(|e| format!("Could not locate cancellation endpoint: {e}"))?
                    };
                    let mut options = config.clone();
                    options.connect_timeout = Duration::from_secs(1);
                    options.read_timeout = Duration::from_secs(1);
                    // Original TLS hostname, CA and credentials remain intact;
                    // the established peer avoids DNS and preserves SSH routing.
                    let opts = OptsBuilder::from(&options)
                        .tcp_destination(Some(peer))
                        .write_timeout(Some(Duration::from_secs(1)))
                        .db_name(None::<String>)
                        .init(Vec::<String>::new());
                    let registration = state.clone();
                    let mut control = Conn::new_with_socket_hook(opts, move |socket| {
                        let mut guard = registration.0.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(socket) = socket {
                            if guard.completed || guard.aborted {
                                let _ = socket.shutdown();
                            } else {
                                guard.control = Some(socket);
                            }
                        }
                    })
                    .map_err(|e| {
                        format!("Could not connect to cancel query: {}", error_message(&e))
                    })?;
                    loop {
                        {
                            let _send = gate.lock().unwrap_or_else(|e| e.into_inner());
                            let guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
                            if guard.completed {
                                return Ok(());
                            }
                            if guard.aborted {
                                return Err("Cancellation deadline expired".into());
                            }
                            drop(guard);
                            control
                                .query_drop(format!("KILL QUERY {id}"))
                                .map_err(|e| {
                                    format!("Could not cancel query: {}", error_message(&e))
                                })?;
                        }
                        match completion.recv_timeout(Duration::from_millis(50)) {
                            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                return Ok(());
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        }
                    }
                })();
                if result.is_err() {
                    let completed = state.0.lock().unwrap_or_else(|e| e.into_inner()).completed;
                    if completed {
                        return Ok(());
                    }
                    abort(&state);
                }
                result
            })
        });
        let result = run();
        {
            // Wait only for a cancellation already in flight. Healthy operations
            // never contend here and retain their existing round-trip budget.
            let _send = gate.lock().unwrap_or_else(|e| e.into_inner());
            let mut guard = registry.0.lock().unwrap_or_else(|e| e.into_inner());
            guard.completed = true;
            if let Some(control) = &guard.control {
                let _ = control.shutdown();
            }
            registry.1.notify_all();
        }
        drop(done);
        let error = match watch.join() {
            Ok(result) => result.err(),
            Err(_) => Some("Query cancellation worker failed".into()),
        };
        let aborted = registry.0.lock().unwrap_or_else(|e| e.into_inner()).aborted;
        let error = if aborted {
            Some(format!(
                "{}. Connection closed to bound cancellation. Reconnect and verify submitted writes before retrying; nothing was replayed.",
                error.unwrap_or_else(|| "Cancellation deadline expired".into())
            ))
        } else {
            error
        };
        (result, error, aborted)
    })
}

/// Recognize transaction-finalization prefixes without parsing or allocating the
/// whole editor query. Executable comment prefixes are conservative: they can
/// contain a hidden COMMIT, so avoid KILL rather than guessing their payload.
fn transaction_finalization(sql: &str) -> bool {
    fn leading(mut sql: &str) -> Option<&str> {
        loop {
            sql = sql.trim_start();
            if sql.starts_with("/*!") || sql.starts_with("/*M!") {
                return None;
            }
            if sql.starts_with("/*") {
                sql = &sql[sql.find("*/")? + 2..];
            } else if sql.starts_with('#')
                || (sql.starts_with("--")
                    && sql
                        .as_bytes()
                        .get(2)
                        .is_some_and(|b| b.is_ascii_whitespace() || b.is_ascii_control()))
            {
                sql = sql.find('\n').map_or("", |i| &sql[i + 1..]);
            } else {
                return Some(sql);
            }
        }
    }
    fn word(sql: &str) -> (&str, &str) {
        let end = sql.bytes().take_while(u8::is_ascii_alphabetic).count();
        sql.split_at(end)
    }
    let Some(sql) = leading(sql) else {
        return true;
    };
    let (first, rest) = word(sql);
    if first.eq_ignore_ascii_case("COMMIT") || first.eq_ignore_ascii_case("ROLLBACK") {
        return true;
    }
    if first.eq_ignore_ascii_case("XA") {
        let Some(rest) = leading(rest) else {
            return true;
        };
        let (second, _) = word(rest);
        return second.eq_ignore_ascii_case("COMMIT") || second.eq_ignore_ascii_case("ROLLBACK");
    }
    false
}

pub(super) fn with_statement_cancel<T>(
    config: &MysqlConfig,
    destination: Option<std::net::SocketAddr>,
    id: u32,
    primary: ::mysql::ShutdownHandle,
    cancel: &AtomicBool,
    sql: &str,
    run: impl FnOnce() -> T,
) -> (T, Option<String>, bool) {
    if transaction_finalization(sql) {
        let (value, aborted) = with_abort_on_cancel(primary, cancel, run);
        let error = aborted.then(|| "Transaction finalization outcome is unknown after cancellation. Connection closed; reconnect and verify writes before retrying. Nothing was replayed.".to_owned());
        (value, error, aborted)
    } else {
        with_cancel(config, destination, id, primary, cancel, run)
    }
}

/// Transaction finalization must not receive KILL QUERY. Allow its existing
/// response to finish, but after cancellation bound the wait using only shutdown.
/// Completion wins under the same lock, so no delayed close can hit a reused
/// connection. Healthy operations send no additional protocol requests.
pub(super) fn with_abort_on_cancel<T>(
    primary: ::mysql::ShutdownHandle,
    cancel: &AtomicBool,
    run: impl FnOnce() -> T,
) -> (T, bool) {
    let state = Mutex::new(State {
        primary,
        control: None,
        completed: false,
        aborted: false,
    });
    std::thread::scope(|scope| {
        let (done, completion) = std::sync::mpsc::channel::<()>();
        let shared = &state;
        let watch = scope.spawn(move || {
            loop {
                match completion.recv_timeout(Duration::from_millis(10)) {
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                }
                if cancel.load(Ordering::Acquire) {
                    break;
                }
            }
            if completion.recv_timeout(CANCEL_DEADLINE)
                == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            {
                shared.lock().unwrap_or_else(|e| e.into_inner()).abort();
            }
        });
        let result = run();
        state.lock().unwrap_or_else(|e| e.into_inner()).completed = true;
        drop(done);
        let _ = watch.join();
        let aborted = state.lock().unwrap_or_else(|e| e.into_inner()).aborted;
        (result, aborted)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Instant;

    // Obtain the public abort handle before authentication, then deliberately
    // reject the fake handshake. No SQL server or external fixture is involved.
    fn socket_pair() -> (TcpListener, TcpStream, ::mysql::ShutdownHandle) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = listener.try_clone().unwrap();
        let accepting = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            socket.write_all(&[1, 0, 0, 0, 0]).unwrap();
            socket
        });
        let mut handle = None;
        let opts = OptsBuilder::new()
            .ip_or_hostname(Some("127.0.0.1"))
            .tcp_port(port)
            .prefer_socket(false)
            .read_timeout(Some(Duration::from_secs(1)));
        assert!(Conn::new_with_socket_hook(opts, |socket| handle = socket).is_err());
        let mut peer = accepting.join().unwrap();
        // Dropping the rejected Conn emits COM_QUIT; drain that existing packet
        // before observing the abort-only clone's lifetime.
        let mut quit = [0; 5];
        peer.read_exact(&mut quit).unwrap();
        assert_eq!(quit, [1, 0, 0, 0, 1]);
        (listener, peer, handle.unwrap())
    }

    #[test]
    fn stalled_control_handshake_aborts_primary_within_bound() {
        let (listener, mut primary_peer, primary) = socket_pair();
        let control = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut bytes = Vec::new();
            socket.take(16).read_to_end(&mut bytes).unwrap();
            assert!(
                bytes.is_empty() || bytes == [1, 0, 0, 0, 1],
                "only COM_QUIT is allowed; never KILL: {bytes:?}"
            );
        });
        let cancel = AtomicBool::new(true);
        let start = Instant::now();
        let (result, error, aborted) = with_cancel(
            &MysqlConfig {
                tls: false,
                ..Default::default()
            },
            None,
            7,
            primary,
            &cancel,
            || primary_peer.read(&mut [0]),
        );
        assert_eq!(result.unwrap(), 0);
        assert!(aborted);
        assert!(error.unwrap().contains("verify submitted writes"));
        assert!(start.elapsed() < Duration::from_millis(2500));
        control.join().unwrap();
    }

    #[test]
    fn trickling_control_handshake_cannot_extend_cancel_deadline() {
        let (listener, mut primary_peer, primary) = socket_pair();
        let control = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            // A 1000-byte handshake whose bytes keep arriving just before each
            // read timeout. The overall watchdog must still stop it at 2s.
            socket.write_all(&[232, 3, 0, 0]).unwrap();
            let until = Instant::now() + Duration::from_secs(3);
            while Instant::now() < until {
                if socket.write_all(&[0]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(80));
            }
        });
        let start = Instant::now();
        let (result, error, aborted) = with_cancel(
            &MysqlConfig {
                tls: false,
                ..Default::default()
            },
            None,
            7,
            primary,
            &AtomicBool::new(true),
            || primary_peer.read(&mut [0]),
        );
        assert_eq!(result.unwrap(), 0);
        assert!(aborted && error.is_some());
        assert!(start.elapsed() >= Duration::from_millis(1900));
        assert!(start.elapsed() < Duration::from_millis(2500));
        control.join().unwrap();
    }

    #[test]
    fn completion_closes_stalled_control_without_late_kill_or_primary_abort() {
        let (listener, mut primary_peer, primary) = socket_pair();
        let retained = primary.clone();
        let (accepted, ready) = std::sync::mpsc::channel();
        let control = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            accepted.send(()).unwrap();
            assert_eq!(
                socket.read(&mut [0]).unwrap(),
                0,
                "no late KILL bytes after completion"
            );
        });
        let cancel = AtomicBool::new(true);
        let start = Instant::now();
        let (_, error, aborted) = with_cancel(
            &MysqlConfig {
                tls: false,
                ..Default::default()
            },
            None,
            7,
            primary,
            &cancel,
            || {
                ready.recv_timeout(Duration::from_secs(2)).unwrap();
            },
        );
        assert!(!aborted);
        assert!(error.is_none(), "{error:?}");
        assert!(start.elapsed() < Duration::from_millis(500));
        primary_peer
            .set_read_timeout(Some(Duration::from_millis(30)))
            .unwrap();
        assert!(matches!(
            primary_peer.read(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ));
        retained.shutdown().unwrap();
        control.join().unwrap();
    }
    #[test]
    fn transaction_finalization_prefixes_preserve_comments_and_read_queries() {
        for sql in [
            "COMMIT",
            " /* comment */ rollback WORK",
            "--\u{0001}comment\nCOMMIT AND CHAIN",
            "XA /* between */ COMMIT 'x'",
            "/*! COMMIT */",
            "/*M! ROLLBACK */",
        ] {
            assert!(transaction_finalization(sql), "{sql}");
        }
        for sql in [
            "SELECT 'COMMIT'",
            "# rollback\nSELECT 1",
            "/* COMMIT */ SELECT 1",
            "XA START 'x'",
            "--1\nCOMMIT",
        ] {
            assert!(!transaction_finalization(sql), "{sql}");
        }
    }

    #[test]
    fn finalization_abort_is_bounded_without_control_connection_or_late_close() {
        let (listener, mut peer, primary) = socket_pair();
        listener.set_nonblocking(true).unwrap();
        let retained = primary.clone();
        let (value, aborted) = with_abort_on_cancel(primary, &AtomicBool::new(true), || 42);
        assert_eq!(value, 42);
        assert!(!aborted, "completed rollback must preserve its session");
        peer.set_read_timeout(Some(Duration::from_millis(30)))
            .unwrap();
        assert!(
            peer.read(&mut [0]).is_err(),
            "no late shutdown after completion"
        );
        peer.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let started = Instant::now();
        let (value, aborted) =
            with_abort_on_cancel(retained, &AtomicBool::new(true), || peer.read(&mut [0]));
        assert_eq!(value.unwrap(), 0);
        assert!(aborted);
        assert!(started.elapsed() < Duration::from_millis(2500));
        assert!(
            matches!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            ),
            "COMMIT/ROLLBACK must never open a KILL control connection"
        );
    }

    #[test]
    #[ignore = "requires disposable MySQL or SingleStore fixture"]
    fn rejected_control_auth_aborts_real_transaction_without_replay() {
        let port: u16 = std::env::var("RUSTABLE_CANCEL_TEST_PORT")
            .unwrap()
            .parse()
            .unwrap();
        assert!([43316, 43318, 43321].contains(&port));
        let single = port == 43321;
        let mut config = MysqlConfig {
            host: if port == 43318 {
                "localhost"
            } else {
                "127.0.0.1"
            }
            .into(),
            port,
            root_certificate: if port == 43318 {
                Some(std::env::var_os("RUSTABLE_MYSQL_TEST_CA").unwrap().into())
            } else {
                None
            },
            user: if single { "root" } else { "rustable" }.into(),
            password: if single {
                "rustable-singlestore-test-only"
            } else {
                "rustable-test-only"
            }
            .into(),
            database: if single { "" } else { "rustable_test" }.into(),
            tls: port == 43318,
            read_timeout: Duration::from_secs(120),
            ..Default::default()
        };
        let mut observer = Conn::new(OptsBuilder::from(&config)).unwrap();
        if port == 43318 {
            let (_, cipher): (String, String) = observer
                .query_first("SHOW SESSION STATUS LIKE 'Ssl_cipher'")
                .unwrap()
                .unwrap();
            assert!(
                !cipher.is_empty(),
                "abort test must actually use verified TLS"
            );
        }
        if single {
            observer
                .query_drop("CREATE DATABASE IF NOT EXISTS rustable_qa")
                .unwrap();
            observer.query_drop("USE rustable_qa").unwrap();
            config.database = "rustable_qa".into();
        }
        observer
            .query_drop("DROP TABLE IF EXISTS cancel_abort_probe")
            .unwrap();
        observer
            .query_drop("CREATE TABLE cancel_abort_probe(id INT PRIMARY KEY)")
            .unwrap();
        let mut connection = Conn::new(OptsBuilder::from(&config)).unwrap();
        let id = connection.connection_id();
        connection.query_drop("START TRANSACTION").unwrap();
        connection
            .query_drop("INSERT INTO cancel_abort_probe VALUES(1)")
            .unwrap();
        let handle = connection.shutdown_handle().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        config.password = "deliberately-wrong-control-password".into();
        let worker = std::thread::spawn(move || {
            let outcome = with_cancel(&config, None, id, handle, &flag, || {
                connection.query_drop("SELECT SLEEP(30)")
            });
            drop(connection);
            outcome
        });
        let waiting_deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let waiting: Option<u8> = observer.exec_first("SELECT 1 FROM information_schema.PROCESSLIST WHERE ID=? AND INFO LIKE '%SLEEP(30)%'", (id,)).unwrap();
            if waiting.is_some() {
                break;
            }
            assert!(
                Instant::now() < waiting_deadline,
                "query must actually dispatch before cancel"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let start = Instant::now();
        cancel.store(true, Ordering::Release);
        let (result, error, aborted) = worker.join().unwrap();
        eprintln!(
            "port {port}: rejected control cancellation {:?}: {error:?}",
            start.elapsed()
        );
        assert!(start.elapsed() < Duration::from_millis(2500));
        assert!(result.is_err());
        assert!(aborted);
        assert!(error.unwrap().contains("nothing was replayed"));
        let count: Option<u64> = observer
            .query_first("SELECT COUNT(*) FROM cancel_abort_probe")
            .unwrap();
        assert_eq!(
            count,
            Some(0),
            "socket abort must discard uncommitted write, never replay it"
        );
        observer
            .query_drop("DROP TABLE cancel_abort_probe")
            .unwrap();
    }
}
