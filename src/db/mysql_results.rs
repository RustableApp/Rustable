//! Bounded retained results from MySQL text/prepared query streams.
//! The transport still drains unretained rows to keep the connection synchronized;
//! cancellation and socket deadlines belong to the owning driver.
use super::{BYTE_LIMIT, Grid, ScriptResult, Value};
use ::mysql::{QueryResult, Value as Wire, prelude::Protocol};
use std::{sync::Arc, time::Instant};

impl<T: Protocol> From<QueryResult<'_, '_, '_, T>> for ScriptResult {
    fn from(results: QueryResult<'_, '_, '_, T>) -> Self {
        collect(results, BYTE_LIMIT, usize::MAX)
    }
}

fn collect<T: Protocol>(
    results: QueryResult<'_, '_, '_, T>,
    budget: usize,
    row_limit: usize,
) -> ScriptResult {
    collect_budget(results, &mut { budget }, row_limit, 128).0
}

pub(super) fn collect_budget<T: Protocol>(
    results: QueryResult<'_, '_, '_, T>,
    budget: &mut usize,
    row_limit: usize,
    set_limit: usize,
) -> (ScriptResult, bool) {
    collect_budget_since(results, budget, row_limit, set_limit, Instant::now())
}

// Start before query_iter/exec_iter: those calls already wait for the server's
// first response. Later result sets include the wait in results.iter().
pub(super) fn collect_budget_since<T: Protocol>(
    results: QueryResult<'_, '_, '_, T>,
    budget: &mut usize,
    row_limit: usize,
    set_limit: usize,
    started: Instant,
) -> (ScriptResult, bool) {
    collect_inner(results, budget, row_limit, set_limit, started, false)
}

/// A safe batch contains START, exactly one read, and ROLLBACK. Transaction OK
/// packets are drained and checked but never exposed or charged to the grid budget.
pub(super) fn collect_safe_since<T: Protocol>(
    results: QueryResult<'_, '_, '_, T>,
    budget: &mut usize,
    row_limit: usize,
    started: Instant,
) -> (ScriptResult, bool) {
    collect_inner(results, budget, row_limit, 1, started, true)
}

