//! Expression evaluation over a single row.
//!
//! Semantics (documented in `docs/TYPES_AND_NULLS.md`):
//!
//! * **NULL propagation.** Arithmetic, comparisons, unary `-`/`+` and `NOT`
//!   return NULL when any operand is NULL.
//! * **Three-valued logic.** `AND` is FALSE if either side is FALSE, else
//!   NULL if either side is NULL, else TRUE. `OR` is TRUE if either side is
//!   TRUE, else NULL if either side is NULL, else FALSE.
//! * **Evaluation order.** Operands are evaluated left to right. `AND` does
//!   not evaluate its right operand when the left is FALSE, and `OR` when
//!   the left is TRUE; every other operator evaluates both operands, even
//!   if the left one is NULL. The order matters only for which error (if
//!   any) a query reports, and it makes that deterministic.
//! * **INT64 arithmetic** is checked: overflow is an error. `/` truncates
//!   toward zero; `%` takes the sign of the dividend. Division or remainder
//!   by zero is an error.
//! * **Mixed INT64/FLOAT64** arithmetic converts the integer to the nearest
//!   FLOAT64 (ties to even) and computes in FLOAT64.
//! * **FLOAT64** division by zero (including `-0.0`) is an error, and so is
//!   a result that is not finite. Values therefore never become NaN or
//!   infinite.
//! * **Comparisons** use exact numeric comparison across INT64 and FLOAT64.
//! * `IS [NOT] NULL` is never NULL.

use crate::error::{Error, ErrorKind, Result};
use crate::expressions::{BinaryOp, BoundExpr, BoundExprKind, UnaryOp};
use crate::types::{Value, compare_values};
use std::cmp::Ordering;

/// Evaluates `expr` against `row`.
pub fn evaluate(expr: &BoundExpr, row: &[Value]) -> Result<Value> {
    match &expr.kind {
        BoundExprKind::Column { index, name } => row.get(*index).cloned().ok_or_else(|| {
            internal(format!(
                "column `{name}` (index {index}) is outside a row of {} values",
                row.len()
            ))
        }),
        BoundExprKind::Literal(v) => Ok(v.clone()),
        BoundExprKind::Unary { op, operand } => unary(*op, evaluate(operand, row)?),
        BoundExprKind::IsNull { operand, negated } => {
            let v = evaluate(operand, row)?;
            Ok(Value::Boolean(v.is_null() != *negated))
        }
        BoundExprKind::Binary { op, left, right } => match op {
            BinaryOp::And => {
                let l = as_bool(evaluate(left, row)?)?;
                if l == Some(false) {
                    return Ok(Value::Boolean(false));
                }
                let r = as_bool(evaluate(right, row)?)?;
                Ok(match (l, r) {
                    (_, Some(false)) => Value::Boolean(false),
                    (Some(true), Some(true)) => Value::Boolean(true),
                    _ => Value::Null,
                })
            }
            BinaryOp::Or => {
                let l = as_bool(evaluate(left, row)?)?;
                if l == Some(true) {
                    return Ok(Value::Boolean(true));
                }
                let r = as_bool(evaluate(right, row)?)?;
                Ok(match (l, r) {
                    (_, Some(true)) => Value::Boolean(true),
                    (Some(false), Some(false)) => Value::Boolean(false),
                    _ => Value::Null,
                })
            }
            op => {
                let l = evaluate(left, row)?;
                let r = evaluate(right, row)?;
                binary(*op, &l, &r)
            }
        },
    }
}

/// Evaluates a predicate: TRUE keeps the row; FALSE and NULL discard it.
pub fn evaluate_predicate(expr: &BoundExpr, row: &[Value]) -> Result<bool> {
    Ok(as_bool(evaluate(expr, row)?)? == Some(true))
}

fn internal(msg: String) -> Error {
    Error::new(ErrorKind::Internal, msg)
}

fn as_bool(v: Value) -> Result<Option<bool>> {
    match v {
        Value::Boolean(b) => Ok(Some(b)),
        Value::Null => Ok(None),
        other => Err(internal(format!(
            "expected a BOOLEAN value, found {}",
            other.data_type()
        ))),
    }
}

