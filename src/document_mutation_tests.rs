use super::*;
use crate::document_mutation::{Kind, Mutation, Outcome, Target};

fn creation(collection: &str, id: &str, json: &str) -> Mutation {
    Mutation {
        confirmed: true,
        kind: Kind::Create,
        target: Target {
            collection: collection.into(),
            id: id.into(),
            routing: None,
            mongo_id: None,
        },
        original: None,
        json: json.into(),
    }
}
fn replace(document: &Document, json: &str) -> Mutation {
    Mutation {
        confirmed: true,
        kind: Kind::Replace,
        target: document.target(),
        original: document.revision.clone(),
        json: json.into(),
    }
}
fn applied(outcome: Outcome) -> Target {
    match outcome {
        Outcome::Applied(target) => target,
        other => panic!("Expected acknowledged write: {other:?}"),
    }
}

#[test]
#[ignore = "requires disposable Elasticsearch and RUSTABLE_ELASTIC_QA=1"]
fn elastic_real_create_replace_conflict_delete_and_routing() {
    assert_eq!(std::env::var("RUSTABLE_ELASTIC_QA").as_deref(), Ok("1"));
    let mut session = Session::connect(
        Settings {
            endpoint: "http://127.0.0.1:49200".into(),
            username: "elastic".into(),
            authentication: Authentication::Password,
            ..Default::default()
        },
        Credentials {
            secret: "rustable-disposable-elastic-password".into(),
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let name = format!("rustable-write-{}", chrono::Utc::now().timestamp_millis());
    let mut create = creation(
        &name,
        "precise-document",
        r#"{"amount":1234567890.12345678901234567890123456789,"active":true,"empty":null}"#,
    );
    create.target.routing = Some("tenant/customer 1".into());
    let mut unconfirmed = create.clone();
    unconfirmed.confirmed = false;
    assert!(matches!(
        session.mutate(unconfirmed, &cancel),
        Outcome::Rejected(_)
    ));
    let target = applied(session.mutate(create.clone(), &cancel));
    assert!(matches!(
        session.mutate(create, &cancel),
        Outcome::Conflict(_)
    ));
    let old = session.reload(&target, &cancel).unwrap().unwrap();
    assert!(
        old.json
            .contains("1234567890.12345678901234567890123456789")
    );
    assert_eq!(old.target().routing, target.routing);
    let change = replace(
        &old,
        r#"{"amount":0.000000000000000000123456789,"active":false,"nested":{"label":"λ"}}"#,
    );
    applied(session.mutate(change.clone(), &cancel));
    assert!(matches!(
        session.mutate(change, &cancel),
        Outcome::Conflict(_)
    ));
    let current = session.reload(&target, &cancel).unwrap().unwrap();
    assert!(current.json.contains("0.000000000000000000123456789"));
    let stale_delete = Mutation {
        kind: Kind::Delete,
        ..replace(&old, "{}")
    };
    assert!(matches!(
        session.mutate(stale_delete, &cancel),
        Outcome::Conflict(_)
    ));
    let delete = Mutation {
        kind: Kind::Delete,
        ..replace(&current, "{}")
    };
    applied(session.mutate(delete, &cancel));
    assert!(session.reload(&target, &cancel).unwrap().is_none());
    eprintln!(
        "Elasticsearch actual routed create, duplicate-ID conflict, exact decimal replacement, stale replacement/delete conflict, direct readback and delete PASS"
    );
}

#[test]
#[ignore = "requires disposable MongoDB and RUSTABLE_MONGODB_QA=1"]
fn mongo_real_canonical_types_conditional_replace_delete() {
    assert_eq!(std::env::var("RUSTABLE_MONGODB_QA").as_deref(), Ok("1"));
    let mut session = Session::connect(
        Settings {
            engine: Engine::MongoDb,
            endpoint: "mongodb://127.0.0.1:47017/?tls=false&directConnection=true".into(),
            database: "rustable_document_fixture".into(),
            username: "rustable_fixture_admin".into(),
            auth_database: "admin".into(),
            authentication: Authentication::Password,
        },
        Credentials {
            secret: "rustable-test-only-admin".into(),
        },
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let id = mongodb::bson::oid::ObjectId::new().to_hex();
    let initial = format!(
        r#"{{"_id":{{"$oid":"{id}"}},"number":{{"$numberInt":"7"}},"decimal":{{"$numberDecimal":"123456789.1234567890123456789"}},"date":{{"$date":{{"$numberLong":"1700000000000"}}}},"empty":null,"nested":[{{"x":{{"$numberLong":"9007199254740993"}}}}]}}"#
    );
    let name = format!("write_fixture_{}", chrono::Utc::now().timestamp_millis());
    if let Session::MongoDb(mongo) = &session {
        mongo.runtime.block_on(async {
            mongo
                .database
                .create_collection(&name)
                .collation(
                    mongodb::options::Collation::builder()
                        .locale("en".to_owned())
                        .strength(mongodb::options::CollationStrength::Secondary)
                        .build(),
                )
                .await
                .unwrap();
        });
    }
    let create = creation(&name, &id, &initial);
    let target = applied(session.mutate(create.clone(), &cancel));
    assert!(matches!(
        session.mutate(create, &cancel),
        Outcome::Conflict(_)
    ));
    let old = session.reload(&target, &cancel).unwrap().unwrap();
    assert!(
        old.json.contains("$numberInt")
            && old.json.contains("$numberDecimal")
            && old.json.contains("9007199254740993")
    );
    let changed = initial.replace("\"$numberInt\":\"7\"", "\"$numberLong\":\"7\"");
    applied(session.mutate(replace(&old, &changed), &cancel));
    // Numeric equality alone considers int32(7) == int64(7); BSON type guards must reject this stale original.
    assert!(matches!(
        session.mutate(replace(&old, &initial), &cancel),
        Outcome::Conflict(_)
    ));
    let current = session.reload(&target, &cancel).unwrap().unwrap();
    let with_case = changed.replace("\"empty\":null", "\"empty\":\"Original\"");
    applied(session.mutate(replace(&current, &with_case), &cancel));
    let case_old = session.reload(&target, &cancel).unwrap().unwrap();
    applied(session.mutate(
        replace(&case_old, &with_case.replace("Original", "original")),
        &cancel,
    ));
    assert!(matches!(
        session.mutate(replace(&case_old, &with_case), &cancel),
        Outcome::Conflict(_)
    ));
    let current = session.reload(&target, &cancel).unwrap().unwrap();
    let wrong_id = changed.replace(&id, &mongodb::bson::oid::ObjectId::new().to_hex());
    assert!(matches!(
        session.mutate(replace(&current, &wrong_id), &cancel),
        Outcome::Rejected(_)
    ));
    assert!(matches!(
        session.mutate(
            Mutation {
                kind: Kind::Delete,
                ..replace(&old, "{}")
            },
            &cancel
        ),
        Outcome::Conflict(_)
    ));
    applied(session.mutate(
        Mutation {
            kind: Kind::Delete,
            ..replace(&current, "{}")
        },
        &cancel,
    ));
    assert!(session.reload(&target, &cancel).unwrap().is_none());
    eprintln!(
        "MongoDB canonical ObjectId/int32/int64/decimal/date/null, numeric-type concurrency conflict, immutable ID, duplicate create, conditional delete PASS"
    );
}

#[test]
fn elastic_lost_ack_is_unknown_and_never_replayed() {
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        assert!(first.starts_with("PUT /fixture/_create/id HTTP/1.1"));
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse::<usize>().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            r#"{"exact":18446744073709551616123456789}"#
        );
        drop(reader); // server accepted full write; acknowledgement is lost
        listener.set_nonblocking(true).unwrap();
        let until = std::time::Instant::now() + Duration::from_millis(250);
        while std::time::Instant::now() < until {
            match listener.accept() {
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                other => panic!("Write replayed: {other:?}"),
            }
        }
    });
    let mut session = Session::connect(
        Settings {
            endpoint,
            ..Default::default()
        },
        Credentials::default(),
    )
    .unwrap();
    let change = creation(
        "fixture",
        "id",
        r#"{"exact":18446744073709551616123456789}"#,
    );
    assert!(matches!(
        session.mutate(change, &AtomicBool::new(false)),
        Outcome::Unknown(_)
    ));
    server.join().unwrap();
}
#[test]
fn cancelled_or_unconfirmed_mutations_do_not_dispatch() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut session = Session::connect(
        Settings {
            endpoint: format!("http://{}", listener.local_addr().unwrap()),
            ..Default::default()
        },
        Credentials::default(),
    )
    .unwrap();
    let mut change = creation("fixture", "id", "{}");
    assert!(matches!(
        session.mutate(change.clone(), &AtomicBool::new(true)),
        Outcome::Rejected(_)
    ));
    change.confirmed = false;
    assert!(matches!(
        session.mutate(change, &AtomicBool::new(false)),
        Outcome::Rejected(_)
    ));
    listener.set_nonblocking(true).unwrap();
    assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
}

