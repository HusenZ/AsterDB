//! Logical query plans.
//!
//! A [`LogicalPlan`] is a tree of relational operators. Each operator has
//! one input (except the leaves), a fixed output [`Schema`], and typed,
//! bound expressions. The [`binder`] builds plans from the AST; the
//! executor turns them into physical operators.
//!
//! A `SELECT` is planned in this fixed shape (operators that the query does
//! not need are omitted):
//!
//! ```text
//! Projection          select list: evaluated only for returned rows
//!   Limit             LIMIT n
//!     Offset          OFFSET n
//!       Sort          ORDER BY keys, over the input columns
//!         Filter      WHERE predicate
//!           Scan      FROM table   (or SingleRow without FROM)
//! ```

pub mod binder;

use crate::ast::write_identifier;
use crate::expressions::BoundExpr;
use crate::storage::Table;
use crate::types::Schema;
use std::fmt::{self, Write as _};
use std::sync::Arc;

pub use binder::{bind_select, bind_statement};

/// A sort key: an expression over the input row and its direction.
#[derive(Debug, Clone, PartialEq)]
pub struct SortKey {
    pub expr: BoundExpr,
    pub descending: bool,
    pub nulls_first: bool,
}

impl fmt::Display for SortKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} NULLS {}",
            self.expr,
            if self.descending { "DESC" } else { "ASC" },
            if self.nulls_first { "FIRST" } else { "LAST" }
        )
    }
}

/// A logical operator tree.
#[derive(Debug, Clone)]
pub enum LogicalPlan {
    /// Reads every row of a table, in storage order.
    Scan {
        table: Arc<Table>,
        /// The alias, if the query gave one.
        alias: Option<String>,
        schema: Arc<Schema>,
    },
    /// Produces a single row with no columns (a SELECT without FROM).
    SingleRow { schema: Arc<Schema> },
    /// Keeps the rows for which `predicate` is TRUE (not FALSE or NULL).
    Filter {
        input: Box<LogicalPlan>,
        predicate: BoundExpr,
    },
    /// Computes one output column per expression.
    Projection {
        input: Box<LogicalPlan>,
        exprs: Vec<BoundExpr>,
        schema: Arc<Schema>,
    },
    /// Orders rows by the keys, lexicographically. The sort is stable, so
    /// rows with equal keys keep their input order.
    Sort {
        input: Box<LogicalPlan>,
        keys: Vec<SortKey>,
    },
    /// Discards the first `offset` rows.
    Offset {
        input: Box<LogicalPlan>,
        offset: u64,
    },
    /// Passes at most `limit` rows.
    Limit { input: Box<LogicalPlan>, limit: u64 },
}

impl LogicalPlan {
    /// The schema of the rows this operator produces.
    pub fn schema(&self) -> Arc<Schema> {
        match self {
            LogicalPlan::Scan { schema, .. }
            | LogicalPlan::SingleRow { schema }
            | LogicalPlan::Projection { schema, .. } => schema.clone(),
            LogicalPlan::Filter { input, .. }
            | LogicalPlan::Sort { input, .. }
            | LogicalPlan::Offset { input, .. }
            | LogicalPlan::Limit { input, .. } => input.schema(),
        }
    }

    pub fn input(&self) -> Option<&LogicalPlan> {
        match self {
            LogicalPlan::Scan { .. } | LogicalPlan::SingleRow { .. } => None,
            LogicalPlan::Filter { input, .. }
            | LogicalPlan::Projection { input, .. }
            | LogicalPlan::Sort { input, .. }
            | LogicalPlan::Offset { input, .. }
            | LogicalPlan::Limit { input, .. } => Some(input),
        }
    }

    /// The operator's name.
    pub fn name(&self) -> &'static str {
        match self {
            LogicalPlan::Scan { .. } => "Scan",
            LogicalPlan::SingleRow { .. } => "SingleRow",
            LogicalPlan::Filter { .. } => "Filter",
            LogicalPlan::Projection { .. } => "Projection",
            LogicalPlan::Sort { .. } => "Sort",
            LogicalPlan::Offset { .. } => "Offset",
            LogicalPlan::Limit { .. } => "Limit",
        }
    }

    /// One-line description of this operator, without its input.
    pub fn describe(&self) -> String {
        let mut s = format!("{}: ", self.name());
        match self {
            LogicalPlan::Scan { table, alias, .. } => {
                let _ = write_identifier(&mut s, table.name());
                if let Some(a) = alias {
                    s.push_str(" AS ");
                    let _ = write_identifier(&mut s, a);
                }
                let _ = write!(s, " rows={}", table.num_rows());
            }
            LogicalPlan::SingleRow { .. } => s.push_str("1 row, no columns"),
            LogicalPlan::Filter { predicate, .. } => {
                let _ = write!(s, "{predicate}");
            }
            LogicalPlan::Projection { exprs, schema, .. } => {
                for (i, (e, field)) in exprs.iter().zip(&schema.fields).enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    let text = e.to_string();
                    s.push_str(&text);
                    let mut name = String::new();
                    let _ = write_identifier(&mut name, &field.name);
                    if name != text {
                        s.push_str(" AS ");
                        s.push_str(&name);
                    }
                }
            }
            LogicalPlan::Sort { keys, .. } => {
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        s.push_str(", ");
                    }
                    let _ = write!(s, "{k}");
                }
            }
            LogicalPlan::Offset { offset, .. } => {
                let _ = write!(s, "{offset}");
            }
            LogicalPlan::Limit { limit, .. } => {
                let _ = write!(s, "{limit}");
            }
        }
        s
    }

    /// The indented plan tree, one operator per line, root first.
    ///
    /// ```text
    /// Projection: name, (score * 2) AS double_score
    ///   Limit: 10
    ///     Sort: score DESC NULLS FIRST
    ///       Filter: (score > 1.5)
    ///         Scan: people rows=1000
    /// ```
    pub fn explain(&self) -> String {
        self.explain_lines(false).join("\n")
    }

    /// Like [`explain`](Self::explain), with each operator's output schema.
    pub fn explain_verbose(&self) -> String {
        self.explain_lines(true).join("\n")
    }

    /// The plan as lines (the rows of an `EXPLAIN` result).
    pub fn explain_lines(&self, verbose: bool) -> Vec<String> {
        let mut lines = Vec::new();
        let mut node = Some(self);
        let mut depth = 0;
        while let Some(n) = node {
            let mut line = format!("{}{}", "  ".repeat(depth), n.describe());
            if verbose {
                let _ = write!(line, " schema={}", n.schema());
            }
            lines.push(line);
            node = n.input();
            depth += 1;
        }
        lines
    }
}

impl fmt::Display for LogicalPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.explain())
    }
}
