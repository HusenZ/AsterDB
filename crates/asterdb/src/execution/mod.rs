//! Query execution.
//!
//! [`create_physical_plan`] turns a [`LogicalPlan`] into a tree of
//! [`Operator`]s, one per logical operator. [`execute`] pulls every row from
//! the root and returns the result together with per-operator metrics.

pub mod operators;

use crate::error::Result;
use crate::logical::LogicalPlan;
use crate::storage::RecordBatch;
pub use operators::{BoxedOperator, Operator};
use operators::{
    FilterExec, LimitExec, OffsetExec, ProjectionExec, ScanExec, SingleRowExec, SortExec,
};

/// Rows produced by one operator during a query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperatorMetrics {
    pub name: &'static str,
    /// A short description (table name, predicate, sort keys, ...).
    pub detail: String,
    pub rows_out: u64,
}

/// Metrics of one executed plan.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExecutionMetrics {
    /// Rows read from tables.
    pub rows_scanned: u64,
    /// Rows in the result.
    pub rows_returned: u64,
    /// Per-operator row counts, root first.
    pub operators: Vec<OperatorMetrics>,
}

/// Builds the physical operator tree for a logical plan.
pub fn create_physical_plan(plan: &LogicalPlan) -> BoxedOperator {
    match plan {
        LogicalPlan::Scan { table, .. } => Box::new(ScanExec::new(table.clone())),
        LogicalPlan::SingleRow { schema } => Box::new(SingleRowExec::new(schema.clone())),
        LogicalPlan::Filter { input, predicate } => Box::new(FilterExec::new(
            create_physical_plan(input),
            predicate.clone(),
        )),
        LogicalPlan::Projection {
            input,
            exprs,
            schema,
        } => Box::new(ProjectionExec::new(
            create_physical_plan(input),
            exprs.clone(),
            schema.clone(),
        )),
        LogicalPlan::Sort { input, keys } => {
            Box::new(SortExec::new(create_physical_plan(input), keys.clone()))
        }
        LogicalPlan::Offset { input, offset } => {
            Box::new(OffsetExec::new(create_physical_plan(input), *offset))
        }
        LogicalPlan::Limit { input, limit } => {
            Box::new(LimitExec::new(create_physical_plan(input), *limit))
        }
    }
}

