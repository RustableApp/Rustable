//! Disposable index workflow and table identity race tests.
use super::*;
fn open() -> SqlServerDriver {
    SqlServerDriver::open(
        live_tests::config("localhost"),
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap()
}
fn create(table: &str, name: &str, unique: bool) -> Change {
    Change::CreateIndex {
        table: table.into(),
        name: name.into(),
        columns: vec![("label".into(), true)],
        unique,
    }
}
#[test]
#[ignore = "requires opted-in disposable SQL Server fixture"]
fn reviewed_indexes_create_drop_conflict_and_atomic_rollback() {
    let mut driver = open();
    let table = "[dbo].[rustable_index_edits]";
    driver.run("DROP TABLE IF EXISTS dbo.rustable_index_edits; CREATE TABLE dbo.rustable_index_edits(id INT PRIMARY KEY,label NVARCHAR(40)); INSERT INTO dbo.rustable_index_edits VALUES(1,N'same'),(2,N'same')").unwrap();
    driver.objects().unwrap();
    let plan = driver.plan(&[create(table, "label order", false)]).unwrap();
    driver.apply(&plan).unwrap();
    assert!(
        driver
            .load_details(table)
            .unwrap()
            .0
            .iter()
            .any(|index| index.name == "label order")
    );
    let drop = driver
        .plan(&[Change::DropIndex {
            table: table.into(),
            name: "label order".into(),
        }])
        .unwrap();
    driver.apply(&drop).unwrap();
    assert!(
        !driver
            .load_details(table)
            .unwrap()
            .0
            .iter()
            .any(|index| index.name == "label order")
    );
    let failed = driver
        .plan(&[
            create(table, "rollback_first", false),
            create(table, "duplicate_values", true),
        ])
        .unwrap();
    assert!(driver.apply(&failed).is_err());
    assert_eq!(driver.state, TransactionState::Idle);
    assert!(
        !driver
            .load_details(table)
            .unwrap()
            .0
            .iter()
            .any(|index| index.name == "rollback_first")
    );
    let pk = driver
        .load_details(table)
        .unwrap()
        .0
        .into_iter()
        .find(|index| index.origin == "pk")
        .unwrap();
    let protected = driver
        .plan(&[Change::DropIndex {
            table: table.into(),
            name: pk.name.clone(),
        }])
        .unwrap();
    assert!(driver.apply(&protected).is_err());
    assert!(
        driver
            .load_details(table)
            .unwrap()
            .0
            .iter()
            .any(|index| index.name == pk.name)
    );
    let stale = driver.plan(&[create(table, "stale", false)]).unwrap();
    driver
        .run("ALTER TABLE dbo.rustable_index_edits ADD note INT")
        .unwrap();
    assert!(driver.apply(&stale).is_err());
    assert!(
        !driver
            .load_details(table)
            .unwrap()
            .0
            .iter()
            .any(|index| index.name == "stale")
    );
    driver.run("DROP TABLE dbo.rustable_index_edits").unwrap();
}

#[test]
#[ignore = "requires opted-in disposable SQL Server fixture"]
fn reviewed_index_table_lock_protects_empty_and_populated_targets() {
    for populated in [false, true] {
        let mut driver = open();
        let table = "[dbo].[rustable_index_lock]";
        driver.run("DROP TABLE IF EXISTS dbo.rustable_index_lock; CREATE TABLE dbo.rustable_index_lock(id INT PRIMARY KEY,label NVARCHAR(40))").unwrap();
        if populated {
            driver
                .run("INSERT INTO dbo.rustable_index_lock VALUES(1,N'a')")
                .unwrap();
        }
        driver.objects().unwrap();
        let session = driver.run("SELECT @@SPID").unwrap()[0].rows[0][0].clone();
        let Value::Integer(session) = session else {
            panic!("missing server session")
        };
        let mut plan = driver.plan(&[create(table, "protected", false)]).unwrap();
        // This test-only pause opens the exact interval after the locks/signature
        // guard but before DDL; ordinary execution does not contain a WAITFOR.
        plan.statements[0].sql = format!("WAITFOR DELAY '00:00:01'; {}", plan.statements[0].sql);
        let writer = std::thread::spawn(move || driver.apply(&plan));
        let mut observer = open();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut locked = false;
        while std::time::Instant::now() < deadline {
            let grids=observer.run(&format!("SELECT COUNT(*) FROM sys.dm_tran_locks WHERE request_session_id={session} AND resource_type='OBJECT' AND resource_associated_entity_id=OBJECT_ID(N'dbo.rustable_index_lock') AND request_mode='S' AND request_status='GRANT'")).unwrap();
            if matches!(grids[0].rows[0][0], Value::Integer(n) if n>0) {
                locked = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let readable =
            observer.run("SET LOCK_TIMEOUT 100; SELECT COUNT(*) FROM dbo.rustable_index_lock");
        let dropped = observer.run("SET LOCK_TIMEOUT 100; DROP TABLE dbo.rustable_index_lock");
        let result = writer.join().unwrap();
        assert!(
            locked,
            "review did not retain an object shared lock; populated={populated}"
        );
        assert!(
            readable.is_ok(),
            "The identity guard unnecessarily blocked readers"
        );
        assert!(
            dropped.is_err(),
            "concurrent drop replaced the reviewed table"
        );
        assert!(result.is_ok(), "{result:?}");
        observer
            .run("SET LOCK_TIMEOUT -1; DROP TABLE dbo.rustable_index_lock")
            .unwrap();
    }
}

#[test]
#[ignore = "requires opted-in disposable SQL Server fixture"]
fn reviewed_indexes_cancel_rolls_back_prior_ddl_and_releases_locks() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut driver =
        SqlServerDriver::open(live_tests::config("localhost"), cancel.clone()).unwrap();
    let table = "[dbo].[rustable_index_cancel]";
    driver.run("DROP TABLE IF EXISTS dbo.rustable_index_cancel; CREATE TABLE dbo.rustable_index_cancel(id INT PRIMARY KEY,label NVARCHAR(40)); INSERT INTO dbo.rustable_index_cancel VALUES(1,N'a')").unwrap();
    driver.objects().unwrap();
    let Value::Integer(session) = driver.first("SELECT @@SPID").unwrap().rows[0][0] else {
        panic!("missing session")
    };
    let mut plan = driver
        .plan(&[
            create(table, "before_cancel", false),
            create(table, "after_cancel", false),
        ])
        .unwrap();
    // Test-only pause after actual transactional DDL, before the second statement.
    plan.statements[0]
        .sql
        .push_str(" WAITFOR DELAY '00:00:30';");
    let writer = std::thread::spawn(move || {
        let result = driver.apply(&plan);
        (driver, result)
    });
    let mut observer = open();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut waiting = false;
    while std::time::Instant::now() < deadline {
        let grid = observer.first(&format!("SELECT COUNT(*) FROM sys.dm_exec_requests WHERE session_id={session} AND wait_type='WAITFOR'")).unwrap();
        if matches!(grid.rows[0][0], Value::Integer(n) if n>0) {
            waiting = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let started = std::time::Instant::now();
    cancel.store(true, Ordering::Release);
    let (mut driver, result) = writer.join().unwrap();
    assert!(
        waiting,
        "Did not observe the test pause after the first DDL"
    );
    assert!(
        result.is_err(),
        "Cancelled index batch was reported successful"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "Cancellation exceeded recovery budget"
    );
    assert_eq!(driver.state, TransactionState::Idle);
    assert!(
        cancel.load(Ordering::Acquire),
        "Recovery cleared user cancellation"
    );
    cancel.store(false, Ordering::Release);
    let indexes = driver.load_details(table).unwrap().0;
    assert!(
        !indexes
            .iter()
            .any(|index| matches!(index.name.as_str(), "before_cancel" | "after_cancel"))
    );
    assert_eq!(
        driver
            .first("SELECT COUNT(*) FROM dbo.rustable_index_cancel")
            .unwrap()
            .rows[0][0],
        Value::Integer(1)
    );
    observer
        .run("SET LOCK_TIMEOUT 100; DROP TABLE dbo.rustable_index_cancel")
        .unwrap();
}
