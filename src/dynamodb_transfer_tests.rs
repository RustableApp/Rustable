use super::*;
use base64::Engine as _;
use std::{
    net::TcpListener,
    time::{Duration, Instant},
};
fn table() -> Table {
    Table {
        name: "transfer_items".into(),
        id: "qa-table-identity".into(),
        status: "ACTIVE".into(),
        keys: vec![Key {
            name: "pk".into(),
            data_type: "N".into(),
            partition: true,
        }],
        ..Default::default()
    }
}
fn source(count: usize) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    for n in 0..count {
        writeln!(file,"{}",json!({"pk":{"N":n.to_string()},"exact":{"N":"12345678901234567890123456789012345678"},"binary":{"B":"AAEC"},"nested":{"M":{"N":{"N":"1.0"}}}})).unwrap();
    }
    file
}
fn staged(count: usize) -> Snapshot {
    let source = source(count);
    stage(
        source.path(),
        table(),
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
    .unwrap()
}
fn metadata() -> Value {
    json!({"Table":{"TableName":"transfer_items","TableId":"qa-table-identity","TableStatus":"ACTIVE","KeySchema":[{"AttributeName":"pk","KeyType":"HASH"}],"AttributeDefinitions":[{"AttributeName":"pk","AttributeType":"N"}]}})
}
fn session(endpoint: String) -> Session {
    Session::connect(
        crate::aws_connection::Settings {
            endpoint,
            ..Default::default()
        },
        crate::aws_connection::Credentials {
            access_key_id: "RUSTABLELOCALONLY".into(),
            secret_access_key: "fixture-only-secret".into(),
            session_token: String::new(),
        },
    )
    .unwrap()
}
/// The real HTTP/signing stack talks to this isolated bounded protocol fixture.
fn protocol(
    responses: Vec<(u16, Value)>,
    delay: Duration,
) -> (String, std::thread::JoinHandle<Vec<(String, Value)>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let mut requests = vec![];
        for (status, response) in responses {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut target = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                let low = line.to_ascii_lowercase();
                if low.starts_with("content-length:") {
                    length = line
                        .split(':')
                        .nth(1)
                        .unwrap()
                        .trim()
                        .parse::<usize>()
                        .unwrap();
                }
                if low.starts_with("x-amz-target:") {
                    target = line.split(':').nth(1).unwrap().trim().into();
                }
            }
            assert!(length < 5 * 1024 * 1024);
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            requests.push((target, serde_json::from_slice(&body).unwrap()));
            std::thread::sleep(delay);
            if status != 0 {
                let body = response.to_string();
                write!(socket,"HTTP/1.1 {status} Fixture\r\nContent-Type: application/x-amz-json-1.0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
            }
        }
        requests
    });
    (format!("http://{address}"), handle)
}
#[test]
fn immutable_staging_batches_and_exact_types() {
    let mut source = source(205);
    let mut snapshot = stage(
        source.path(),
        table(),
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
    .unwrap();
    assert_eq!(snapshot.preview.rows, 205);
    assert_eq!(snapshot.preview.batches, 3);
    assert_eq!(snapshot.preview.keys.len(), 20);
    source.as_file_mut().set_len(0).unwrap();
    source.write_all(b"changed source").unwrap();
    let mut reader = BufReader::new(snapshot.file.as_file_mut());
    let mut counts = vec![];
    while let Some(text) = line(&mut reader, BATCH_LIMIT + LINE_LIMIT).unwrap() {
        let batch: Batch = serde_json::from_str(&text).unwrap();
        counts.push(batch.count);
        for action in batch.request["TransactItems"].as_array().unwrap() {
            assert_eq!(
                action["Put"]["ConditionExpression"],
                "attribute_not_exists(#pk)"
            );
            assert_eq!(
                action["Put"]["Item"]["exact"]["N"],
                "12345678901234567890123456789012345678"
            );
        }
    }
    assert_eq!(counts, vec![100, 100, 5]);
}
#[test]
fn canonical_duplicate_keys_and_large_binary_are_validated() {
    let mut source = tempfile::NamedTempFile::new().unwrap();
    writeln!(
        source,
        "{}\n{}",
        json!({"pk":{"N":"1.00"}}),
        json!({"pk":{"N":"10e-1"}})
    )
    .unwrap();
    assert!(
        stage(
            source.path(),
            table(),
            &AtomicBool::new(false),
            &AtomicU64::new(0)
        )
        .err()
        .unwrap()
        .message
        .contains("Duplicate")
    );
    let binary = base64::engine::general_purpose::STANDARD.encode(vec![0_u8; 390 * 1024]);
    let mut source = tempfile::NamedTempFile::new().unwrap();
    writeln!(source, "{}", json!({"pk":{"N":"1"},"payload":{"B":binary}})).unwrap();
    let snapshot = stage(
        source.path(),
        table(),
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
    .unwrap();
    assert_eq!(snapshot.preview.rows, 1);
    assert!(snapshot.preview.bytes > 512 * 1024);
    assert!(equivalent(
        &json!({"N":{"M":{"NS":{"N":"1.0"}}},"set":{"NS":["1.0","2"]}}),
        &json!({"N":{"M":{"NS":{"N":"1"}}},"set":{"NS":["2.0","1"]}})
    ));
}
#[test]
fn import_latency_is_one_preflight_plus_bounded_transaction_batches() {
    let mut snapshot = staged(205);
    let (endpoint, server) = protocol(
        vec![
            (200, metadata()),
            (200, json!({})),
            (200, json!({})),
            (200, json!({})),
        ],
        Duration::from_millis(40),
    );
    let session = session(endpoint);
    let start = Instant::now();
    let report = session.import(
        &mut snapshot,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        || {},
    );
    let elapsed = start.elapsed();
    assert_eq!(report.acknowledged, 205);
    assert!(!report.unknown);
    assert_eq!(report.batches, 3);
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests[0].0.ends_with("DescribeTable"));
    assert!(
        requests[1..]
            .iter()
            .all(|request| request.0.ends_with("TransactWriteItems"))
    );
    assert!(elapsed >= Duration::from_millis(160));
    let retained = session.import(
        &mut snapshot,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        || {},
    );
    assert_eq!(retained.acknowledged, 205); // no replay/network after applying snapshot
    eprintln!(
        "Dynamo import205 rows:4 actualHTTP exchanges with40ms response delay, elapsed={elapsed:?}"
    );
}
#[test]
fn cancelled_rejected_and_unknown_imports_preserve_batch_progress() {
    let mut snapshot = staged(101);
    let (endpoint, server) = protocol(
        vec![
            (200, metadata()),
            (200, json!({})),
            (400, json!({"__type":"TransactionCanceledException"})),
        ],
        Duration::ZERO,
    );
    let report = session(endpoint).import(
        &mut snapshot,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        || {},
    );
    assert_eq!(report.acknowledged, 100);
    assert_eq!(report.failed_range, Some((101, 101)));
    assert!(!report.unknown);
    assert_eq!(server.join().unwrap().len(), 3);
    let mut snapshot = staged(101);
    let (endpoint, server) = protocol(vec![(200, metadata()), (200, json!({}))], Duration::ZERO);
    let cancel = AtomicBool::new(false);
    let report = session(endpoint).import(&mut snapshot, &cancel, &AtomicU64::new(0), || {
        cancel.store(true, Ordering::Relaxed)
    });
    assert_eq!(report.acknowledged, 100);
    assert!(!report.unknown);
    assert_eq!(server.join().unwrap().len(), 2);
    let mut snapshot = staged(1);
    let (endpoint, server) = protocol(vec![(200, metadata()), (0, json!({}))], Duration::ZERO);
    let report = session(endpoint).import(
        &mut snapshot,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        || {},
    );
    assert!(report.unknown);
    assert_eq!(report.failed_range, Some((1, 1)));
    assert_eq!(server.join().unwrap().len(), 2);
}
#[test]
fn table_replacement_fails_before_any_import_write() {
    let mut snapshot = staged(1);
    let mut changed = metadata();
    changed["Table"]["TableId"] = json!("replacement");
    let (endpoint, server) = protocol(vec![(200, changed)], Duration::ZERO);
    let report = session(endpoint).import(
        &mut snapshot,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        || {},
    );
    assert_eq!(report.acknowledged, 0);
    assert!(!report.unknown);
    assert!(report.message.contains("identity"));
    assert_eq!(server.join().unwrap().len(), 1);
}
#[test]
fn custom_timestamp_mode_requires_consent_and_never_replaces_uuid_checks() {
    let mut weak = table();
    weak.id.clear();
    weak.creation_time = Some("179000000025e-2".into());
    weak.custom_identity_allowed = true;
    let source = source(1);
    let mut unaccepted = weak.clone();
    unaccepted.custom_identity_allowed = false;
    assert!(
        stage(
            source.path(),
            unaccepted,
            &AtomicBool::new(false),
            &AtomicU64::new(0)
        )
        .is_err()
    );
    let mut description = metadata();
    description["Table"]
        .as_object_mut()
        .unwrap()
        .remove("TableId");
    description["Table"]["CreationDateTime"] = json!(1790000000.25);
    let mut snapshot = stage(
        source.path(),
        weak.clone(),
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
    .unwrap();
    let (endpoint, server) = protocol(vec![(200, description.clone())], Duration::ZERO);
    let mut aws_session = session(endpoint);
    aws_session.custom_endpoint = false;
    let report = aws_session.import(
        &mut snapshot,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        || {},
    );
    assert_eq!(report.acknowledged, 0);
    assert!(!report.unknown);
    assert_eq!(server.join().unwrap().len(), 1);
    let mut snapshot = staged(1);
    let (endpoint, server) = protocol(vec![(200, description.clone())], Duration::ZERO);
    let report = session(endpoint).import(
        &mut snapshot,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        || {},
    );
    assert_eq!(report.acknowledged, 0);
    assert_eq!(server.join().unwrap().len(), 1);
    description["Table"]["CreationDateTime"] = json!(1790000001.0);
    let mut snapshot = stage(
        source.path(),
        weak,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
    .unwrap();
    let (endpoint, server) = protocol(vec![(200, description)], Duration::ZERO);
    let report = session(endpoint).import(
        &mut snapshot,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        || {},
    );
    assert_eq!(report.acknowledged, 0);
    assert!(report.message.contains("identity"));
    assert_eq!(server.join().unwrap().len(), 1);
}
#[test]
fn export_follows_empty_pages_and_preserves_destination_on_failure() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("items.jsonl");
    std::fs::write(&path, "old").unwrap();
    let (endpoint, server) = protocol(
        vec![
            (
                200,
                json!({"Items":[],"Count":0,"ScannedCount":1,"LastEvaluatedKey":{"pk":{"N":"1"}}}),
            ),
            (
                200,
                json!({"Items":[{"pk":{"N":"2"},"exact":{"N":"12345678901234567890123456789012345678"}}],"Count":1,"ScannedCount":1}),
            ),
        ],
        Duration::ZERO,
    );
    let request = Request {
        table: "transfer_items".into(),
        index: None,
        mode: super::super::Mode::Scan,
        parameters: "{}".into(),
        limit: 500,
        cursor: None,
    };
    let report = session(endpoint)
        .export(
            request.clone(),
            &path,
            &AtomicBool::new(false),
            &AtomicU64::new(0),
            || {},
        )
        .unwrap();
    assert_eq!(report.rows, 1);
    assert_eq!(report.pages, 2);
    assert_eq!(server.join().unwrap().len(), 2);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("12345678901234567890123456789012345678"));
    let (endpoint, server) = protocol(
        vec![(500, json!({"__type":"InternalServerError"}))],
        Duration::ZERO,
    );
    assert!(
        session(endpoint)
            .export(
                request,
                &path,
                &AtomicBool::new(false),
                &AtomicU64::new(0),
                || {}
            )
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    assert_eq!(server.join().unwrap().len(), 1);
}
#[test]
#[ignore = "requires isolated DynamoDB Local and RUSTABLE_DYNAMO_QA=1"]
fn disposable_typed_file_roundtrip_and_conditional_import_conflict() {
    assert_eq!(std::env::var("RUSTABLE_DYNAMO_QA").as_deref(), Ok("1"));
    let session = session("http://127.0.0.1:48000".into());
    let cancel = AtomicBool::new(false);
    let progress = AtomicU64::new(0);
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let name = format!("rustable_transfer_{suffix}");
    let target = format!("rustable_transfer_copy_{suffix}");
    let create = |name: &str| {
        let plan = super::super::management::prepare(
            &super::super::management::Change::Create {
                table: name.into(),
                keys: table().keys,
                capacity: super::super::management::Capacity::OnDemand,
                protection: false,
                local_indexes: vec![],
            },
            None,
        )
        .unwrap();
        match session.manage(&plan, &cancel) {
            super::super::management::Outcome::Applied(_) => (),
            super::super::management::Outcome::Rejected(error)
            | super::super::management::Outcome::Unknown(error) => panic!("{}", error.message),
        }
        session.describe(name, &cancel).unwrap()
    };
    let original = create(&name);
    assert!(original.id.is_empty());
    assert!(
        original.custom_identity_allowed && original.creation_time.is_some(),
        "Local must provide a genuine creation timestamp for explicit custom-endpoint identity mode"
    );
    let source = source(1005);
    let mut snapshot = stage(source.path(), original.clone(), &cancel, &progress).unwrap();
    assert_eq!(snapshot.preview.batches, 11);
    let report = session.import(&mut snapshot, &cancel, &progress, || {});
    assert_eq!(report.acknowledged, 1005, "{report:?}");
    assert!(!report.unknown);
    let mut duplicate = stage(source.path(), original.clone(), &cancel, &progress).unwrap();
    let conflict = session.import(&mut duplicate, &cancel, &progress, || {});
    assert_eq!(conflict.acknowledged, 0);
    assert_eq!(conflict.failed_range, Some((1, 100)));
    assert!(!conflict.unknown);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("roundtrip.jsonl");
    let export = session
        .export(
            Request {
                table: name.clone(),
                index: None,
                mode: super::super::Mode::Scan,
                parameters: "{}".into(),
                limit: 500,
                cursor: None,
            },
            &path,
            &cancel,
            &progress,
            || {},
        )
        .unwrap();
    assert_eq!(export.rows, 1005);
    assert!(export.pages >= 3);
    let mut reader = BufReader::new(File::open(&path).unwrap());
    let mut count = 0;
    while let Some(text) = line(&mut reader, LINE_LIMIT).unwrap() {
        let item = mutation::parse_import(text.trim()).unwrap();
        assert_eq!(item["exact"]["N"], "12345678901234567890123456789012345678");
        assert_eq!(item["binary"]["B"], "AAEC");
        count += 1;
    }
    assert_eq!(count, 1005);
    let copied = create(&target);
    let mut snapshot = stage(&path, copied.clone(), &cancel, &progress).unwrap();
    let report = session.import(&mut snapshot, &cancel, &progress, || {});
    assert_eq!(report.acknowledged, 1005, "{report:?}");
    let one = self::source(1);
    let mut stale = stage(one.path(), original.clone(), &cancel, &progress).unwrap();
    let deletion = super::super::management::prepare(
        &super::super::management::Change::DeleteTable {
            table: name.clone(),
        },
        Some(&original),
    )
    .unwrap();
    assert!(matches!(
        session.manage(&deletion, &cancel),
        super::super::management::Outcome::Applied(_)
    ));
    let replacement = create(&name);
    assert_ne!(replacement.creation_time, original.creation_time);
    let refused = session.import(&mut stale, &cancel, &progress, || {});
    assert_eq!(refused.acknowledged, 0);
    assert!(refused.message.contains("identity"));
    for table in [replacement, copied] {
        let plan = super::super::management::prepare(
            &super::super::management::Change::DeleteTable {
                table: table.name.clone(),
            },
            Some(&table),
        )
        .unwrap();
        assert!(matches!(
            session.manage(&plan, &cancel),
            super::super::management::Outcome::Applied(_)
        ));
    }
}

#[test]
fn aws_endpoint_families_never_enable_timestamp_mode() {
    for endpoint in [
        "https://dynamodb.us-east-1.amazonaws.com",
        "https://dynamodb.us-east-1.api.aws",
        "https://123456789012.ddb.us-east-1.api.aws.",
        "https://dynamodb.cn-north-1.amazonaws.com.cn",
    ] {
        assert!(!session(endpoint.into()).custom_endpoint, "{endpoint}");
    }
    assert!(session("http://127.0.0.1:48000".into()).custom_endpoint);
}

#[test]
fn sparse_index_keys_are_validated_before_any_write() {
    let mut schema = table();
    schema.indexes.push(super::super::Index {
        name: "by_status".into(),
        global: true,
        keys: vec![Key {
            name: "status".into(),
            data_type: "S".into(),
            partition: true,
        }],
        ..Default::default()
    });
    assert!(validate_index_keys(&json!({"pk":{"N":"1"}}), &schema).is_ok());
    assert!(validate_index_keys(&json!({"status":{"S":"ready"}}), &schema).is_ok());
    assert!(validate_index_keys(&json!({"status":{"S":""}}), &schema).is_err());
    assert!(validate_index_keys(&json!({"status":{"NULL":true}}), &schema).is_err());
    assert!(validate_index_keys(&json!({"status":{"N":"1"}}), &schema).is_err());
    assert!(!same_index_keys(&table(), &schema));
    assert!(same_index_keys(&schema, &schema));
}