fn collect_inner<T: Protocol>(
    mut results: QueryResult<'_, '_, '_, T>,
    budget: &mut usize,
    row_limit: usize,
    set_limit: usize,
    started: Instant,
    wrapped: bool,
) -> (ScriptResult, bool) {
    let mut sets = 0;
    let mut set_started = started;
    let mut report = ScriptResult::default();
    let mut remaining = *budget;
    let mut disconnected = false;
    while let Some(mut set) = results.iter() {
        let index = sets;
        sets += 1;
        if wrapped && index != 1 {
            if index > 2 || !set.columns().as_ref().is_empty() {
                report
                    .error
                    .get_or_insert_with(|| "Unexpected result in Safe mode transaction".into());
            }
            for row in set.by_ref() {
                if let Err(error) = row {
                    disconnected |= error.is_connectivity_error();
                    report.error = Some(super::mysql::error_message(&error));
                }
            }
            continue;
        }
        // Include structural overhead: a script of empty result sets must also
        // have a bound. Do not misrepresent omitted results as a successful run.
        if report.grids.len() >= set_limit {
            report.error.get_or_insert_with(|| {
                format!("Only the first {set_limit} result sets are retained for this statement.")
            });
            for row in set.by_ref() {
                if let Err(error) = row {
                    disconnected |= error.is_connectivity_error();
                    report.error = Some(super::mysql::error_message(&error));
                }
            }
            continue;
        }
        let columns = set.columns().as_ref().to_vec();
        let mut grid = Grid {
            columns: columns.iter().map(|c| c.name_str().into_owned()).collect(),
            affected: usize::try_from(set.affected_rows()).unwrap_or(usize::MAX),
            ..Default::default()
        };
        let complete = row_limit == usize::MAX;
        let mut header_bytes =
            grid.columns
                .iter()
                .fold(std::mem::size_of::<Grid>(), |sum, name| {
                    sum.saturating_add(std::mem::size_of::<String>())
                        .saturating_add(name.len())
                });
        if complete {
            header_bytes = columns.iter().fold(header_bytes, |sum, c| {
                sum.saturating_add(std::mem::size_of::<Option<super::ColumnOrigin>>())
                    .saturating_add(
                        c.schema_ref().len() + c.org_table_ref().len() + c.org_name_ref().len(),
                    )
            });
        }
        if header_bytes > remaining {
            report.error.get_or_insert_with(|| {
                "Result headers exceed the retained-result memory limit.".into()
            });
            for row in set.by_ref() {
                if let Err(error) = row {
                    disconnected |= error.is_connectivity_error();
                    report.error = Some(super::mysql::error_message(&error));
                }
            }
            continue;
        }
        remaining -= header_bytes;
        let mut collector = super::result_store::Collector::new(remaining);
        let mut stream = if complete {
            collector.start_stream(&mut grid);
            Default::default()
        } else {
            super::progressive::Stream::new(&mut grid)
        };
        let mut decoding_failed = false;
        for row in set.by_ref() {
            let row = match row {
                Ok(row) => row,
                Err(error) => {
                    disconnected |= error.is_connectivity_error();
                    report.error = Some(super::mysql::error_message(&error));
                    break;
                }
            };
            if grid.truncated || decoding_failed {
                continue;
            }
            let row_bytes = (0..row.len()).fold(std::mem::size_of::<Vec<Value>>(), |sum, i| {
                sum.saturating_add(std::mem::size_of::<Value>())
                    .saturating_add(match row.as_ref(i) {
                        Some(Wire::Bytes(bytes)) => bytes.len(),
                        // Numeric/temporal wire values may become owned display strings.
                        _ => 32,
                    })
            });
            if complete && row_bytes > super::result_store::MAX_ROW_BYTES {
                report.error = Some("Statement executed, but a result row exceeds the 64 MiB safety limit. Verify writes before retrying.".into());
                decoding_failed = true;
                continue;
            }
            if !complete && (grid.rows.len() >= row_limit || row_bytes > remaining) {
                grid.truncated = true;
                continue;
            }
            let values = columns
                .iter()
                .zip(row.unwrap())
                .map(Value::try_from)
                .collect::<Result<Vec<_>, _>>();
            match values {
                Ok(values) => {
                    if complete {
                        if let Err(error) = collector.push(values) {
                            report.error = Some(format!(
                                "Statement executed, but results could not be retained: {error}. Verify writes before retrying."
                            ));
                            decoding_failed = true;
                        }
                    } else {
                        remaining -= row_bytes;
                        grid.rows.push(values);
                        if grid.rows.len() < row_limit {
                            stream.update(&grid);
                        }
                    }
                }
                Err(error) => {
                    report.error = Some(error);
                    decoding_failed = true;
                }
            }
        }
        if complete && !decoding_failed {
            if let Err(error) = collector.finish(&mut grid) {
                report.error = Some(format!(
                    "Results could not be retained: {error}. Verify writes before retrying."
                ));
            }
            remaining = remaining.saturating_sub(
                grid.rows
                    .iter()
                    .map(|row| super::result_store::row_bytes(row))
                    .sum::<usize>(),
            );
        }
        if complete {
            grid.column_origins = columns
                .iter()
                .map(|c| {
                    if c.org_table_ref().is_empty() || c.org_name_ref().is_empty() {
                        return None;
                    }
                    Some(super::ColumnOrigin {
                        schema: std::str::from_utf8(c.schema_ref()).ok()?.into(),
                        table: std::str::from_utf8(c.org_table_ref()).ok()?.into(),
                        column: std::str::from_utf8(c.org_name_ref()).ok()?.into(),
                    })
                })
                .collect();
        }
        grid.elapsed = set_started.elapsed();
        report.grids.push(Arc::new(grid));
        set_started = Instant::now();
    }
    if wrapped && sets != 3 && report.error.is_none() {
        report.error = Some("Safe mode transaction did not finish".into());
    }
    report.elapsed = started.elapsed();
    *budget = remaining;
    (report, disconnected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::mysql::{Conn, OptsBuilder, prelude::Queryable};

    #[test]
    #[ignore = "requires disposable MySQL/MariaDB fixture"]
    fn progressive_text_and_prepared_results() {
        use crate::db::progressive::{Mailbox, Scope};
        use std::sync::Mutex;
        let port: u16 = std::env::var("RUSTABLE_MYSQL_TEST_PORT")
            .unwrap()
            .parse()
            .unwrap();
        assert!([43316, 43317].contains(&port));
        let mut conn = Conn::new(
            OptsBuilder::default()
                .ip_or_hostname(Some("127.0.0.1"))
                .tcp_port(port)
                .user(Some("rustable"))
                .pass(Some("rustable-test-only"))
                .db_name(Some("rustable_test"))
                .prefer_socket(false),
        )
        .unwrap();
        let sql = "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<300) SELECT x, REPEAT('x',4096), SLEEP(0.002) FROM n";
        for prepared in [false, true] {
            let mailbox = Arc::new(Mailbox::default());
            let first = Arc::new(Mutex::new(None));
            let started = Instant::now();
            let _scope = Scope::enter(mailbox.clone(), {
                let mailbox = mailbox.clone();
                let first = first.clone();
                Arc::new(move || {
                    if let Some(grid) = mailbox.take()
                        && grid.row_count() > 0
                    {
                        first.lock().unwrap().get_or_insert(started.elapsed());
                    }
                })
            });
            let report = if prepared {
                collect(conn.exec_iter(sql, ()).unwrap(), BYTE_LIMIT, 500)
            } else {
                ScriptResult::from(conn.query_iter(sql).unwrap())
            };
            let elapsed = started.elapsed();
            assert!(report.error.is_none(), "{:?}", report.error);
            assert_eq!(report.grids[0].row_count(), 300);
            let first = first.lock().unwrap().unwrap();
            assert!(first < elapsed / 2, "first={first:?} complete={elapsed:?}");
            eprintln!(
                "progressive port={port} prepared={prepared}: first={first:?}, complete={elapsed:?}"
            );
        }
    }

    #[test]
    #[ignore = "requires disposable MySQL/MariaDB fixture"]
    fn live_unicode_headers_match_server_metadata() {
        let port: u16 = std::env::var("RUSTABLE_MYSQL_TEST_PORT")
            .unwrap()
            .parse()
            .unwrap();
        assert!([43316, 43317].contains(&port));
        let mut conn = Conn::new(
            OptsBuilder::default()
                .ip_or_hostname(Some("127.0.0.1"))
                .tcp_port(port)
                .user(Some("rustable"))
                .pass(Some("rustable-test-only"))
                .db_name(Some("rustable_test"))
                .prefer_socket(false),
        )
        .unwrap();
        conn.query_drop("SET NAMES utf8mb4").unwrap();
        let sql = "SELECT '🦀', '🦀' AS crab, '日本' AS `日本語`";
        for prepared in [false, true] {
            let raw: ::mysql::Row = if prepared {
                conn.exec_first(sql, ()).unwrap().unwrap()
            } else {
                conn.query_first(sql).unwrap().unwrap()
            };
            let headers = raw
                .columns_ref()
                .iter()
                .map(|column| column.name_ref().to_vec())
                .collect::<Vec<_>>();
            eprintln!("port={port} prepared={prepared} raw headers={headers:?}");
            let names = headers
                .iter()
                .map(|bytes| std::str::from_utf8(bytes).unwrap().to_owned())
                .collect::<Vec<_>>();
            assert_eq!(&names[1..], ["crab", "日本語"]);
            let report = if prepared {
                ScriptResult::from(conn.exec_iter(sql, ()).unwrap())
            } else {
                ScriptResult::from(conn.query_iter(sql).unwrap())
            };
            assert!(report.error.is_none(), "{:?}", report.error);
            assert_eq!(report.grids[0].columns, names);
            assert_eq!(
                report.grids[0].rows,
                [vec![
                    Value::Text("🦀".into()),
                    Value::Text("🦀".into()),
                    Value::Text("日本".into())
                ]]
            );
        }
    }

    #[test]
    #[ignore = "requires disposable MySQL/MariaDB fixture"]
    fn live_bounded_results_and_connection_reuse() {
        let port: u16 = std::env::var("RUSTABLE_MYSQL_TEST_PORT")
            .unwrap()
            .parse()
            .unwrap();
        assert!([43316, 43317].contains(&port));
        let mut conn = Conn::new(
            OptsBuilder::default()
                .ip_or_hostname(Some("127.0.0.1"))
                .tcp_port(port)
                .user(Some("rustable"))
                .pass(Some("rustable-test-only"))
                .db_name(Some("rustable_test"))
                .prefer_socket(false),
        )
        .unwrap();
        let report = ScriptResult::from(conn.query_iter("SELECT 1 AS empty_header WHERE FALSE; SELECT 9007199254740993 AS exact_value; SELECT NULL AS nullable").unwrap());
        assert!(report.error.is_none(), "{:?}", report.error);
        assert_eq!(report.grids.len(), 3);
        assert_eq!(report.grids[0].columns, ["empty_header"]);
        assert!(report.grids[0].rows.is_empty());
        assert_eq!(
            report.grids[1].rows,
            [vec![Value::Integer(9007199254740993)]]
        );
        assert_eq!(report.grids[2].rows, [vec![Value::Null]]);
        let many = "WITH RECURSIVE n(x) AS (SELECT 0 UNION ALL SELECT x+1 FROM n WHERE x<99) SELECT a.x*100+b.x AS value FROM n a CROSS JOIN n b";
        let report = ScriptResult::from(conn.query_iter(many).unwrap());
        assert!(report.error.is_none());
        assert_eq!(report.grids[0].row_count(), 10000);
        assert!(!report.grids[0].truncated);
        let wide = format!(
            "SELECT value, REPEAT('x',4096) AS payload FROM ({many}) rows_to_spill ORDER BY value"
        );
        for prepared in [false, true] {
            let results = if prepared {
                ScriptResult::from(conn.exec_iter(&wide, ()).unwrap())
            } else {
                ScriptResult::from(conn.query_iter(&wide).unwrap())
            };
            assert!(results.error.is_none(), "{:?}", results.error);
            let grid = &results.grids[0];
            assert!(grid.is_stored());
            assert_eq!(grid.row_count(), 10000);
            let (_, page) = grid
                .stored
                .as_ref()
                .unwrap()
                .page(9999, false, &std::sync::atomic::AtomicBool::new(false))
                .unwrap();
            assert_eq!(page[0][0], Value::Integer(9999));
            assert_eq!(page[0][1], Value::Text("x".repeat(4096)));
        }
        let report = collect(
            conn.query_iter("SELECT REPEAT('x', 4096) AS big; SELECT 2 AS following")
                .unwrap(),
            1024,
            5000,
        );
        assert!(report.grids[0].truncated);
        assert!(report.grids[0].rows.is_empty());
        assert_eq!(report.grids[1].rows, [vec![Value::Integer(2)]]);
        let report = ScriptResult::from(
            conn.query_iter(
                "SELECT 1 AS retained; SELECT * FROM missing_rustable_result_table_93478",
            )
            .unwrap(),
        );
        assert_eq!(report.grids[0].rows, [vec![Value::Integer(1)]]);
        assert!(report.error.is_some());
        assert_eq!(conn.query_first::<u64, _>("SELECT 42").unwrap(), Some(42));
        let script = "SELECT 1;".repeat(130);
        let report = ScriptResult::from(conn.query_iter(script).unwrap());
        assert_eq!(report.grids.len(), 128);
        assert!(report.error.unwrap().contains("128"));
        assert_eq!(conn.query_first::<u64, _>("SELECT 43").unwrap(), Some(43));
    }
}
