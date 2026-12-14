//! Oracle autonomous transactions do not inherit the caller's READ ONLY mode.
//! Reject direct, nested and table-valued UDF calls before sending a query.
//! This cannot inspect functions hidden inside server-defined views/policies;
//! database permissions remain the security boundary.
use sqlparser::ast::{self, Visit, Visitor};
use std::ops::ControlFlow;
pub(super) fn validate(statements: &[ast::Statement]) -> Result<(), String> {
    for statement in statements {
        if let ControlFlow::Break(error) = statement.visit(&mut ReadOnly) {
            return Err(error.into());
        }
    }
    Ok(())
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
        if !matches!(statement, ast::Statement::Query(_)) {
            return ControlFlow::Break(
                "Safe mode requires read-only queries throughout the statement.",
            );
        }
        ControlFlow::Continue(())
    }
    fn pre_visit_expr(&mut self, expr: &ast::Expr) -> ControlFlow<Self::Break> {
        let sequence = match expr {
            ast::Expr::Identifier(name) => name.value.eq_ignore_ascii_case("NEXTVAL"),
            ast::Expr::CompoundIdentifier(names) => names
                .last()
                .is_some_and(|name| name.value.eq_ignore_ascii_case("NEXTVAL")),
            _ => false,
        };
        if sequence {
            return ControlFlow::Break("Safe mode does not advance sequences.");
        }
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
            | "NULLIF"
            | "NVL"
            | "NVL2"
            | "DECODE"
            | "ABS"
            | "ROUND"
            | "TRUNC"
            | "CEIL"
            | "FLOOR"
            | "POWER"
            | "SQRT"
            | "SIGN"
            | "MOD"
            | "GREATEST"
            | "LEAST"
            | "LENGTH"
            | "LENGTHB"
            | "CHAR_LENGTH"
            | "LOWER"
            | "UPPER"
            | "INITCAP"
            | "LTRIM"
            | "RTRIM"
            | "TRIM"
            | "SUBSTR"
            | "SUBSTRING"
            | "CONCAT"
            | "REPLACE"
            | "TRANSLATE"
            | "INSTR"
            | "LPAD"
            | "RPAD"
            | "ASCII"
            | "CHR"
            | "TO_CHAR"
            | "TO_DATE"
            | "TO_TIMESTAMP"
            | "TO_NUMBER"
            | "ADD_MONTHS"
            | "MONTHS_BETWEEN"
            | "LAST_DAY"
            | "EXTRACT"
            | "ROW_NUMBER"
            | "RANK"
            | "DENSE_RANK"
            | "NTILE"
            | "LAG"
            | "LEAD"
            | "FIRST_VALUE"
            | "LAST_VALUE"
            | "LISTAGG"
            | "STDDEV"
            | "VARIANCE"
            | "MEDIAN"
            | "PERCENTILE_CONT"
            | "PERCENTILE_DISC"
            | "REGEXP_LIKE"
            | "REGEXP_SUBSTR"
            | "REGEXP_REPLACE"
            | "REGEXP_INSTR"
            | "REGEXP_COUNT"
            | "CURRENT_DATE"
            | "CURRENT_TIMESTAMP"
    )
}
#[cfg(test)]
mod tests {
    use crate::jdbc_connection::Engine;
    #[test]
    fn warehouse_dialects_reject_remote_nested_and_quoted_functions() {
        use sqlparser::{
            dialect::{BigQueryDialect, Dialect, GenericDialect, SnowflakeDialect},
            parser::Parser,
        };
        for dialect in [
            &BigQueryDialect {} as &dyn Dialect,
            &SnowflakeDialect {},
            &GenericDialect {},
        ] {
            for sql in ["SELECT COUNT(*) FROM t", "SELECT COALESCE(SUM(n),0) FROM t"] {
                let statements = Parser::parse_sql(dialect, sql).unwrap();
                assert!(super::validate(&statements).is_ok(), "{sql}");
            }
            for sql in [
                "SELECT evil()",
                "SELECT schema.evil()",
                "SELECT COALESCE(1,(SELECT evil()))",
                "SELECT * FROM evil()",
                "SELECT * FROM t FOR UPDATE",
            ] {
                if let Ok(statements) = Parser::parse_sql(dialect, sql) {
                    assert!(super::validate(&statements).is_err(), "{sql}");
                }
            }
        }
    }
    #[test]
    fn nested_and_table_functions_cannot_bypass_safe_mode() {
        for engine in [Engine::Oracle, Engine::Dameng, Engine::Vertica] {
            for sql in [
                "SELECT COUNT(*) FROM t",
                "SELECT COALESCE(SUM(n),0) FROM t",
                "WITH c AS (SELECT 1 AS n FROM dual) SELECT * FROM c",
            ] {
                assert!(
                    super::super::jdbc::validate(sql, engine, true).is_ok(),
                    "{sql}"
                );
            }
            for sql in [
                "SELECT evil() FROM dual",
                "SELECT pkg.evil() FROM dual",
                "SELECT \"COUNT\"() FROM dual",
                "SELECT COALESCE(1,(SELECT evil() FROM dual)) FROM dual",
                "SELECT * FROM TABLE(evil())",
                "SELECT * FROM t FOR UPDATE",
            ] {
                assert!(
                    super::super::jdbc::validate(sql, engine, true).is_err(),
                    "{sql}"
                );
            }
            assert!(super::super::jdbc::validate("SELECT evil() FROM dual", engine, false).is_ok());
        }
    }
}
