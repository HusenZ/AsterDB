//! Physical operators.
//!
//! Every operator implements [`Operator`]: a pull-based iterator over rows
//! (the Volcano model). A parent asks its child for the next row only when
//! it needs one, so `LIMIT` stops the scan early and operators compose
//! freely. `Sort` is the only blocking operator: it consumes its whole input
//! on the first call.

use crate::error::Result;
use crate::execution::OperatorMetrics;
use crate::expressions::BoundExpr;
use crate::expressions::eval::{evaluate, evaluate_predicate};
use crate::logical::SortKey;
use crate::storage::{Row, Table};
use crate::types::{Schema, Value, compare_values};
use std::cmp::Ordering;
use std::sync::Arc;

/// A physical operator: produces rows one at a time.
pub trait Operator {
    /// The schema of the rows this operator produces.
    fn schema(&self) -> &Arc<Schema>;

    /// The next row, or `None` when the operator is exhausted. After
    /// returning `None` or an error, an operator must not be called again.
    fn next(&mut self) -> Result<Option<Row>>;

    /// Appends this operator's metrics, then its input's (root first).
    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>);
}

pub type BoxedOperator = Box<dyn Operator>;

fn metrics(name: &'static str, detail: String, rows_out: u64) -> OperatorMetrics {
    OperatorMetrics {
        name,
        detail,
        rows_out,
    }
}

/// Reads a table's rows in storage order.
pub struct ScanExec {
    table: Arc<Table>,
    schema: Arc<Schema>,
    position: usize,
}

impl ScanExec {
    pub fn new(table: Arc<Table>) -> ScanExec {
        let schema = table.schema().clone();
        ScanExec {
            table,
            schema,
            position: 0,
        }
    }
}

impl Operator for ScanExec {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self) -> Result<Option<Row>> {
        let row = self.table.rows().get(self.position).cloned();
        if row.is_some() {
            self.position += 1;
        }
        Ok(row)
    }

    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>) {
        out.push(metrics(
            "Scan",
            self.table.name().to_string(),
            self.position as u64,
        ));
    }
}

/// Produces one empty row: the input of a SELECT without FROM.
pub struct SingleRowExec {
    schema: Arc<Schema>,
    done: bool,
}

impl SingleRowExec {
    pub fn new(schema: Arc<Schema>) -> SingleRowExec {
        SingleRowExec {
            schema,
            done: false,
        }
    }
}

impl Operator for SingleRowExec {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self) -> Result<Option<Row>> {
        if self.done {
            return Ok(None);
        }
        self.done = true;
        Ok(Some(Vec::new()))
    }

    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>) {
        out.push(metrics("SingleRow", String::new(), self.done as u64));
    }
}

/// Passes the rows for which the predicate is TRUE.
pub struct FilterExec {
    input: BoxedOperator,
    predicate: BoundExpr,
    rows_out: u64,
}

impl FilterExec {
    pub fn new(input: BoxedOperator, predicate: BoundExpr) -> FilterExec {
        FilterExec {
            input,
            predicate,
            rows_out: 0,
        }
    }
}

impl Operator for FilterExec {
    fn schema(&self) -> &Arc<Schema> {
        self.input.schema()
    }

    fn next(&mut self) -> Result<Option<Row>> {
        while let Some(row) = self.input.next()? {
            if evaluate_predicate(&self.predicate, &row)? {
                self.rows_out += 1;
                return Ok(Some(row));
            }
        }
        Ok(None)
    }

    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>) {
        out.push(metrics("Filter", self.predicate.to_string(), self.rows_out));
        self.input.collect_metrics(out);
    }
}

/// Evaluates the select-list expressions, left to right, for each row.
pub struct ProjectionExec {
    input: BoxedOperator,
    exprs: Vec<BoundExpr>,
    schema: Arc<Schema>,
    rows_out: u64,
}

impl ProjectionExec {
    pub fn new(input: BoxedOperator, exprs: Vec<BoundExpr>, schema: Arc<Schema>) -> Self {
        ProjectionExec {
            input,
            exprs,
            schema,
            rows_out: 0,
        }
    }
}

impl Operator for ProjectionExec {
    fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    fn next(&mut self) -> Result<Option<Row>> {
        let Some(row) = self.input.next()? else {
            return Ok(None);
        };
        let out = self
            .exprs
            .iter()
            .map(|e| evaluate(e, &row))
            .collect::<Result<Row>>()?;
        self.rows_out += 1;
        Ok(Some(out))
    }

    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>) {
        out.push(metrics(
            "Projection",
            format!("{} columns", self.exprs.len()),
            self.rows_out,
        ));
        self.input.collect_metrics(out);
    }
}

