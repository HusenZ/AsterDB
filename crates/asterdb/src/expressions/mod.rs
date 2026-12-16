//! Bound, typed expressions.
//!
//! The binder turns AST expressions into [`BoundExpr`]s: column names are
//! replaced by column indexes into the operator's input row, and every node
//! carries its result type and nullability. [`eval`] evaluates them.

pub mod eval;

pub use crate::ast::{BinaryOp, UnaryOp};
use crate::types::{DataType, Value, format_float};
use std::fmt;

/// A typed expression over the columns of an input row.
#[derive(Debug, Clone, PartialEq)]
pub struct BoundExpr {
    pub kind: BoundExprKind,
    pub data_type: DataType,
    /// Whether the expression can evaluate to NULL.
    pub nullable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BoundExprKind {
    /// The value of input column `index`. `name` is for display only.
    Column {
        index: usize,
        name: String,
    },
    Literal(Value),
    Unary {
        op: UnaryOp,
        operand: Box<BoundExpr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<BoundExpr>,
        right: Box<BoundExpr>,
    },
    IsNull {
        operand: Box<BoundExpr>,
        negated: bool,
    },
}

impl BoundExpr {
    pub fn column(
        index: usize,
        name: impl Into<String>,
        data_type: DataType,
        nullable: bool,
    ) -> Self {
        BoundExpr {
            kind: BoundExprKind::Column {
                index,
                name: name.into(),
            },
            data_type,
            nullable,
        }
    }

    pub fn literal(value: Value) -> Self {
        BoundExpr {
            data_type: value.data_type(),
            nullable: value.is_null(),
            kind: BoundExprKind::Literal(value),
        }
    }

    /// The column index, if this is a plain column reference.
    pub fn as_column(&self) -> Option<usize> {
        match self.kind {
            BoundExprKind::Column { index, .. } => Some(index),
            _ => None,
        }
    }

    /// Calls `f` on the index of every column the expression reads.
    pub fn visit_columns(&self, f: &mut impl FnMut(usize)) {
        match &self.kind {
            BoundExprKind::Column { index, .. } => f(*index),
            BoundExprKind::Literal(_) => {}
            BoundExprKind::Unary { operand, .. } | BoundExprKind::IsNull { operand, .. } => {
                operand.visit_columns(f)
            }
            BoundExprKind::Binary { left, right, .. } => {
                left.visit_columns(f);
                right.visit_columns(f);
            }
        }
    }
}

/// Writes a literal value as SQL.
pub fn write_value_sql(f: &mut impl fmt::Write, v: &Value) -> fmt::Result {
    match v {
        Value::Null => f.write_str("NULL"),
        Value::Boolean(true) => f.write_str("TRUE"),
        Value::Boolean(false) => f.write_str("FALSE"),
        Value::Int64(i) => write!(f, "{i}"),
        Value::Float64(x) => f.write_str(&format_float(*x)),
        Value::Utf8(s) => crate::ast::write_string_literal(f, s),
    }
}

impl fmt::Display for BoundExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            BoundExprKind::Column { name, .. } => crate::ast::write_identifier(f, name),
            BoundExprKind::Literal(v) => write_value_sql(f, v),
            BoundExprKind::Unary { op, operand } => write!(f, "({op} {operand})"),
            BoundExprKind::Binary { op, left, right } => write!(f, "({left} {op} {right})"),
            BoundExprKind::IsNull { operand, negated } => {
                let not = if *negated { " NOT" } else { "" };
                write!(f, "({operand} IS{not} NULL)")
            }
        }
    }
}
