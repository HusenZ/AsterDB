//! The binder: resolves names, checks types and builds logical plans.
//!
//! Name resolution rules (see `docs/SQL.md`):
//!
//! * The FROM table is visible under its alias if it has one, otherwise
//!   under its own name. A qualified column `q.c` must use that name.
//! * Column and table names match exactly; unquoted identifiers were
//!   already folded to lower case by the lexer.
//! * An output column is named by its alias; else, for a column reference,
//!   by the column's name; else by the expression's source text.
//! * An ORDER BY item is, in order of preference:
//!   1. an integer literal `n`: the n-th output column;
//!   2. an unqualified name equal to an output column name: that output
//!      column (ambiguous if several output columns with that name differ);
//!   3. otherwise, an expression over the FROM table's columns, which need
//!      not appear in the select list.

use crate::ast::{self, ExprKind, Literal, SelectItem, Statement, UnaryOp};
use crate::catalog::Catalog;
use crate::error::{Error, ErrorKind, Position, Result};
use crate::expressions::{BinaryOp, BoundExpr, BoundExprKind};
use crate::logical::{LogicalPlan, SortKey};
use crate::types::{DataType, Field, Schema, Value};
use std::sync::Arc;

/// A bound statement, ready to execute.
#[derive(Debug, Clone)]
pub enum BoundStatement {
    Query(LogicalPlan),
    Explain(LogicalPlan),
}

pub fn bind_statement(catalog: &Catalog, statement: &Statement) -> Result<BoundStatement> {
    Ok(match statement {
        Statement::Select(s) => BoundStatement::Query(bind_select(catalog, s)?),
        Statement::Explain(s) => BoundStatement::Explain(bind_select(catalog, s)?),
    })
}

/// The columns visible to expressions: those of the FROM table, if any.
struct Scope {
    /// The name the table is visible under (alias or table name).
    binding: Option<String>,
    /// The real table name, for error hints when an alias hides it.
    table_name: Option<String>,
    schema: Arc<Schema>,
}

pub fn bind_select(catalog: &Catalog, select: &ast::Select) -> Result<LogicalPlan> {
    // FROM
    let (mut plan, scope) = match &select.from {
        Some(t) => {
            let table = catalog
                .table(&t.name.value)
                .map_err(|e| Error::at(e.kind, t.name.position, e.message))?;
            let schema = table.schema().clone();
            let alias = t.alias.as_ref().map(|a| a.value.clone());
            let scope = Scope {
                binding: Some(alias.clone().unwrap_or_else(|| t.name.value.clone())),
                table_name: Some(t.name.value.clone()),
                schema: schema.clone(),
            };
            (
                LogicalPlan::Scan {
                    table,
                    alias,
                    schema,
                },
                scope,
            )
        }
        None => {
            let schema = Arc::new(Schema::default());
            (
                LogicalPlan::SingleRow {
                    schema: schema.clone(),
                },
                Scope {
                    binding: None,
                    table_name: None,
                    schema,
                },
            )
        }
    };

    // Select list.
    let mut exprs = Vec::new();
    let mut fields = Vec::new();
    for item in &select.projection {
        match item {
            SelectItem::Wildcard(pos) => {
                expand_wildcard(&scope, *pos, &mut exprs, &mut fields)?;
            }
            SelectItem::QualifiedWildcard(q) => {
                check_qualifier(&scope, q)?;
                expand_wildcard(&scope, q.position, &mut exprs, &mut fields)?;
            }
            SelectItem::Expr {
                expr,
                alias,
                source,
            } => {
                let bound = bind_expr(&scope, expr)?;
                let name = match (alias, &bound.kind) {
                    (Some(a), _) => a.value.clone(),
                    (None, BoundExprKind::Column { index, .. }) => {
                        scope.schema.field(*index).name.clone()
                    }
                    (None, _) => source.clone(),
                };
                fields.push(Field::new(name, bound.data_type, bound.nullable));
                exprs.push(bound);
            }
        }
    }

    // WHERE
    if let Some(w) = &select.selection {
        let predicate = bind_expr(&scope, w)?;
        if !matches!(predicate.data_type, DataType::Boolean | DataType::Null) {
            return Err(Error::at(
                ErrorKind::Type,
                w.position,
                format!(
                    "WHERE clause must be BOOLEAN, found {}",
                    predicate.data_type
                ),
            ));
        }
        plan = LogicalPlan::Filter {
            input: Box::new(plan),
            predicate,
        };
    }

    // ORDER BY
    if !select.order_by.is_empty() {
        let mut keys = Vec::with_capacity(select.order_by.len());
        for item in &select.order_by {
            let expr = bind_order_by_expr(&scope, &item.expr, &exprs, &fields)?;
            keys.push(SortKey {
                expr,
                descending: item.descending,
                // NULL sorts as larger than any value by default.
                nulls_first: item.nulls_first.unwrap_or(item.descending),
            });
        }
        plan = LogicalPlan::Sort {
            input: Box::new(plan),
            keys,
        };
    }

    if let Some(offset) = select.offset.filter(|o| *o > 0) {
        plan = LogicalPlan::Offset {
            input: Box::new(plan),
            offset,
        };
    }
    if let Some(limit) = select.limit {
        plan = LogicalPlan::Limit {
            input: Box::new(plan),
            limit,
        };
    }
    Ok(LogicalPlan::Projection {
        input: Box::new(plan),
        exprs,
        schema: Arc::new(Schema::new(fields)),
    })
}