#[test]
fn mongo_unacknowledged_write_concern_rejected_without_waiting_for_server() {
    let mut session = Session::connect(
        Settings {
            engine: Engine::MongoDb,
            endpoint: "mongodb://127.0.0.1:1/?w=0&directConnection=true".into(),
            database: "fixture".into(),
            ..Default::default()
        },
        Credentials::default(),
    )
    .unwrap();
    let change = creation("fixture", "id", r#"{"_id":"id","value":1}"#);
    let start = std::time::Instant::now();
    let result = session.mutate(change, &AtomicBool::new(false));
    assert!(
        matches!(result,Outcome::Rejected(ref message) if message.contains("w=0")),
        "{result:?}"
    );
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn uncertain_mongo_creation_reconciles_exact_submitted_id_without_replaying() {
    let mut target = creation("fixture", "initial", "{}").target;
    resolve_mongo_target(
        &mut target,
        r#"{"_id":{"$numberLong":"9007199254740993"},"value":1}"#,
    )
    .unwrap();
    assert_eq!(
        target.mongo_id.as_deref(),
        Some(r#"{"$numberLong":"9007199254740993"}"#)
    );
    assert!(target.id.contains("9007199254740993"));
}

#[test]
fn elastic_apply_uses_one_exchange_with_delayed_acknowledgements() {
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for index in 0..3 {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            assert!(first.starts_with("PUT /fixture/_create/id"));
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            std::thread::sleep(Duration::from_millis(40));
            let body = format!(r#"{{"_index":"fixture","_id":"id{index}","result":"created"}}"#);
            write!(reader.get_mut(),"HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    let mut session = Session::connect(
        Settings {
            endpoint,
            ..Default::default()
        },
        Credentials::default(),
    )
    .unwrap();
    for index in 0..3 {
        let start = std::time::Instant::now();
        applied(session.mutate(
            creation("fixture", &format!("id{index}"), "{}"),
            &AtomicBool::new(false),
        ));
        eprintln!(
            "Elasticsearch Apply {}: {:.3}ms, exactly one command and40ms response delay",
            if index == 0 { "cold" } else { "warm" },
            start.elapsed().as_secs_f64() * 1000.0
        );
    }
    server.join().unwrap();
}

#[test]
fn reconnect_discards_entire_mongo_runtime_and_stalled_owned_task() {
    let session = Session::connect(
        Settings {
            engine: Engine::MongoDb,
            endpoint: "mongodb://127.0.0.1:1/?directConnection=true".into(),
            database: "fixture".into(),
            ..Default::default()
        },
        Credentials::default(),
    )
    .unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    struct Released(std::sync::mpsc::Sender<()>);
    impl Drop for Released {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let cancel = AtomicBool::new(false);
    if let Session::MongoDb(mongo) = &session {
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                cancel.store(true, Ordering::Relaxed);
            });
            let result: Result<()> = mongo.run(&cancel, move |_| async move {
                let _released = Released(sender);
                std::future::pending().await
            });
            assert!(result.unwrap_err().cancelled);
        });
        assert!(
            mongo.active.load(Ordering::Acquire),
            "Driver task remains owned while cancellation returns"
        );
    }
    let started = std::time::Instant::now();
    drop(session); // reconnect drops this entire isolated runtime/client, never reusing it
    receiver
        .recv_timeout(Duration::from_secs(1))
        .expect("stalled async task released with runtime");
    assert!(started.elapsed() < Duration::from_secs(1));
}
