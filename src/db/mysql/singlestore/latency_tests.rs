//! Counts actual COM_QUERY commands, delaying one request/response per command.
use super::*;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;
fn proxy() -> (u16, Arc<AtomicUsize>, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let commands = Arc::new(AtomicUsize::new(0));
    let counter = commands.clone();
    let task = std::thread::spawn(move || {
        let (downstream, _) = listener.accept().unwrap();
        let upstream = TcpStream::connect(("127.0.0.1", 43321)).unwrap();
        upstream.set_nodelay(true).unwrap();
        downstream.set_nodelay(true).unwrap();
        fn forward(
            mut source: TcpStream,
            mut target: TcpStream,
            counter: Option<Arc<AtomicUsize>>,
        ) {
            source
                .set_read_timeout(Some(Duration::from_secs(15)))
                .unwrap();
            target
                .set_write_timeout(Some(Duration::from_secs(15)))
                .unwrap();
            let mut header = [0; 4];
            while source.read_exact(&mut header).is_ok() {
                let size = usize::from(header[0])
                    | (usize::from(header[1]) << 8)
                    | (usize::from(header[2]) << 16);
                // This probe only sends tiny SELECTs/auth; fail rather than
                // allocating arbitrary protocol lengths in a fixture proxy.
                assert!(size <= 1024 * 1024);
                let mut payload = vec![0; size];
                if source.read_exact(&mut payload).is_err() {
                    break;
                }
                let delay = if let Some(counter) = &counter {
                    let query = header[3] == 0 && payload.first() == Some(&3);
                    if query {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                    query
                } else {
                    // First server packet of a command response only. Later
                    // columns/rows/multiple results must not add artificial RTTs.
                    header[3] == 1
                };
                if delay {
                    std::thread::sleep(Duration::from_millis(15));
                }
                if target
                    .write_all(&header)
                    .and_then(|()| target.write_all(&payload))
                    .is_err()
                {
                    break;
                }
            }
            let _ = source.shutdown(Shutdown::Both);
            let _ = target.shutdown(Shutdown::Both);
        }
        let up = upstream.try_clone().unwrap();
        let down = downstream.try_clone().unwrap();
        let request = std::thread::spawn(move || forward(down, up, Some(counter)));
        forward(upstream, downstream, None);
        request.join().unwrap();
    });
    (port, commands, task)
}
#[test]
#[ignore = "requires SingleStore43321, RUSTABLE_SINGLESTORE_QA=1; run serially without other workloads"]
fn first_script_mode_bootstrap_has_one_initial_exchange() {
    assert_eq!(std::env::var("RUSTABLE_SINGLESTORE_QA").as_deref(), Ok("1"));
    let mut cold = Vec::new();
    let mut warm = Vec::new();
    for i in 0..9 {
        let (port, commands, proxy) = proxy();
        let config = MysqlConfig {
            host: "127.0.0.1".into(),
            port,
            user: "root".into(),
            password: "rustable-singlestore-test-only".into(),
            database: String::new(),
            tls: false,
            read_timeout: Duration::from_secs(10),
            ..Default::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        // TCP/authentication/SET NAMES complete before either clock starts.
        let mut driver = open(&config, cancel.clone()).unwrap();
        commands.store(0, Ordering::SeqCst);
        let start = std::time::Instant::now();
        let first = driver.execute("SELECT 42 AS answer", true, &cancel);
        let cold_ms = start.elapsed().as_secs_f64() * 1000.;
        assert!(first.error.is_none(), "{:?}", first.error);
        assert_eq!(
            commands.load(Ordering::SeqCst),
            2,
            "mode bootstrap plus editor COM_QUERY"
        );
        commands.store(0, Ordering::SeqCst);
        let start = std::time::Instant::now();
        let known = driver.execute("SELECT 42 AS answer", true, &cancel);
        let warm_ms = start.elapsed().as_secs_f64() * 1000.;
        assert!(known.error.is_none(), "{:?}", known.error);
        assert_eq!(
            commands.load(Ordering::SeqCst),
            1,
            "known mode must not add refresh/ping"
        );
        assert_eq!(first.grids[0].columns, known.grids[0].columns);
        assert_eq!(first.grids[0].rows, known.grids[0].rows);
        assert_eq!(first.grids[0].rows, vec![vec![Value::Integer(42)]]);
        if i == 0 {
            eprintln!(
                "SingleStore first use30msRTT: unknownmode={cold_ms:.1}ms knownmode={warm_ms:.1}ms"
            );
        }
        if i >= 2 {
            cold.push(cold_ms);
            warm.push(warm_ms);
        }
        drop(driver);
        proxy.join().unwrap();
    }
    cold.sort_by(f64::total_cmp);
    warm.sort_by(f64::total_cmp);
    eprintln!(
        "SingleStore30msRTT7pairs2warmups: first-script p50={:.1}ms p95={:.1}ms; known-mode p50={:.1}ms p95={:.1}ms; actual COM_QUERY counts2vs1",
        cold[3], cold[6], warm[3], warm[6]
    );
    assert!(
        cold[3] < warm[3] + 55.,
        "more than one initial setup exchange or excessive local overhead"
    );
}