/// Executes a plan to completion.
pub fn execute(plan: &LogicalPlan) -> Result<(RecordBatch, ExecutionMetrics)> {
    let mut root = create_physical_plan(plan);
    let mut rows = Vec::new();
    while let Some(row) = root.next()? {
        rows.push(row);
    }
    let mut operators = Vec::new();
    root.collect_metrics(&mut operators);
    let rows_scanned = operators
        .iter()
        .filter(|m| m.name == "Scan")
        .map(|m| m.rows_out)
        .sum();
    let metrics = ExecutionMetrics {
        rows_scanned,
        rows_returned: rows.len() as u64,
        operators,
    };
    Ok((RecordBatch::new(root.schema().clone(), rows), metrics))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Catalog;
    use crate::error::ErrorKind;
    use crate::logical::bind_select;
    use crate::sql::parse_statement;
    use crate::storage::Table;
    use crate::types::{DataType, Field, Schema, Value};

    fn catalog() -> Catalog {
        let schema = Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::nullable("grp", DataType::Utf8),
            Field::nullable("x", DataType::Float64),
            Field::nullable("ok", DataType::Boolean),
        ]);
        let v = |id: i64, g: Option<&str>, x: Option<f64>, ok: Option<bool>| -> Vec<Value> {
            vec![id.into(), g.into(), x.into(), ok.into()]
        };
        let rows = vec![
            v(1, Some("b"), Some(2.5), Some(true)),
            v(2, Some("a"), None, Some(false)),
            v(3, None, Some(-1.0), None),
            v(4, Some("b"), Some(0.0), Some(true)),
            v(5, Some("a"), Some(2.5), Some(true)),
            v(6, Some("c"), Some(10.0), Some(false)),
        ];
        let mut c = Catalog::new();
        c.register(Table::new("t", schema.clone(), rows).unwrap())
            .unwrap();
        c.register(Table::new("empty", schema, vec![]).unwrap())
            .unwrap();
        let big_schema = Schema::new(vec![Field::new("n", DataType::Int64, false)]);
        let big_rows = (0..200_000i64).map(|i| vec![Value::Int64(i)]).collect();
        c.register(Table::new("big", big_schema, big_rows).unwrap())
            .unwrap();
        c
    }

    fn run_on(c: &Catalog, sql: &str) -> Result<(RecordBatch, ExecutionMetrics)> {
        let crate::ast::Statement::Select(s) = parse_statement(sql).unwrap() else {
            panic!()
        };
        execute(&bind_select(c, &s)?)
    }

    fn rows(sql: &str) -> Vec<Vec<Value>> {
        run_on(&catalog(), sql).unwrap().0.rows
    }

    fn ids(sql: &str) -> Vec<i64> {
        rows(sql)
            .into_iter()
            .map(|r| match r[0] {
                Value::Int64(i) => i,
                ref v => panic!("{v:?}"),
            })
            .collect()
    }

    #[test]
    fn scan_and_projection() {
        let (batch, m) = run_on(&catalog(), "SELECT * FROM t").unwrap();
        assert_eq!(batch.num_rows(), 6);
        assert_eq!(batch.num_columns(), 4);
        assert_eq!((m.rows_scanned, m.rows_returned), (6, 6));
        assert_eq!(
            rows("SELECT id * 10, grp, x + 1 FROM t WHERE id = 1"),
            vec![vec![
                Value::Int64(10),
                Value::Utf8("b".into()),
                Value::Float64(3.5)
            ]]
        );
        assert_eq!(rows("SELECT 1 + 1, 'x'"), vec![vec![2.into(), "x".into()]]);
        assert_eq!(rows("SELECT 1 WHERE FALSE"), Vec::<Vec<Value>>::new());
    }

    #[test]
    fn filtering_with_nulls() {
        assert_eq!(ids("SELECT id FROM t WHERE ok"), vec![1, 4, 5]);
        assert_eq!(ids("SELECT id FROM t WHERE NOT ok"), vec![2, 6]);
        assert_eq!(ids("SELECT id FROM t WHERE ok IS NULL"), vec![3]);
        assert_eq!(ids("SELECT id FROM t WHERE x > 0"), vec![1, 5, 6]);
        assert_eq!(
            ids("SELECT id FROM t WHERE x > 0 OR x IS NULL"),
            vec![1, 2, 5, 6]
        );
        assert_eq!(ids("SELECT id FROM t WHERE grp = 'a' AND x = 2.5"), vec![5]);
        assert_eq!(ids("SELECT id FROM t WHERE grp <> 'b'"), vec![2, 5, 6]);
        assert_eq!(ids("SELECT id FROM t WHERE NULL"), Vec::<i64>::new());
        assert_eq!(
            ids("SELECT id FROM t WHERE id % 2 = 0 AND id > 2"),
            vec![4, 6]
        );
    }

    #[test]
    fn sorting() {
        assert_eq!(
            ids("SELECT id FROM t ORDER BY id DESC"),
            vec![6, 5, 4, 3, 2, 1]
        );
        // NULLs last ascending, first descending; ties keep input order.
        assert_eq!(ids("SELECT id FROM t ORDER BY x"), vec![3, 4, 1, 5, 6, 2]);
        assert_eq!(
            ids("SELECT id FROM t ORDER BY x DESC"),
            vec![2, 6, 1, 5, 4, 3]
        );
        assert_eq!(
            ids("SELECT id FROM t ORDER BY x NULLS FIRST"),
            vec![2, 3, 4, 1, 5, 6]
        );
        assert_eq!(
            ids("SELECT id FROM t ORDER BY x DESC NULLS LAST"),
            vec![6, 1, 5, 4, 3, 2]
        );
        assert_eq!(
            ids("SELECT id FROM t ORDER BY grp, id DESC"),
            vec![5, 2, 4, 1, 6, 3]
        );
        assert_eq!(
            ids("SELECT id FROM t ORDER BY ok DESC, id"),
            vec![3, 1, 4, 5, 2, 6]
        );
        assert_eq!(
            ids("SELECT id, -id AS k FROM t ORDER BY k"),
            vec![6, 5, 4, 3, 2, 1]
        );
        assert_eq!(ids("SELECT id FROM t ORDER BY 1 DESC LIMIT 2"), vec![6, 5]);
        // A constant key keeps the input order.
        assert_eq!(ids("SELECT id FROM t ORDER BY 'k'"), vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn limit_and_offset() {
        assert_eq!(ids("SELECT id FROM t LIMIT 2"), vec![1, 2]);
        assert_eq!(ids("SELECT id FROM t OFFSET 4"), vec![5, 6]);
        assert_eq!(ids("SELECT id FROM t LIMIT 2 OFFSET 3"), vec![4, 5]);
        assert_eq!(ids("SELECT id FROM t OFFSET 5 LIMIT 10"), vec![6]);
        assert_eq!(ids("SELECT id FROM t OFFSET 6"), Vec::<i64>::new());
        assert_eq!(ids("SELECT id FROM t OFFSET 100"), Vec::<i64>::new());
        assert_eq!(ids("SELECT id FROM t LIMIT 0"), Vec::<i64>::new());
        assert_eq!(ids("SELECT id FROM t LIMIT ALL"), vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(
            ids("SELECT id FROM t WHERE ok ORDER BY id DESC LIMIT 1 OFFSET 1"),
            vec![4]
        );
    }

    #[test]
    fn limit_stops_the_pipeline_early() {
        let c = catalog();
        let (b, m) = run_on(&c, "SELECT n FROM big LIMIT 3").unwrap();
        assert_eq!(b.num_rows(), 3);
        assert_eq!(
            m.rows_scanned, 3,
            "the scan stops once the limit is reached"
        );
        let (_, m) = run_on(&c, "SELECT n FROM big LIMIT 0").unwrap();
        assert_eq!(m.rows_scanned, 0);
        // Rows past the limit are never evaluated, so they cannot fail.
        let (b, _) = run_on(&c, "SELECT 10 / (n - 5) FROM big LIMIT 5").unwrap();
        assert_eq!(b.num_rows(), 5);
        let e = run_on(&c, "SELECT 10 / (n - 5) FROM big LIMIT 6").unwrap_err();
        assert_eq!(e.kind, ErrorKind::DivisionByZero);
        // Skipped rows are never projected either.
        let (b, _) = run_on(&c, "SELECT 10 / (n - 5) FROM big LIMIT 2 OFFSET 6").unwrap();
        assert_eq!(b.rows, vec![vec![Value::Int64(10)], vec![Value::Int64(5)]]);
        // A sort reads its whole input.
        let (_, m) = run_on(&c, "SELECT n FROM big ORDER BY n DESC LIMIT 1").unwrap();
        assert_eq!(m.rows_scanned, 200_000);
        // ...but only once a row is requested: under LIMIT 0 the sort keys
        // are never evaluated. (Regression test for a difference found by
        // the differential tests, where the reference sorted eagerly.)
        let (b, m) = run_on(&c, "SELECT n FROM big ORDER BY 1 / (n - 5) LIMIT 0").unwrap();
        assert_eq!((b.num_rows(), m.rows_scanned), (0, 0));
        let e = run_on(&c, "SELECT n FROM big ORDER BY 1 / (n - 5) LIMIT 1").unwrap_err();
        assert_eq!(e.kind, ErrorKind::DivisionByZero);
    }

    #[test]
    fn empty_tables_and_empty_results() {
        for sql in [
            "SELECT * FROM empty",
            "SELECT id + 1 FROM empty WHERE x > 0 ORDER BY id LIMIT 3 OFFSET 1",
            "SELECT id FROM t WHERE id > 100",
            "SELECT id FROM t WHERE FALSE ORDER BY 1",
        ] {
            let (b, m) = run_on(&catalog(), sql).unwrap();
            assert_eq!(b.num_rows(), 0, "{sql}");
            assert_eq!(m.rows_returned, 0, "{sql}");
        }
        let (b, _) = run_on(&catalog(), "SELECT id, grp AS g FROM empty").unwrap();
        assert_eq!(b.schema.names(), vec!["id", "g"]);
    }

    #[test]
    fn large_inputs() {
        let c = catalog();
        let (b, m) = run_on(
            &c,
            "SELECT n * 2 FROM big WHERE n % 1000 = 999 ORDER BY n DESC",
        )
        .unwrap();
        assert_eq!(b.num_rows(), 200);
        assert_eq!(b.rows[0], vec![Value::Int64(399_998)]);
        assert_eq!(b.rows[199], vec![Value::Int64(1_998)]);
        assert_eq!(m.rows_scanned, 200_000);
        let names: Vec<_> = m.operators.iter().map(|o| (o.name, o.rows_out)).collect();
        assert_eq!(
            names,
            vec![
                ("Projection", 200),
                ("Sort", 200),
                ("Filter", 200),
                ("Scan", 200_000)
            ]
        );
    }

    #[test]
    fn execution_errors_are_structured() {
        let c = catalog();
        let e = run_on(&c, "SELECT id / (id - 3) FROM t").unwrap_err();
        assert_eq!(e.kind, ErrorKind::DivisionByZero);
        let e = run_on(&c, "SELECT id FROM t WHERE id * 9223372036854775807 > 0").unwrap_err();
        assert_eq!(e.kind, ErrorKind::Overflow);
        // Sort keys are evaluated for every input row.
        let e = run_on(&c, "SELECT id FROM t ORDER BY 1 / (id - 6) LIMIT 1").unwrap_err();
        assert_eq!(e.kind, ErrorKind::DivisionByZero);
    }
}
