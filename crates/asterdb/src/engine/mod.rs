//! The query engine: the public entry point to AsterDB.
//!
//! ```
//! use asterdb::{DataType, Engine, Field, Schema, Value};
//!
//! let mut engine = Engine::new();
//! engine
//!     .register_table(
//!         "people",
//!         Schema::new(vec![
//!             Field::new("id", DataType::Int64, false),
//!             Field::nullable("name", DataType::Utf8),
//!         ]),
//!         vec![
//!             vec![Value::Int64(1), Value::from("ada")],
//!             vec![Value::Int64(2), Value::Null],
//!         ],
//!     )
//!     .unwrap();
//!
//! let result = engine.execute("SELECT name FROM people WHERE id = 1").unwrap();
//! assert_eq!(result.rows, vec![vec![Value::from("ada")]]);
//!
//! println!("{}", engine.explain("SELECT name FROM people WHERE id = 1").unwrap());
//! // Projection: name
//! //   Filter: (id = 1)
//! //     Scan: people rows=2
//! ```

pub mod csv;
pub mod format;
pub mod sample;

use crate::ast::Statement;
use crate::catalog::{Catalog, TableInfo};
use crate::error::Result;
use crate::execution::{self, OperatorMetrics};
use crate::logical::LogicalPlan;
use crate::logical::binder::{BoundStatement, bind_statement};
use crate::sql::{parse_statement, parse_statements};
use crate::storage::{RecordBatch, Row, Table};
use crate::types::{DataType, Field, Schema, Value};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a statement produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultKind {
    /// Rows of a SELECT.
    Rows,
    /// The plan text of an EXPLAIN, one line per row in a `plan` column.
    Explain,
}

/// Timings and counters of one statement.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct QueryMetrics {
    /// Tokenising and parsing.
    pub parse: Duration,
    /// Binding: name resolution, type checking and logical plan construction.
    pub plan: Duration,
    /// Building the physical operators and running them to completion.
    pub execute: Duration,
    pub rows_scanned: u64,
    pub rows_returned: u64,
    /// Rows produced by each operator, root first.
    pub operators: Vec<OperatorMetrics>,
}

/// The result of one statement.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    pub kind: ResultKind,
    pub schema: Arc<Schema>,
    pub rows: Vec<Row>,
    pub metrics: QueryMetrics,
}

impl QueryResult {
    pub fn num_rows(&self) -> usize {
        self.rows.len()
    }

    pub fn column_names(&self) -> Vec<&str> {
        self.schema.names()
    }

    /// The result as a record batch (schema and rows).
    pub fn to_batch(&self) -> RecordBatch {
        RecordBatch::new(self.schema.clone(), self.rows.clone())
    }

    /// A boxed text table, e.g. for printing.
    pub fn to_table_string(&self) -> String {
        format::to_table(&self.to_batch())
    }
}

/// An AsterDB instance: a catalog of in-memory tables and a SQL interface.
#[derive(Debug, Default)]
pub struct Engine {
    catalog: Catalog,
}

impl Engine {
    pub fn new() -> Engine {
        Engine::default()
    }

    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Registers a table built from a schema and rows. The data is validated
    /// (see [`Table::new`]). Fails if the name is taken.
    pub fn register_table(
        &mut self,
        name: impl Into<String>,
        schema: Schema,
        rows: Vec<Row>,
    ) -> Result<()> {
        self.catalog.register(Table::new(name, schema, rows)?)
    }

    /// Registers an already built table. Fails if the name is taken.
    pub fn register(&mut self, table: Table) -> Result<()> {
        self.catalog.register(table)
    }

    /// Registers a table, replacing any table of the same name.
    pub fn register_or_replace(&mut self, table: Table) -> bool {
        self.catalog.register_or_replace(table)
    }

    /// Loads a CSV file (see [`csv`] for the format) as table `name`.
    pub fn register_csv(&mut self, name: &str, path: impl AsRef<Path>) -> Result<()> {
        self.catalog
            .register(csv::read_csv_file(name, path.as_ref())?)
    }

    /// Parses CSV text as table `name`.
    pub fn register_csv_str(&mut self, name: &str, text: &str) -> Result<()> {
        self.catalog.register(csv::read_csv(name, text)?)
    }

    pub fn drop_table(&mut self, name: &str) -> Result<()> {
        self.catalog.drop_table(name)
    }

    pub fn table_names(&self) -> Vec<String> {
        self.catalog.table_names()
    }

    pub fn describe_table(&self, name: &str) -> Result<TableInfo> {
        self.catalog.describe(name)
    }

    /// Executes exactly one SQL statement (a trailing `;` is allowed).
    pub fn execute(&self, sql: &str) -> Result<QueryResult> {
        let start = Instant::now();
        let statement = parse_statement(sql)?;
        let parse = start.elapsed();
        let mut result = self.execute_statement(&statement)?;
        result.metrics.parse = parse;
        Ok(result)
    }