fn unary(op: UnaryOp, v: Value) -> Result<Value> {
    match (op, v) {
        (_, Value::Null) => Ok(Value::Null),
        (UnaryOp::Not, Value::Boolean(b)) => Ok(Value::Boolean(!b)),
        (UnaryOp::Plus, v @ (Value::Int64(_) | Value::Float64(_))) => Ok(v),
        (UnaryOp::Minus, Value::Int64(i)) => i
            .checked_neg()
            .map(Value::Int64)
            .ok_or_else(|| int_overflow(&format!("-({i})"))),
        (UnaryOp::Minus, Value::Float64(f)) => Ok(Value::Float64(-f)),
        (op, v) => Err(internal(format!(
            "operator {op} applied to {}",
            v.data_type()
        ))),
    }
}

fn int_overflow(what: &str) -> Error {
    Error::new(
        ErrorKind::Overflow,
        format!("INT64 overflow: {what} is out of range"),
    )
}

fn division_by_zero(what: String) -> Error {
    Error::new(ErrorKind::DivisionByZero, format!("cannot compute {what}"))
}

/// Applies a non-logical binary operator to two evaluated operands.
pub fn binary(op: BinaryOp, l: &Value, r: &Value) -> Result<Value> {
    if l.is_null() || r.is_null() {
        return Ok(Value::Null);
    }
    if op.is_comparison() {
        let ord = compare_values(l, r).ok_or_else(|| {
            internal(format!(
                "cannot compare {} with {}",
                l.data_type(),
                r.data_type()
            ))
        })?;
        let b = match op {
            BinaryOp::Eq => ord == Ordering::Equal,
            BinaryOp::NotEq => ord != Ordering::Equal,
            BinaryOp::Lt => ord == Ordering::Less,
            BinaryOp::LtEq => ord != Ordering::Greater,
            BinaryOp::Gt => ord == Ordering::Greater,
            BinaryOp::GtEq => ord != Ordering::Less,
            _ => unreachable!("comparison"),
        };
        return Ok(Value::Boolean(b));
    }
    match (l, r) {
        (Value::Int64(a), Value::Int64(b)) => int_arithmetic(op, *a, *b),
        (Value::Int64(_) | Value::Float64(_), Value::Int64(_) | Value::Float64(_)) => {
            float_arithmetic(op, to_f64(l), to_f64(r))
        }
        _ => Err(internal(format!(
            "operator {op} applied to {} and {}",
            l.data_type(),
            r.data_type()
        ))),
    }
}

fn to_f64(v: &Value) -> f64 {
    match v {
        Value::Int64(i) => *i as f64,
        Value::Float64(f) => *f,
        _ => unreachable!("numeric"),
    }
}

fn int_arithmetic(op: BinaryOp, a: i64, b: i64) -> Result<Value> {
    let overflow = || int_overflow(&format!("{a} {op} {b}"));
    let v = match op {
        BinaryOp::Add => a.checked_add(b).ok_or_else(overflow)?,
        BinaryOp::Subtract => a.checked_sub(b).ok_or_else(overflow)?,
        BinaryOp::Multiply => a.checked_mul(b).ok_or_else(overflow)?,
        BinaryOp::Divide => {
            if b == 0 {
                return Err(division_by_zero(format!("{a} / 0")));
            }
            a.checked_div(b).ok_or_else(overflow)?
        }
        BinaryOp::Modulo => {
            if b == 0 {
                return Err(division_by_zero(format!("{a} % 0")));
            }
            // i64::MIN % -1 is mathematically 0; `%` would overflow.
            a.wrapping_rem(b)
        }
        _ => return Err(internal(format!("operator {op} on INT64"))),
    };
    Ok(Value::Int64(v))
}

