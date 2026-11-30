//! SingleStore does not document MySQL READ ONLY transactions. Reject unknown
//! functions structurally, including quoted/qualified and table-valued calls.
use super::*;
use sqlparser::{
    ast::{self, Visit, Visitor},
    parser::Parser,
};
use std::ops::ControlFlow;
pub(super) fn validate(sql: &str, mode: Mode) -> Result<(), String> {
    if super::super::safe::validate(sql, mode)? {
        return Ok(());
    }
    let statements =
        Parser::parse_sql(&crate::sql::mysql::Lexer(mode), sql).map_err(|e| e.to_string())?;
    match statements.visit(&mut ReadOnly) {
        ControlFlow::Continue(()) => Ok(()),
        ControlFlow::Break(error) => Err(error.into()),
    }
}
struct ReadOnly;
impl Visitor for ReadOnly {
    type Break = &'static str;
    fn pre_visit_query(&mut self, query: &ast::Query) -> ControlFlow<Self::Break> {
        if !query.locks.is_empty() {
            return ControlFlow::Break("Safe mode does not acquire explicit row locks.");
        }
        ControlFlow::Continue(())
    }
    fn pre_visit_select(&mut self, select: &ast::Select) -> ControlFlow<Self::Break> {
        if select.into.is_some() {
            return ControlFlow::Break("Safe mode does not allow SELECT INTO.");
        }
        ControlFlow::Continue(())
    }
    fn pre_visit_statement(&mut self, statement: &ast::Statement) -> ControlFlow<Self::Break> {
        if !matches!(
            statement,
            ast::Statement::Query(_) | ast::Statement::Explain { .. }
        ) && !statement.to_string().starts_with("SHOW ")
        {
            return ControlFlow::Break(
                "Safe mode requires read-only queries throughout the statement.",
            );
        }
        ControlFlow::Continue(())
    }
    fn pre_visit_expr(&mut self, expr: &ast::Expr) -> ControlFlow<Self::Break> {
        if let ast::Expr::Function(function) = expr {
            let [ast::ObjectNamePart::Identifier(name)] = function.name.0.as_slice() else {
                return ControlFlow::Break(
                    "Safe mode does not execute qualified/user-defined functions.",
                );
            };
            if name.quote_style.is_some() || !builtin(&name.value) {
                return ControlFlow::Break(
                    "Safe mode permits known read-only built-in functions only. User-defined functions require Safe mode off.",
                );
            }
        }
        if matches!(
            expr,
            ast::Expr::BinaryOp {
                op: ast::BinaryOperator::Assignment,
                ..
            }
        ) {
            return ControlFlow::Break("Safe mode does not assign session variables.");
        }
        ControlFlow::Continue(())
    }
    fn pre_visit_table_factor(&mut self, table: &ast::TableFactor) -> ControlFlow<Self::Break> {
        match table {
            ast::TableFactor::Table {
                args: None, name, ..
            } if name
                .0
                .iter()
                .all(|p| matches!(p, ast::ObjectNamePart::Identifier(_))) =>
            {
                ControlFlow::Continue(())
            }
            ast::TableFactor::Derived { .. } | ast::TableFactor::NestedJoin { .. } => {
                ControlFlow::Continue(())
            }
            _ => {
                ControlFlow::Break("Safe mode does not execute table-valued or dynamic functions.")
            }
        }
    }
}
fn builtin(name: &str) -> bool {
    matches!(
        name.to_ascii_uppercase().as_str(),
        "COUNT"
            | "SUM"
            | "AVG"
            | "MIN"
            | "MAX"
            | "COALESCE"
            | "IFNULL"
            | "NULLIF"
            | "IF"
            | "CAST"
            | "CONVERT"
            | "ABS"
            | "ROUND"
            | "CEIL"
            | "CEILING"
            | "FLOOR"
            | "POWER"
            | "POW"
            | "SQRT"
            | "SIGN"
            | "MOD"
            | "GREATEST"
            | "LEAST"
            | "LENGTH"
            | "CHAR_LENGTH"
            | "CHARACTER_LENGTH"
            | "LOWER"
            | "UPPER"
            | "LTRIM"
            | "RTRIM"
            | "TRIM"
            | "SUBSTRING"
            | "SUBSTR"
            | "LEFT"
            | "RIGHT"
            | "CONCAT"
            | "CONCAT_WS"
            | "GROUP_CONCAT"
            | "REVERSE"
            | "LOCATE"
            | "INSTR"
            | "STRCMP"
            | "LPAD"
            | "RPAD"
            | "HEX"
            | "UNHEX"
            | "TO_BASE64"
            | "FROM_BASE64"
            | "NOW"
            | "CURRENT_TIMESTAMP"
            | "CURRENT_DATE"
            | "CURRENT_TIME"
            | "UTC_TIMESTAMP"
            | "DATE"
            | "YEAR"
            | "MONTH"
            | "DAY"
            | "HOUR"
            | "MINUTE"
            | "SECOND"
            | "DATE_FORMAT"
            | "STR_TO_DATE"
            | "DATEDIFF"
            | "TIMESTAMPDIFF"
            | "UNIX_TIMESTAMP"
            | "FROM_UNIXTIME"
            | "ROW_NUMBER"
            | "RANK"
            | "DENSE_RANK"
            | "NTILE"
            | "LAG"
            | "LEAD"
            | "FIRST_VALUE"
            | "LAST_VALUE"
            | "JSON_EXTRACT_JSON"
            | "JSON_EXTRACT_STRING"
            | "JSON_EXTRACT_DOUBLE"
            | "JSON_EXTRACT_BIGINT"
            | "JSON_EXTRACT_BOOL"
            | "JSON_TYPE"
            | "JSON_LENGTH"
            | "JSON_VALID"
            | "DATABASE"
            | "SCHEMA"
            | "VERSION"
            | "CURRENT_USER"
            | "USER"
            | "CONNECTION_ID"
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn traverses_nested_and_quoted_calls_without_function_bypasses() {
        for sql in [
            "SELECT COUNT(*) FROM t",
            "SELECT COALESCE(SUM(n),0) FROM t",
            "WITH c AS (SELECT 1 AS n) SELECT * FROM c",
            "SHOW CREATE TABLE t",
            "ROLLBACK",
        ] {
            assert!(validate(sql, Mode::default()).is_ok(), "{sql}");
        }
        for sql in [
            "SELECT evil()",
            "SELECT `evil`()",
            "SELECT db.evil()",
            "SELECT COALESCE(1,(SELECT evil()))",
            "SELECT * FROM evil()",
            "SELECT (SELECT `count`())",
            "SELECT 1 INTO OUTFILE '/tmp/x'",
            "SELECT @x := 1",
            "DELETE FROM t",
            "SELECT * FROM t FOR UPDATE",
        ] {
            assert!(validate(sql, Mode::default()).is_err(), "{sql}");
        }
    }
}