fn expand_wildcard(
    scope: &Scope,
    pos: Position,
    exprs: &mut Vec<BoundExpr>,
    fields: &mut Vec<Field>,
) -> Result<()> {
    if scope.binding.is_none() {
        return Err(Error::syntax(pos, "SELECT * requires a FROM clause"));
    }
    for (i, f) in scope.schema.fields.iter().enumerate() {
        exprs.push(BoundExpr::column(
            i,
            f.name.clone(),
            f.data_type,
            f.nullable,
        ));
        fields.push(f.clone());
    }
    Ok(())
}

fn check_qualifier(scope: &Scope, q: &ast::Ident) -> Result<()> {
    match &scope.binding {
        Some(b) if *b == q.value => Ok(()),
        Some(b) => {
            let mut msg = format!("table or alias `{}` is not in the FROM clause", q.value);
            if scope.table_name.as_deref() == Some(q.value.as_str()) {
                msg.push_str(&format!(
                    "; the table is aliased as `{b}`, so use `{b}` instead"
                ));
            }
            Err(Error::at(ErrorKind::UnknownTable, q.position, msg))
        }
        None => Err(Error::at(
            ErrorKind::UnknownTable,
            q.position,
            format!(
                "table or alias `{}` is not in the FROM clause (the query has no FROM clause)",
                q.value
            ),
        )),
    }
}

fn bind_order_by_expr(
    scope: &Scope,
    expr: &ast::Expr,
    outputs: &[BoundExpr],
    fields: &[Field],
) -> Result<BoundExpr> {
    match &expr.kind {
        ExprKind::Literal(Literal::Integer(n)) => {
            let n = *n;
            if n < 1 || n as u64 > outputs.len() as u64 {
                return Err(Error::at(
                    ErrorKind::UnknownColumn,
                    expr.position,
                    format!(
                        "ORDER BY position {n} is not in the select list (it has {} column{})",
                        outputs.len(),
                        if outputs.len() == 1 { "" } else { "s" }
                    ),
                ));
            }
            Ok(outputs[n as usize - 1].clone())
        }
        ExprKind::Column {
            qualifier: None,
            name,
        } => {
            let matches: Vec<usize> = fields
                .iter()
                .enumerate()
                .filter(|(_, f)| f.name == name.value)
                .map(|(i, _)| i)
                .collect();
            match matches.split_first() {
                None => bind_expr(scope, expr),
                Some((first, rest)) => {
                    if rest.iter().any(|i| outputs[*i] != outputs[*first]) {
                        return Err(Error::at(
                            ErrorKind::AmbiguousColumn,
                            expr.position,
                            format!(
                                "ORDER BY `{}` is ambiguous: several output columns have that name",
                                name.value
                            ),
                        ));
                    }
                    Ok(outputs[*first].clone())
                }
            }
        }
        _ => bind_expr(scope, expr),
    }
}