fn float_arithmetic(op: BinaryOp, a: f64, b: f64) -> Result<Value> {
    let v = match op {
        BinaryOp::Add => a + b,
        BinaryOp::Subtract => a - b,
        BinaryOp::Multiply => a * b,
        BinaryOp::Divide => {
            if b == 0.0 {
                return Err(division_by_zero(format!(
                    "{} / {}",
                    crate::types::format_float(a),
                    crate::types::format_float(b)
                )));
            }
            a / b
        }
        _ => return Err(internal(format!("operator {op} on FLOAT64"))),
    };
    if !v.is_finite() {
        return Err(Error::new(
            ErrorKind::Overflow,
            format!(
                "FLOAT64 overflow: {} {op} {} is out of range",
                crate::types::format_float(a),
                crate::types::format_float(b)
            ),
        ));
    }
    Ok(Value::Float64(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::logical::{LogicalPlan, bind_select};
    use crate::sql::parse_statement;
    use crate::storage::Table;
    use crate::types::{DataType, Field, Schema};

    /// Binds `SELECT <expr> FROM t` over a table with columns
    /// i INT64, f FLOAT64, s UTF8, b BOOLEAN, n INT64 (and evaluates on
    /// the row `values`).
    fn eval_with(expr: &str, values: Vec<Value>) -> Result<Value> {
        let schema = Schema::new(vec![
            Field::nullable("i", DataType::Int64),
            Field::nullable("f", DataType::Float64),
            Field::nullable("s", DataType::Utf8),
            Field::nullable("b", DataType::Boolean),
            Field::nullable("n", DataType::Int64),
        ]);
        let mut c = Catalog::new();
        c.register(Table::new("t", schema, vec![]).unwrap())
            .unwrap();
        let stmt = parse_statement(&format!("SELECT {expr} FROM t")).unwrap();
        let crate::ast::Statement::Select(sel) = stmt else {
            panic!()
        };
        let plan = bind_select(&c, &sel)?;
        let LogicalPlan::Projection { exprs, .. } = plan else {
            panic!()
        };
        evaluate(&exprs[0], &values)
    }

    fn row() -> Vec<Value> {
        vec![
            Value::Int64(7),
            Value::Float64(2.5),
            Value::Utf8("abc".into()),
            Value::Boolean(true),
            Value::Null,
        ]
    }

    fn ev(expr: &str) -> Value {
        eval_with(expr, row()).unwrap()
    }

    fn ev_err(expr: &str) -> ErrorKind {
        eval_with(expr, row()).unwrap_err().kind
    }

    #[test]
    fn arithmetic() {
        assert_eq!(ev("i + 1"), Value::Int64(8));
        assert_eq!(ev("i - 10"), Value::Int64(-3));
        assert_eq!(ev("i * 3"), Value::Int64(21));
        assert_eq!(ev("i / 2"), Value::Int64(3));
        assert_eq!(ev("-i / 2"), Value::Int64(-3), "truncates toward zero");
        assert_eq!(ev("i % 3"), Value::Int64(1));
        assert_eq!(ev("-i % 3"), Value::Int64(-1), "sign of the dividend");
        assert_eq!(ev("i % -3"), Value::Int64(1));
        assert_eq!(ev("i + f"), Value::Float64(9.5));
        assert_eq!(ev("i / 2.0"), Value::Float64(3.5));
        assert_eq!(ev("f * 2"), Value::Float64(5.0));
        assert_eq!(ev("-f"), Value::Float64(-2.5));
        assert_eq!(ev("+i"), Value::Int64(7));
        assert_eq!(ev("1 + 2 * 3 - 4 / 2"), Value::Int64(5));
        assert_eq!(ev("(1 + 2) * 3"), Value::Int64(9));
        assert_eq!(ev("-9223372036854775808 % -1"), Value::Int64(0));
        // 2^53 + 1 does not exist as a float: rounds to nearest even.
        assert_eq!(
            ev("9007199254740993 + 0.0"),
            Value::Float64(9007199254740992.0)
        );
    }

    #[test]
    fn arithmetic_errors() {
        assert_eq!(ev_err("i / 0"), ErrorKind::DivisionByZero);
        assert_eq!(ev_err("i % 0"), ErrorKind::DivisionByZero);
        assert_eq!(ev_err("f / 0"), ErrorKind::DivisionByZero);
        assert_eq!(ev_err("f / -0.0"), ErrorKind::DivisionByZero);
        assert_eq!(ev_err("9223372036854775807 + 1"), ErrorKind::Overflow);
        assert_eq!(ev_err("-9223372036854775808 - 1"), ErrorKind::Overflow);
        assert_eq!(ev_err("4611686018427387904 * 2"), ErrorKind::Overflow);
        assert_eq!(ev_err("-9223372036854775808 / -1"), ErrorKind::Overflow);
        assert_eq!(ev_err("-(-9223372036854775808)"), ErrorKind::Overflow);
        assert_eq!(ev_err("1e308 * 10"), ErrorKind::Overflow);
        assert_eq!(ev_err("-1e308 - 1e308"), ErrorKind::Overflow);
        let e = eval_with("i / 0", row()).unwrap_err();
        assert_eq!(e.message, "cannot compute 7 / 0");
        let e = eval_with("i % 0", row()).unwrap_err();
        assert_eq!(e.message, "cannot compute 7 % 0");
        let e = eval_with("f / -0.0", row()).unwrap_err();
        assert_eq!(e.message, "cannot compute 2.5 / -0.0");
        let e = eval_with("9223372036854775807 + i", row()).unwrap_err();
        assert_eq!(
            e.message,
            "INT64 overflow: 9223372036854775807 + 7 is out of range"
        );
    }

    #[test]
    fn null_propagation() {
        for e in [
            "n + 1",
            "1 - n",
            "n * f",
            "n / 0",
            "f / n",
            "n % 2",
            "-n",
            "n = 1",
            "n <> n",
            "n < 1",
            "NULL >= 'a'",
            "NOT (n = 1)",
            "NULL + NULL",
        ] {
            assert_eq!(ev(e), Value::Null, "{e}");
        }
        assert_eq!(ev("n IS NULL"), Value::Boolean(true));
        assert_eq!(ev("n IS NOT NULL"), Value::Boolean(false));
        assert_eq!(ev("i IS NULL"), Value::Boolean(false));
        assert_eq!(ev("NULL IS NULL"), Value::Boolean(true));
        assert_eq!(ev("(n + 1) IS NULL"), Value::Boolean(true));
    }

    #[test]
    fn three_valued_logic() {
        let cases = [
            ("TRUE", "TRUE", Some(true), Some(true)),
            ("TRUE", "FALSE", Some(false), Some(true)),
            ("TRUE", "NULL", None, Some(true)),
            ("FALSE", "TRUE", Some(false), Some(true)),
            ("FALSE", "FALSE", Some(false), Some(false)),
            ("FALSE", "NULL", Some(false), None),
            ("NULL", "TRUE", None, Some(true)),
            ("NULL", "FALSE", Some(false), None),
            ("NULL", "NULL", None, None),
        ];
        let v = |b: Option<bool>| b.map_or(Value::Null, Value::Boolean);
        for (l, r, and, or) in cases {
            assert_eq!(ev(&format!("{l} AND {r}")), v(and), "{l} AND {r}");
            assert_eq!(ev(&format!("{l} OR {r}")), v(or), "{l} OR {r}");
        }
        assert_eq!(ev("NOT TRUE"), Value::Boolean(false));
        assert_eq!(ev("NOT NULL"), Value::Null);
        assert_eq!(ev("NOT b"), Value::Boolean(false));
    }

    #[test]
    fn evaluation_order_and_short_circuit() {
        // The right operand is skipped only when the left decides the result.
        assert_eq!(ev("FALSE AND i / 0 = 1"), Value::Boolean(false));
        assert_eq!(ev("TRUE OR i / 0 = 1"), Value::Boolean(true));
        assert_eq!(ev_err("NULL AND i / 0 = 1"), ErrorKind::DivisionByZero);
        assert_eq!(ev_err("TRUE AND i / 0 = 1"), ErrorKind::DivisionByZero);
        assert_eq!(ev_err("NULL OR i / 0 = 1"), ErrorKind::DivisionByZero);
        // Arithmetic evaluates both sides even when the left is NULL.
        assert_eq!(ev_err("n + i / 0"), ErrorKind::DivisionByZero);
        // Left to right: the first error wins.
        assert_eq!(
            ev_err("(9223372036854775807 + i) + i / 0"),
            ErrorKind::Overflow
        );
        assert_eq!(
            ev_err("i / 0 + (9223372036854775807 + i)"),
            ErrorKind::DivisionByZero
        );
    }

    #[test]
    fn comparisons() {
        assert_eq!(ev("i = 7"), Value::Boolean(true));
        assert_eq!(ev("i = 7.0"), Value::Boolean(true));
        assert_eq!(ev("i < 7.5"), Value::Boolean(true));
        assert_eq!(ev("i <> 7"), Value::Boolean(false));
        assert_eq!(ev("f >= 2.5"), Value::Boolean(true));
        assert_eq!(ev("f > i"), Value::Boolean(false));
        assert_eq!(ev("s = 'abc'"), Value::Boolean(true));
        assert_eq!(ev("s < 'abd'"), Value::Boolean(true));
        assert_eq!(ev("s > 'ABC'"), Value::Boolean(true), "code point order");
        assert_eq!(ev("'' < 'a'"), Value::Boolean(true));
        assert_eq!(ev("b = TRUE"), Value::Boolean(true));
        assert_eq!(ev("FALSE < TRUE"), Value::Boolean(true));
        assert_eq!(ev("0.0 = -0.0"), Value::Boolean(true));
        assert_eq!(
            ev("9007199254740993 > 9007199254740992.0"),
            Value::Boolean(true),
            "exact int/float comparison"
        );
        assert_eq!(ev("i <= 7 AND i >= 7"), Value::Boolean(true));
    }
}
