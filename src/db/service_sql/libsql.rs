//! Hrana has no execute-readonly flag. Describe is a server classification gate,
//! not a runtime authorizer; use a read-only credential for database permissions.
use super::*;
impl ServiceSqlDriver {
    pub(super) fn libsql_readonly(&mut self, sql: &str) -> Result<Grid, String> {
        validate(sql)?;
        let started = std::time::Instant::now();
        let describe = self
            .client
            .post(self.endpoint.clone())
            .bearer_auth(&self.config.secret)
            .header("Content-Type", "application/json")
            .body(json!({"requests":[{"type":"describe","sql":sql},{"type":"close"}]}).to_string());
        let bytes = self.send_request(describe, true, true)?;
        let json: Json =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid libSQL describe response")?;
        // Each request closes its own stream. Never follow a server-supplied
        // base_url or forward credentials to it; a new request uses our endpoint.
        let readonly = json["results"][0]["type"] == "ok"
            && json["results"][0]["response"]["type"] == "describe"
            && json["results"][0]["response"]["result"]["is_readonly"] == true;
        if !closed(&json) {
            return Err(
                "libSQL did not confirm describe stream closure; statement was not executed".into(),
            );
        }
        if !readonly {
            return Err(
                "libSQL did not classify the statement as read-only; statement was not executed"
                    .into(),
            );
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err("Cancelled after describe; statement was not executed".into());
        }
        let request=self.client.post(self.endpoint.clone()).bearer_auth(&self.config.secret)
            .header("Content-Type", "application/json").body(json!({"requests":[{"type":"execute","stmt":{"sql":sql,"want_rows":true}},{"type":"close"}]}).to_string());
        let bytes = self.send_request(request, true, true).map_err(|e| format!("{e} Stream closure could not be confirmed; close was included in the submitted request."))?;
        let response: Json =
            serde_json::from_slice(&bytes).map_err(|_| "Invalid libSQL execution response")?;
        if !closed(&response) {
            return Err("libSQL did not confirm stream closure; result was not accepted".into());
        }
        let mut grid = decode::response(Engine::Libsql, &bytes, false).map_err(|e| {
            if self.config.secret.is_empty() {
                e
            } else {
                e.replace(&self.config.secret, "[redacted]")
            }
        })?;
        grid.elapsed = started.elapsed();
        grid.query_source = Some(QuerySource::statement(sql));
        Ok(grid)
    }
}
fn closed(response: &Json) -> bool {
    response.get("baton") == Some(&Json::Null)
        && response["results"][1]["type"] == "ok"
        && response["results"][1]["response"]["type"] == "close"
}

fn validate(sql: &str) -> Result<(), String> {
    use sqlparser::{
        ast::{self, Visit, Visitor},
        dialect::SQLiteDialect,
        parser::Parser,
    };
    use std::ops::ControlFlow;
    struct Guard;
    impl Visitor for Guard {
        type Break = &'static str;
        fn pre_visit_statement(&mut self, s: &ast::Statement) -> ControlFlow<Self::Break> {
            if matches!(s, ast::Statement::Query(_)) {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break("libSQL Safe mode requires SELECT queries")
            }
        }
        fn pre_visit_query(&mut self, q: &ast::Query) -> ControlFlow<Self::Break> {
            if q.locks.is_empty() {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break("Safe mode does not acquire explicit locks")
            }
        }
        fn pre_visit_select(&mut self, s: &ast::Select) -> ControlFlow<Self::Break> {
            if s.into.is_none() {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break("Safe mode does not allow SELECT INTO")
            }
        }
        fn pre_visit_expr(&mut self, e: &ast::Expr) -> ControlFlow<Self::Break> {
            if let ast::Expr::Function(f) = e {
                let [ast::ObjectNamePart::Identifier(n)] = f.name.0.as_slice() else {
                    return ControlFlow::Break("Safe mode does not call qualified functions");
                };
                if n.quote_style.is_some() || !builtin(&n.value) {
                    return ControlFlow::Break(
                        "libSQL Safe mode permits known read-only built-in functions only",
                    );
                }
            }
            if matches!(
                e,
                ast::Expr::BinaryOp {
                    op: ast::BinaryOperator::Assignment,
                    ..
                }
            ) {
                return ControlFlow::Break("Safe mode does not assign variables");
            }
            ControlFlow::Continue(())
        }
        fn pre_visit_table_factor(&mut self, t: &ast::TableFactor) -> ControlFlow<Self::Break> {
            match t {
                ast::TableFactor::Table { args: None, .. }
                | ast::TableFactor::Derived { .. }
                | ast::TableFactor::NestedJoin { .. } => ControlFlow::Continue(()),
                _ => ControlFlow::Break("Safe mode does not call table functions"),
            }
        }
    }
    let statements = Parser::parse_sql(&SQLiteDialect {}, sql)
        .map_err(|_| "Could not validate libSQL Safe mode query")?;
    if statements.len() != 1 {
        return Err("Run one libSQL statement at a time".into());
    }
    match statements.visit(&mut Guard) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(e) => Err(e.into()),
    }
}
fn builtin(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "COUNT"
            | "SUM"
            | "TOTAL"
            | "AVG"
            | "MIN"
            | "MAX"
            | "COALESCE"
            | "IFNULL"
            | "NULLIF"
            | "IIF"
            | "ABS"
            | "ROUND"
            | "LENGTH"
            | "OCTET_LENGTH"
            | "LOWER"
            | "UPPER"
            | "SUBSTR"
            | "SUBSTRING"
            | "TRIM"
            | "LTRIM"
            | "RTRIM"
            | "REPLACE"
            | "INSTR"
            | "HEX"
            | "UNHEX"
            | "QUOTE"
            | "UNICODE"
            | "CHAR"
            | "PRINTF"
            | "FORMAT"
            | "TYPEOF"
            | "DATE"
            | "TIME"
            | "DATETIME"
            | "JULIANDAY"
            | "UNIXEPOCH"
            | "STRFTIME"
            | "SQLITE_VERSION"
            | "SQLITE_SOURCE_ID"
            | "JSON"
            | "JSON_ARRAY"
            | "JSON_OBJECT"
            | "JSON_EXTRACT"
            | "JSON_TYPE"
            | "JSON_VALID"
            | "JSON_ARRAY_LENGTH"
            | "JSON_QUOTE"
            | "GROUP_CONCAT"
            | "ROW_NUMBER"
            | "RANK"
            | "DENSE_RANK"
            | "LAG"
            | "LEAD"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_unknown_and_quoted_functions_are_rejected_before_describe() {
        for sql in [
            "SELECT count(*) FROM t",
            "SELECT sqlite_version()",
            "SELECT coalesce(sum(x),0) FROM t",
        ] {
            assert!(validate(sql).is_ok(), "{sql}");
        }
        for sql in [
            "SELECT evil()",
            "SELECT \"count\"()",
            "SELECT db.count()",
            "SELECT coalesce(1,(SELECT evil()))",
            "SELECT * FROM evil()",
            "INSERT INTO t VALUES(1)",
        ] {
            assert!(validate(sql).is_err(), "{sql}");
        }
    }
}