/// Binds an expression against the FROM table's columns.
fn bind_expr(scope: &Scope, expr: &ast::Expr) -> Result<BoundExpr> {
    let pos = expr.position;
    match &expr.kind {
        ExprKind::Column { qualifier, name } => {
            if let Some(q) = qualifier {
                check_qualifier(scope, q)?;
            }
            match scope.schema.index_of(&name.value) {
                Some(i) => {
                    let f = scope.schema.field(i);
                    Ok(BoundExpr::column(
                        i,
                        f.name.clone(),
                        f.data_type,
                        f.nullable,
                    ))
                }
                None => Err(unknown_column(scope, name)),
            }
        }
        ExprKind::Literal(l) => Ok(BoundExpr::literal(match l {
            Literal::Integer(v) => Value::Int64(*v),
            Literal::Float(v) => Value::Float64(*v),
            Literal::String(s) => Value::Utf8(s.clone()),
            Literal::Boolean(b) => Value::Boolean(*b),
            Literal::Null => Value::Null,
        })),
        ExprKind::Unary { op, operand } => {
            let operand = bind_expr(scope, operand)?;
            let t = operand.data_type;
            let ok = match op {
                UnaryOp::Not => matches!(t, DataType::Boolean | DataType::Null),
                UnaryOp::Minus | UnaryOp::Plus => t.is_numeric() || t == DataType::Null,
            };
            if !ok {
                let needs = if *op == UnaryOp::Not {
                    "a BOOLEAN"
                } else {
                    "a numeric"
                };
                return Err(Error::at(
                    ErrorKind::Type,
                    pos,
                    format!("operator {op} requires {needs} operand, found {t}"),
                ));
            }
            let data_type = if *op == UnaryOp::Not && t == DataType::Null {
                DataType::Boolean
            } else {
                t
            };
            Ok(BoundExpr {
                nullable: operand.nullable,
                data_type,
                kind: BoundExprKind::Unary {
                    op: *op,
                    operand: Box::new(operand),
                },
            })
        }
        ExprKind::Binary { op, left, right } => {
            let left = bind_expr(scope, left)?;
            let right = bind_expr(scope, right)?;
            let data_type = binary_result_type(*op, left.data_type, right.data_type, pos)?;
            Ok(BoundExpr {
                nullable: left.nullable || right.nullable,
                data_type,
                kind: BoundExprKind::Binary {
                    op: *op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
            })
        }
        ExprKind::IsNull { operand, negated } => {
            let operand = bind_expr(scope, operand)?;
            Ok(BoundExpr {
                nullable: false,
                data_type: DataType::Boolean,
                kind: BoundExprKind::IsNull {
                    operand: Box::new(operand),
                    negated: *negated,
                },
            })
        }
    }
}

/// The result type of a binary operator, or a type error.
pub fn binary_result_type(
    op: BinaryOp,
    l: DataType,
    r: DataType,
    pos: Position,
) -> Result<DataType> {
    let type_error = |msg: String| Err(Error::at(ErrorKind::Type, pos, msg));
    if op.is_logical() {
        let ok = |t| matches!(t, DataType::Boolean | DataType::Null);
        if ok(l) && ok(r) {
            return Ok(DataType::Boolean);
        }
        return type_error(format!(
            "operator {op} requires BOOLEAN operands, found {l} and {r}"
        ));
    }
    if op.is_comparison() {
        if DataType::comparable(l, r) {
            return Ok(DataType::Boolean);
        }
        return type_error(format!("cannot compare {l} with {r} using {op}"));
    }
    if op == BinaryOp::Modulo {
        let ok = |t| matches!(t, DataType::Int64 | DataType::Null);
        if ok(l) && ok(r) {
            return Ok(DataType::arithmetic_result(l, r).expect("Int64/Null"));
        }
        return type_error(format!(
            "operator % requires INT64 operands, found {l} and {r}"
        ));
    }
    match DataType::arithmetic_result(l, r) {
        Some(t) => Ok(t),
        None => type_error(format!("operator {op} cannot be applied to {l} and {r}")),
    }
}

fn unknown_column(scope: &Scope, name: &ast::Ident) -> Error {
    let mut msg = format!("column `{}` does not exist", name.value);
    match &scope.binding {
        None => msg.push_str(" (the query has no FROM clause)"),
        Some(b) => {
            msg.push_str(&format!(" in `{b}`"));
            if let Some(f) = scope
                .schema
                .fields
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(&name.value))
            {
                msg.push_str(&format!(
                    "; did you mean \"{}\"? (column names are case-sensitive; quote names that contain capitals)",
                    f.name
                ));
            }
        }
    }
    Error::at(ErrorKind::UnknownColumn, name.position, msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::parse_statement;
    use crate::storage::Table;

    fn catalog() -> Catalog {
        let mut c = Catalog::new();
        let schema = Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::nullable("name", DataType::Utf8),
            Field::nullable("score", DataType::Float64),
            Field::nullable("active", DataType::Boolean),
            Field::nullable("Mixed", DataType::Int64),
        ]);
        c.register(Table::new("people", schema, vec![]).unwrap())
            .unwrap();
        c
    }

    fn plan(sql: &str) -> LogicalPlan {
        match bind_statement(&catalog(), &parse_statement(sql).unwrap()).unwrap() {
            BoundStatement::Query(p) | BoundStatement::Explain(p) => p,
        }
    }

    fn err(sql: &str) -> Error {
        bind_statement(&catalog(), &parse_statement(sql).unwrap()).unwrap_err()
    }

    fn schema_of(sql: &str) -> Vec<(String, DataType, bool)> {
        plan(sql)
            .schema()
            .fields
            .iter()
            .map(|f| (f.name.clone(), f.data_type, f.nullable))
            .collect()
    }

    #[test]
    fn operator_construction_and_order() {
        let p = plan(
            "SELECT name, score * 2 AS s FROM people p WHERE p.active AND id > 3 \
             ORDER BY s DESC, id LIMIT 10 OFFSET 5",
        );
        assert_eq!(
            p.explain(),
            "Projection: name, (score * 2) AS s\n\
             \x20 Limit: 10\n\
             \x20   Offset: 5\n\
             \x20     Sort: (score * 2) DESC NULLS FIRST, id ASC NULLS LAST\n\
             \x20       Filter: (active AND (id > 3))\n\
             \x20         Scan: people AS p rows=0"
        );
        // Operators the query does not need are omitted.
        assert_eq!(
            plan("SELECT * FROM people").explain(),
            "Projection: id, name, score, active, \"Mixed\"\n  Scan: people rows=0"
        );
        assert_eq!(
            plan("SELECT 1 + 2 OFFSET 0").explain(),
            "Projection: (1 + 2) AS \"1 + 2\"\n  SingleRow: 1 row, no columns"
        );
        assert_eq!(
            plan("SELECT 1 LIMIT 0").explain(),
            "Projection: 1 AS \"1\"\n  Limit: 0\n    SingleRow: 1 row, no columns"
        );
    }

    #[test]
    fn plan_schemas() {
        assert_eq!(
            schema_of("SELECT id, name AS n, score + id, active IS NULL, NULL, -id FROM people"),
            vec![
                ("id".into(), DataType::Int64, false),
                ("n".into(), DataType::Utf8, true),
                ("score + id".into(), DataType::Float64, true),
                ("active IS NULL".into(), DataType::Boolean, false),
                ("NULL".into(), DataType::Null, true),
                ("-id".into(), DataType::Int64, false),
            ]
        );
    }

    #[test]
    fn column_resolution() {
        // Qualified and unqualified references resolve to the same column.
        let p = plan("SELECT p.id, id FROM people p");
        if let LogicalPlan::Projection { exprs, .. } = &p {
            assert_eq!(exprs[0], exprs[1]);
            assert_eq!(exprs[0].as_column(), Some(0));
        } else {
            panic!()
        }
        assert_eq!(schema_of(r#"SELECT "Mixed" FROM people"#)[0].0, "Mixed");
        assert_eq!(schema_of("SELECT p.* FROM people p").len(), 5);
    }

    #[test]
    fn name_errors() {
        let e = err("SELECT nope FROM people");
        assert_eq!(e.kind, ErrorKind::UnknownColumn);
        assert_eq!(e.message, "column `nope` does not exist in `people`");
        assert_eq!(e.position.unwrap().column, 8);

        let e = err("SELECT mixed FROM people");
        assert!(
            e.message.contains("did you mean \"Mixed\"?"),
            "{}",
            e.message
        );

        let e = err("SELECT x FROM nothere");
        assert_eq!(e.kind, ErrorKind::UnknownTable);
        assert_eq!(e.position.unwrap().column, 15);

        let e = err("SELECT people.id FROM people p");
        assert_eq!(e.kind, ErrorKind::UnknownTable);
        assert!(e.message.contains("aliased as `p`"), "{}", e.message);

        let e = err("SELECT q.* FROM people");
        assert_eq!(e.kind, ErrorKind::UnknownTable);

        let e = err("SELECT a");
        assert_eq!(e.kind, ErrorKind::UnknownColumn);
        assert!(e.message.ends_with("(the query has no FROM clause)"));

        let e = err("SELECT *");
        assert_eq!(e.kind, ErrorKind::Syntax);
        assert_eq!(e.message, "SELECT * requires a FROM clause");
    }

    #[test]
    fn type_errors() {
        for (sql, msg) in [
            (
                "SELECT name + 1 FROM people",
                "operator + cannot be applied to UTF8 and INT64",
            ),
            (
                "SELECT score % 2 FROM people",
                "operator % requires INT64 operands, found FLOAT64 and INT64",
            ),
            (
                "SELECT id FROM people WHERE id",
                "WHERE clause must be BOOLEAN, found INT64",
            ),
            (
                "SELECT id FROM people WHERE name = 1",
                "cannot compare UTF8 with INT64 using =",
            ),
            (
                "SELECT id FROM people WHERE active < 1",
                "cannot compare BOOLEAN with INT64 using <",
            ),
            (
                "SELECT NOT id FROM people",
                "operator NOT requires a BOOLEAN operand, found INT64",
            ),
            (
                "SELECT -name FROM people",
                "operator - requires a numeric operand, found UTF8",
            ),
            (
                "SELECT id AND active FROM people",
                "operator AND requires BOOLEAN operands, found INT64 and BOOLEAN",
            ),
            (
                "SELECT 'a' + NULL",
                "operator + cannot be applied to UTF8 and NULL",
            ),
        ] {
            let e = err(sql);
            assert_eq!(e.kind, ErrorKind::Type, "{sql}");
            assert_eq!(e.message, msg, "{sql}");
            assert!(e.position.is_some(), "{sql}");
        }
    }

    #[test]
    fn null_typing() {
        assert_eq!(
            schema_of(
                "SELECT NULL + 1, NULL + 1.5, NULL + NULL, NOT NULL, NULL = 'x', NULL AND TRUE"
            ),
            vec![
                ("NULL + 1".into(), DataType::Int64, true),
                ("NULL + 1.5".into(), DataType::Float64, true),
                ("NULL + NULL".into(), DataType::Null, true),
                ("NOT NULL".into(), DataType::Boolean, true),
                ("NULL = 'x'".into(), DataType::Boolean, true),
                ("NULL AND TRUE".into(), DataType::Boolean, true),
            ]
        );
        // WHERE NULL is allowed (and selects nothing).
        plan("SELECT 1 WHERE NULL");
    }

    #[test]
    fn order_by_resolution() {
        // By position, by output name, by input column not selected.
        let keys = |sql: &str| -> Vec<String> {
            let mut p = &plan(sql);
            while let Some(i) = p.input() {
                if let LogicalPlan::Sort { keys, .. } = p {
                    return keys.iter().map(|k| k.to_string()).collect();
                }
                p = i;
            }
            vec![]
        };
        assert_eq!(
            keys("SELECT id, score * 2 AS d FROM people ORDER BY 2, d DESC, name"),
            vec![
                "(score * 2) ASC NULLS LAST",
                "(score * 2) DESC NULLS FIRST",
                "name ASC NULLS LAST"
            ]
        );
        // An alias shadows an input column of the same name.
        assert_eq!(
            keys("SELECT -id AS id FROM people ORDER BY id"),
            vec!["(- id) ASC NULLS LAST"]
        );
        // A qualified name always refers to the input column.
        assert_eq!(
            keys("SELECT -id AS id FROM people ORDER BY people.id"),
            vec!["id ASC NULLS LAST"]
        );
        // Identical duplicates are not ambiguous.
        assert_eq!(
            keys("SELECT *, id FROM people ORDER BY id NULLS FIRST"),
            vec!["id ASC NULLS FIRST"]
        );
        assert_eq!(
            keys("SELECT id FROM people ORDER BY id + 1 DESC NULLS LAST"),
            vec!["(id + 1) DESC NULLS LAST"]
        );

        let e = err("SELECT id AS x, name AS x FROM people ORDER BY x");
        assert_eq!(e.kind, ErrorKind::AmbiguousColumn);
        let e = err("SELECT id FROM people ORDER BY 2");
        assert_eq!(e.kind, ErrorKind::UnknownColumn);
        assert_eq!(
            e.message,
            "ORDER BY position 2 is not in the select list (it has 1 column)"
        );
        let e = err("SELECT id FROM people ORDER BY 0");
        assert_eq!(e.kind, ErrorKind::UnknownColumn);
        let e = err("SELECT id FROM people ORDER BY missing");
        assert_eq!(e.kind, ErrorKind::UnknownColumn);
    }
}
