//! In-memory storage: validated tables and record batches.
//!
//! Phase 1 stores rows. A [`Table`] is immutable once built and is shared
//! by reference counting, so a running query scans it without copying.
//! Columnar storage replaces this representation in Phase 2; the
//! [`Table`] API (schema, row count, scan) is what the rest of the engine
//! depends on.

use crate::error::{Error, ErrorKind, Result};
use crate::types::{DataType, Schema, Value};
use std::sync::Arc;

/// One row: a value per column.
pub type Row = Vec<Value>;

/// A schema together with rows that conform to it.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordBatch {
    pub schema: Arc<Schema>,
    pub rows: Vec<Row>,
}

impl RecordBatch {
    pub fn new(schema: Arc<Schema>, rows: Vec<Row>) -> RecordBatch {
        RecordBatch { schema, rows }
    }

    pub fn num_rows(&self) -> usize {
        self.rows.len()
    }

    pub fn num_columns(&self) -> usize {
        self.schema.len()
    }
}

/// Per-column statistics gathered when a table is built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnStats {
    pub null_count: usize,
}

/// An immutable, validated in-memory table.
#[derive(Debug)]
pub struct Table {
    name: String,
    schema: Arc<Schema>,
    rows: Vec<Row>,
    column_stats: Vec<ColumnStats>,
}

impl Table {
    /// Builds a table, checking that:
    ///
    /// * the name is not empty;
    /// * the schema is a valid table schema ([`Schema::validate_for_table`]);
    /// * every row has one value per column;
    /// * every value has its column's type (no implicit conversions);
    /// * NULL appears only in nullable columns;
    /// * every FLOAT64 value is finite.
    pub fn new(name: impl Into<String>, schema: Schema, rows: Vec<Row>) -> Result<Table> {
        let name = name.into();
        if name.is_empty() {
            return Err(Error::new(ErrorKind::InvalidData, "table name is empty"));
        }
        schema
            .validate_for_table()
            .map_err(|e| Error::new(e.kind, format!("table `{name}`: {}", e.message)))?;
        let mut column_stats = vec![ColumnStats { null_count: 0 }; schema.len()];
        for (r, row) in rows.iter().enumerate() {
            if row.len() != schema.len() {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!(
                        "table `{name}`, row {}: expected {} values, found {}",
                        r + 1,
                        schema.len(),
                        row.len()
                    ),
                ));
            }
            for (c, (value, field)) in row.iter().zip(&schema.fields).enumerate() {
                let bad = |what: String| {
                    Error::new(
                        ErrorKind::InvalidData,
                        format!(
                            "table `{name}`, row {}, column `{}`: {what}",
                            r + 1,
                            field.name
                        ),
                    )
                };
                match value {
                    Value::Null => {
                        if !field.nullable {
                            return Err(bad("NULL in a NOT NULL column".into()));
                        }
                        column_stats[c].null_count += 1;
                    }
                    Value::Float64(v) if !v.is_finite() => {
                        return Err(bad(format!("non-finite FLOAT64 value {v}")));
                    }
                    v if !v.fits(field.data_type) => {
                        return Err(bad(format!(
                            "expected {}, found a {} value",
                            field.data_type,
                            v.data_type()
                        )));
                    }
                    _ => {}
                }
            }
        }
        Ok(Table {
            name,
            schema: Arc::new(schema),
            rows,
            column_stats,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn schema(&self) -> &Arc<Schema> {
        &self.schema
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn num_rows(&self) -> usize {
        self.rows.len()
    }

    pub fn num_columns(&self) -> usize {
        self.schema.len()
    }

    pub fn column_stats(&self) -> &[ColumnStats] {
        &self.column_stats
    }

    /// The type of column `i`.
    pub fn column_type(&self, i: usize) -> DataType {
        self.schema.fields[i].data_type
    }

    /// A copy of the table's contents as a record batch.
    pub fn to_batch(&self) -> RecordBatch {
        RecordBatch::new(self.schema.clone(), self.rows.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Field;

    fn schema() -> Schema {
        Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::nullable("score", DataType::Float64),
            Field::nullable("name", DataType::Utf8),
        ])
    }

    #[test]
    fn builds_and_reports_metadata() {
        let t = Table::new(
            "people",
            schema(),
            vec![
                vec![1.into(), 1.5.into(), "a".into()],
                vec![2.into(), Value::Null, Value::Null],
                vec![3.into(), Value::Null, "c".into()],
            ],
        )
        .unwrap();
        assert_eq!((t.num_rows(), t.num_columns()), (3, 3));
        assert_eq!(
            t.column_stats()
                .iter()
                .map(|s| s.null_count)
                .collect::<Vec<_>>(),
            vec![0, 2, 1]
        );
        assert_eq!(t.column_type(2), DataType::Utf8);
        assert_eq!(t.to_batch().num_rows(), 3);
    }

    #[test]
    fn empty_tables_are_valid() {
        let t = Table::new("e", schema(), vec![]).unwrap();
        assert_eq!(t.num_rows(), 0);
    }

    fn err(rows: Vec<Row>) -> String {
        Table::new("t", schema(), rows).unwrap_err().message
    }

    #[test]
    fn rejects_invalid_rows() {
        assert_eq!(
            err(vec![vec![1.into(), 1.0.into()]]),
            "table `t`, row 1: expected 3 values, found 2"
        );
        assert_eq!(
            err(vec![vec![Value::Null, 1.0.into(), "x".into()]]),
            "table `t`, row 1, column `id`: NULL in a NOT NULL column"
        );
        assert_eq!(
            err(vec![
                vec![1.into(), 1.0.into(), "x".into()],
                vec![2.into(), 3.into(), "x".into()]
            ]),
            "table `t`, row 2, column `score`: expected FLOAT64, found a INT64 value"
        );
        assert_eq!(
            err(vec![vec![1.into(), f64::NAN.into(), "x".into()]]),
            "table `t`, row 1, column `score`: non-finite FLOAT64 value NaN"
        );
        assert_eq!(
            err(vec![vec![1.into(), f64::INFINITY.into(), "x".into()]]),
            "table `t`, row 1, column `score`: non-finite FLOAT64 value inf"
        );
    }

    #[test]
    fn rejects_invalid_schemas_and_names() {
        let e = Table::new("", schema(), vec![]).unwrap_err();
        assert_eq!(e.message, "table name is empty");
        let dup = Schema::new(vec![
            Field::nullable("a", DataType::Int64),
            Field::nullable("a", DataType::Int64),
        ]);
        let e = Table::new("t", dup, vec![]).unwrap_err();
        assert_eq!(e.kind, ErrorKind::DuplicateColumn);
        assert_eq!(e.message, "table `t`: column `a` is defined more than once");
    }
}
