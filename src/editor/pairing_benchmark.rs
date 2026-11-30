// Append within editor.rs #[cfg(test)] module after source freeze.
#[test]
#[ignore = "serial release-only new-dialect delimiter guard workload"]
fn dialect_pairing_benchmark() {
    use crate::sql::Dialect;
    use sqlparser::{
        dialect::{BigQueryDialect, Dialect as ParserDialect, OracleDialect, SnowflakeDialect},
        tokenizer::{Token, Tokenizer, Whitespace},
    };
    use std::{hint::black_box, time::Instant};
    fn previous(sql: &str, dialect: &dyn ParserDialect) -> bool {
        Tokenizer::new(dialect, sql).tokenize().is_ok_and(|tokens| {
            !matches!(tokens.last(), Some(Token::Whitespace(Whitespace::SingleLineComment { comment, .. })) if !comment.ends_with('\n'))
        })
    }
    for (name, dialect, parser, statement, tail) in [
        (
            "oracle",
            Dialect::Oracle,
            &OracleDialect {} as &dyn ParserDialect,
            "SELECT q'[日本; text]' FROM dual;\n",
            "-- unfinished comment",
        ),
        (
            "bigquery",
            Dialect::BigQuery,
            &BigQueryDialect {},
            "SELECT r'''日本; text''', `a;b`;\n",
            "# unfinished comment",
        ),
        (
            "snowflake",
            Dialect::Snowflake,
            &SnowflakeDialect {},
            "SELECT $$日本; text$$, 'a\\';b';\n",
            "// unfinished comment",
        ),
    ] {
        for target in [64 * 1024, 256 * 1024] {
            let text = statement.repeat(target / statement.len());
            for (context, suffix, expected) in [("code", "SELECT ", true), ("comment", tail, false)]
            {
                let text = format!("{text}{suffix}");
                for baseline in [true, false] {
                    let run = || {
                        if baseline {
                            previous(black_box(&text), parser)
                        } else {
                            super::parentheses_allowed(black_box(&text), dialect)
                        }
                    };
                    let label = if baseline {
                        "token-baseline"
                    } else {
                        "scanner"
                    };
                    let first = Instant::now();
                    assert_eq!(run(), expected);
                    crate::ui_benchmark::report(
                        &format!("editor/dialect-pairing/{name}/{target}/{context}/{label}/first"),
                        &[first.elapsed().as_secs_f64() * 1000.0],
                    );
                    for _ in 0..12 {
                        black_box(run());
                    }
                    let mut samples = Vec::with_capacity(120);
                    for _ in 0..120 {
                        let start = Instant::now();
                        assert_eq!(run(), expected);
                        samples.push(start.elapsed().as_secs_f64() * 1000.0);
                    }
                    samples.sort_by(f64::total_cmp);
                    crate::ui_benchmark::report(
                        &format!("editor/dialect-pairing/{name}/{target}/{context}/{label}"),
                        &samples,
                    );
                    let mut idle = Vec::with_capacity(12);
                    for _ in 0..12 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        let start = Instant::now();
                        assert_eq!(run(), expected);
                        idle.push(start.elapsed().as_secs_f64() * 1000.0);
                    }
                    idle.sort_by(f64::total_cmp);
                    crate::ui_benchmark::report(
                        &format!(
                            "editor/dialect-pairing/{name}/{target}/{context}/{label}/after-idle"
                        ),
                        &idle,
                    );
                }
            }
        }
    }
}