    /// Executes `;`-separated statements in order, stopping at the first
    /// error. The whole text is parsed before anything runs.
    pub fn execute_script(&self, sql: &str) -> Result<Vec<QueryResult>> {
        parse_statements(sql)?
            .iter()
            .map(|s| self.execute_statement(s))
            .collect()
    }

    /// Binds and executes a parsed statement.
    pub fn execute_statement(&self, statement: &Statement) -> Result<QueryResult> {
        let start = Instant::now();
        let bound = bind_statement(&self.catalog, statement)?;
        let plan_time = start.elapsed();
        match bound {
            BoundStatement::Explain(plan) => {
                let rows = plan
                    .explain_lines(false)
                    .into_iter()
                    .map(|l| vec![Value::Utf8(l)])
                    .collect();
                Ok(QueryResult {
                    kind: ResultKind::Explain,
                    schema: Arc::new(Schema::new(vec![Field::new("plan", DataType::Utf8, false)])),
                    rows,
                    metrics: QueryMetrics {
                        plan: plan_time,
                        ..QueryMetrics::default()
                    },
                })
            }
            BoundStatement::Query(plan) => {
                let start = Instant::now();
                let (batch, m) = execution::execute(&plan)?;
                Ok(QueryResult {
                    kind: ResultKind::Rows,
                    schema: batch.schema,
                    rows: batch.rows,
                    metrics: QueryMetrics {
                        parse: Duration::ZERO,
                        plan: plan_time,
                        execute: start.elapsed(),
                        rows_scanned: m.rows_scanned,
                        rows_returned: m.rows_returned,
                        operators: m.operators,
                    },
                })
            }
        }
    }

    /// The logical plan of a SELECT (or of the SELECT inside an EXPLAIN),
    /// without executing it.
    pub fn logical_plan(&self, sql: &str) -> Result<LogicalPlan> {
        match bind_statement(&self.catalog, &parse_statement(sql)?)? {
            BoundStatement::Query(p) | BoundStatement::Explain(p) => Ok(p),
        }
    }

    /// The EXPLAIN text of a query.
    pub fn explain(&self, sql: &str) -> Result<String> {
        Ok(self.logical_plan(sql)?.explain())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;

    fn engine() -> Engine {
        let mut e = Engine::new();
        e.register_csv_str(
            "people",
            "id:int64 not null,name:utf8,age:int64\n1,ada,36\n2,bob,\n3,cy,25\n",
        )
        .unwrap();
        e
    }

    #[test]
    fn end_to_end() {
        let e = engine();
        let r = e
            .execute("SELECT name, age + 1 AS next FROM people WHERE age IS NOT NULL ORDER BY age;")
            .unwrap();
        assert_eq!(r.kind, ResultKind::Rows);
        assert_eq!(r.column_names(), vec!["name", "next"]);
        assert_eq!(
            r.rows,
            vec![vec!["cy".into(), 26.into()], vec!["ada".into(), 37.into()]]
        );
        assert_eq!(r.metrics.rows_scanned, 3);
        assert_eq!(r.metrics.rows_returned, 2);
    }

    #[test]
    fn explain_statement_and_api() {
        let e = engine();
        let r = e
            .execute("EXPLAIN SELECT id FROM people WHERE age > 30")
            .unwrap();
        assert_eq!(r.kind, ResultKind::Explain);
        assert_eq!(r.column_names(), vec!["plan"]);
        assert_eq!(
            r.rows,
            vec![
                vec!["Projection: id".into()],
                vec!["  Filter: (age > 30)".into()],
                vec!["    Scan: people rows=3".into()],
            ]
        );
        assert_eq!(
            e.explain("SELECT id FROM people WHERE age > 30").unwrap(),
            "Projection: id\n  Filter: (age > 30)\n    Scan: people rows=3"
        );
        assert!(matches!(
            e.logical_plan("SELECT 1").unwrap(),
            LogicalPlan::Projection { .. }
        ));
    }

    #[test]
    fn scripts_stop_at_the_first_error() {
        let e = engine();
        let rs = e
            .execute_script("SELECT 1; SELECT id FROM people LIMIT 1;")
            .unwrap();
        assert_eq!(rs.len(), 2);
        let err = e
            .execute_script("SELECT 1; SELECT 1 / 0; SELECT 2")
            .unwrap_err();
        assert_eq!(err.kind, ErrorKind::DivisionByZero);
        let err = e.execute_script("SELECT 1; SELEC 2").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Syntax);
    }

    #[test]
    fn registration_errors() {
        let mut e = engine();
        let err = e.register_csv_str("people", "a\n1\n").unwrap_err();
        assert_eq!(err.kind, ErrorKind::DuplicateTable);
        let err = e.register_csv("x", "/definitely/not/here.csv").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Io);
        e.drop_table("people").unwrap();
        assert_eq!(
            e.execute("SELECT * FROM people").unwrap_err().kind,
            ErrorKind::UnknownTable
        );
    }
}