/// Sorts its whole input by the keys. The sort is stable.
///
/// On the first call it reads every input row and evaluates the sort keys
/// for each row in input order (keys left to right), then sorts.
pub struct SortExec {
    input: BoxedOperator,
    keys: Vec<SortKey>,
    sorted: Option<std::vec::IntoIter<Row>>,
    rows_out: u64,
}

impl SortExec {
    pub fn new(input: BoxedOperator, keys: Vec<SortKey>) -> SortExec {
        SortExec {
            input,
            keys,
            sorted: None,
            rows_out: 0,
        }
    }

    fn sort_input(&mut self) -> Result<Vec<Row>> {
        let mut keyed: Vec<(Vec<Value>, Row)> = Vec::new();
        while let Some(row) = self.input.next()? {
            let key = self
                .keys
                .iter()
                .map(|k| evaluate(&k.expr, &row))
                .collect::<Result<Vec<Value>>>()?;
            keyed.push((key, row));
        }
        let keys = &self.keys;
        // `sort_by` is stable: equal keys keep their input order.
        keyed.sort_by(|(a, _), (b, _)| compare_sort_keys(keys, a, b));
        Ok(keyed.into_iter().map(|(_, row)| row).collect())
    }
}

/// Lexicographic comparison of two key tuples under the sort directions.
pub fn compare_sort_keys(keys: &[SortKey], a: &[Value], b: &[Value]) -> Ordering {
    for ((key, x), y) in keys.iter().zip(a).zip(b) {
        let ord = match (x.is_null(), y.is_null()) {
            (true, true) => Ordering::Equal,
            (true, false) => {
                if key.nulls_first {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (false, true) => {
                if key.nulls_first {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (false, false) => {
                // The binder guarantees both values have the key's type.
                let o = compare_values(x, y).unwrap_or(Ordering::Equal);
                if key.descending { o.reverse() } else { o }
            }
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

impl Operator for SortExec {
    fn schema(&self) -> &Arc<Schema> {
        self.input.schema()
    }

    fn next(&mut self) -> Result<Option<Row>> {
        if self.sorted.is_none() {
            let rows = self.sort_input()?;
            self.sorted = Some(rows.into_iter());
        }
        let row = self.sorted.as_mut().and_then(Iterator::next);
        if row.is_some() {
            self.rows_out += 1;
        }
        Ok(row)
    }

    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>) {
        let detail = self
            .keys
            .iter()
            .map(|k| k.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        out.push(metrics("Sort", detail, self.rows_out));
        self.input.collect_metrics(out);
    }
}

/// Discards the first `offset` rows.
pub struct OffsetExec {
    input: BoxedOperator,
    offset: u64,
    skipped: bool,
    rows_out: u64,
}

impl OffsetExec {
    pub fn new(input: BoxedOperator, offset: u64) -> OffsetExec {
        OffsetExec {
            input,
            offset,
            skipped: false,
            rows_out: 0,
        }
    }
}

impl Operator for OffsetExec {
    fn schema(&self) -> &Arc<Schema> {
        self.input.schema()
    }

    fn next(&mut self) -> Result<Option<Row>> {
        if !self.skipped {
            self.skipped = true;
            for _ in 0..self.offset {
                if self.input.next()?.is_none() {
                    return Ok(None);
                }
            }
        }
        let row = self.input.next()?;
        if row.is_some() {
            self.rows_out += 1;
        }
        Ok(row)
    }

    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>) {
        out.push(metrics("Offset", self.offset.to_string(), self.rows_out));
        self.input.collect_metrics(out);
    }
}

/// Passes at most `limit` rows. Once the limit is reached it stops pulling
/// from its input, so `LIMIT 0` reads nothing at all.
pub struct LimitExec {
    input: BoxedOperator,
    limit: u64,
    rows_out: u64,
}

impl LimitExec {
    pub fn new(input: BoxedOperator, limit: u64) -> LimitExec {
        LimitExec {
            input,
            limit,
            rows_out: 0,
        }
    }
}

impl Operator for LimitExec {
    fn schema(&self) -> &Arc<Schema> {
        self.input.schema()
    }

    fn next(&mut self) -> Result<Option<Row>> {
        if self.rows_out >= self.limit {
            return Ok(None);
        }
        let row = self.input.next()?;
        if row.is_some() {
            self.rows_out += 1;
        }
        Ok(row)
    }

    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>) {
        out.push(metrics("Limit", self.limit.to_string(), self.rows_out));
        self.input.collect_metrics(out);
    }
}
