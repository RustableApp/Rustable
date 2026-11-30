//! D1 HTTP contract fixture backed by SQLite with Cloudflare's protected-table rule.
use super::*;
use std::io::{Read, Write};
fn query(db: &rusqlite::Connection, sql: &str) -> Result<Json, rusqlite::Error> {
    let mut statement = db.prepare(sql)?;
    let columns = statement
        .column_names()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    let count = columns.len();
    let mut cursor = statement.query([])?;
    let mut rows = vec![];
    while let Some(row) = cursor.next()? {
        let mut values = vec![];
        for index in 0..count {
            use rusqlite::types::ValueRef;
            values.push(match row.get_ref(index)? {
                ValueRef::Null => Json::Null,
                ValueRef::Integer(value) => json!(value),
                ValueRef::Real(value) => json!(value),
                ValueRef::Text(value) => json!(std::str::from_utf8(value).unwrap()),
                ValueRef::Blob(value) => json!(value),
            });
        }
        rows.push(values);
    }
    Ok(
        json!({"success":true,"errors":[],"result":[{"success":true,"results":{"columns":columns,"rows":rows},"meta":{"changes":0}}]}),
    )
}
fn read_request(socket: &mut std::net::TcpStream) -> (String, Json) {
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut header = vec![];
    let mut byte = [0];
    while !header.ends_with(b"\r\n\r\n") {
        assert!(header.len() < 65536);
        socket.read_exact(&mut byte).unwrap();
        header.push(byte[0]);
    }
    let header = String::from_utf8(header).unwrap();
    let length = header
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|n| n.trim().parse::<usize>().unwrap())
        })
        .unwrap();
    assert!(length < 65536);
    let mut body = vec![0; length];
    socket.read_exact(&mut body).unwrap();
    (header, serde_json::from_slice(&body).unwrap())
}
fn reply(socket: &mut std::net::TcpStream, status: u16, body: &Json) {
    let body = body.to_string();
    write!(socket,"HTTP/1.1 {status} Result\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
}
fn config(listener: &std::net::TcpListener) -> Config {
    let mut settings = crate::service_connection::Settings::new(Engine::CloudflareD1);
    settings.endpoint = format!("http://{}/client/v4", listener.local_addr().unwrap());
    settings.account_id = "account".into();
    settings.database = "database".into();
    settings.with_secret("fixture-d1-token".into())
}
#[test]
fn d1_successful_probe_open_and_first_browse_exclude_protected_storage() {
    probe_open_case(false);
    probe_open_case(true);
}
fn probe_open_case(with_user_tables: bool) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let cfg = config(&listener);
    let server = std::thread::spawn(move || {
        let mut db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE _cf_KV(key TEXT,value BLOB)")
            .unwrap();
        if with_user_tables {
            db.execute_batch("CREATE TABLE users(id INTEGER,label TEXT);CREATE TABLE _cfish(id INTEGER,label TEXT);CREATE TABLE xcf_users(id INTEGER);CREATE TABLE d1_migrations(id INTEGER);INSERT INTO _cfish VALUES(42,'visible user table');").unwrap();
        }
        db.authorizer(Some(
            |context: rusqlite::hooks::AuthContext<'_>| match context.action {
                rusqlite::hooks::AuthAction::Read { table_name, .. }
                    if d1::reserved(table_name) =>
                {
                    rusqlite::hooks::Authorization::Deny
                }
                _ => rusqlite::hooks::Authorization::Allow,
            },
        ))
        .unwrap();
        // Reproduce the old catalog-success / initial-browse failure, independently
        // of Rustable's corrected request. No Cloudflare credentials are involved.
        let legacy=query(&db,"SELECT name,type,sql FROM sqlite_schema WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name LIMIT 5001").unwrap();
        assert_eq!(legacy["result"][0]["results"]["rows"][0][0], "_cf_KV");
        assert!(query(&db, "SELECT * FROM \"_cf_KV\" LIMIT 501 OFFSET 0").is_err());
        let mut queries = vec![];
        for _ in 0..if with_user_tables { 5 } else { 2 } {
            let (mut socket, _) = listener.accept().unwrap();
            let (header, body) = read_request(&mut socket);
            assert!(
                header.starts_with("POST /client/v4/accounts/account/d1/database/database/raw ")
            );
            let entries = body
                .get("batch")
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_else(|| vec![body]);
            let mut results = vec![];
            let mut sqls = vec![];
            for entry in entries {
                assert_eq!(entry["params"], json!([]));
                let sql = entry["sql"].as_str().unwrap();
                sqls.push(sql.to_owned());
                results.push(query(&db, sql).unwrap()["result"][0].clone());
            }
            queries.push(sqls.join(";"));
            reply(&mut socket, 200, &json!({"success":true,"result":results}));
        }
        queries
    });
    let cancel = Arc::new(AtomicBool::new(false));
    crate::db::probe_service(cfg.clone(), &cancel).unwrap();
    let mut connection = None;
    let opened = crate::db::handle(&mut connection, Command::OpenService(cfg), &cancel).unwrap();
    let Payload::Connected { objects, .. } = opened else {
        panic!("expected connection")
    };
    if with_user_tables {
        assert_eq!(
            objects.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
            ["_cfish", "d1_migrations", "users", "xcf_users"]
        );
        let table = connection
            .as_mut()
            .unwrap()
            .browse(&Browse {
                table: objects[0].name.clone(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            table.grid.rows[0],
            [Value::Integer(42), Value::Text("visible user table".into())]
        );
        assert_eq!(table.columns[0].data_type, "INTEGER");
        assert_eq!(table.columns[1].data_type, "TEXT");
        assert!(table.columns.iter().all(|c| !c.generated));
        let warm = connection
            .as_mut()
            .unwrap()
            .browse(&Browse {
                table: objects[0].name.clone(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(warm.grid.rows, table.grid.rows);
    } else {
        assert!(objects.is_empty());
        assert_eq!(
            connection.as_mut().unwrap().transaction_state(),
            TransactionState::Idle
        );
    }
    let requests = server.join().unwrap();
    assert_eq!(
        requests.len(),
        if with_user_tables { 5 } else { 2 },
        "probe/open one exchange; exact cold browse two; exact warm browse one"
    );
    assert_eq!(requests[0], requests[1]);
    assert!(requests[0].contains("lower(substr(name,1,4)) <> '_cf_'"));
    if with_user_tables {
        assert!(requests[2].starts_with("PRAGMA table_xinfo"));
    }
}
#[test]
fn d1_http_failure_preserves_structured_code_and_redacts_token() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let cfg = config(&listener);
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let _ = read_request(&mut socket);
        reply(
            &mut socket,
            400,
            &json!({"success":false,"errors":[{"code":7500,"message":"access to _cf_KV.key is prohibited: SQLITE_AUTH fixture-d1-token"}]}),
        );
    });
    let mut driver = ServiceSqlDriver::open(cfg, Arc::new(AtomicBool::new(false))).unwrap();
    let error = driver.request("SELECT * FROM _cf_KV", true).unwrap_err();
    assert!(
        error.contains("Cloudflare D1 returned HTTP 400: 7500") && error.contains("SQLITE_AUTH"),
        "{error}"
    );
    assert!(!error.contains("fixture-d1-token"));
    assert!(error.contains("[redacted]"));
    assert_eq!(driver.transaction_state(), TransactionState::Idle);
    server.join().unwrap();
}
