//! The in-memory catalog of registered tables.
//!
//! Table names are case-sensitive and stored exactly as registered. SQL
//! folds unquoted identifiers to lower case, so a table registered as
//! `Sales` must be written `"Sales"` in a query; `sales` works unquoted.

use crate::error::{Error, ErrorKind, Result};
use crate::storage::Table;
use crate::types::Schema;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Summary of a registered table.
#[derive(Debug, Clone, PartialEq)]
pub struct TableInfo {
    pub name: String,
    pub schema: Arc<Schema>,
    pub num_rows: usize,
    /// NULL count of each column, in schema order.
    pub null_counts: Vec<usize>,
}

/// Registered tables, kept in name order so listings are deterministic.
#[derive(Debug, Default)]
pub struct Catalog {
    tables: BTreeMap<String, Arc<Table>>,
}

impl Catalog {
    pub fn new() -> Catalog {
        Catalog::default()
    }

    /// Registers a table. Fails if a table with the same name exists.
    pub fn register(&mut self, table: Table) -> Result<()> {
        if self.tables.contains_key(table.name()) {
            return Err(Error::new(
                ErrorKind::DuplicateTable,
                format!("table `{}` is already registered", table.name()),
            ));
        }
        self.tables
            .insert(table.name().to_string(), Arc::new(table));
        Ok(())
    }

    /// Registers a table, replacing any table with the same name. Returns
    /// whether a table was replaced.
    pub fn register_or_replace(&mut self, table: Table) -> bool {
        self.tables
            .insert(table.name().to_string(), Arc::new(table))
            .is_some()
    }

    /// Removes a table. Queries already running keep their reference to it.
    pub fn drop_table(&mut self, name: &str) -> Result<()> {
        self.tables
            .remove(name)
            .map(|_| ())
            .ok_or_else(|| self.unknown(name))
    }

    /// Looks up a table by exact name.
    pub fn table(&self, name: &str) -> Result<Arc<Table>> {
        self.tables
            .get(name)
            .cloned()
            .ok_or_else(|| self.unknown(name))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.tables.contains_key(name)
    }

    /// Names of all tables, sorted.
    pub fn table_names(&self) -> Vec<String> {
        self.tables.keys().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.tables.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tables.is_empty()
    }

    pub fn describe(&self, name: &str) -> Result<TableInfo> {
        let t = self.table(name)?;
        Ok(TableInfo {
            name: t.name().to_string(),
            schema: t.schema().clone(),
            num_rows: t.num_rows(),
            null_counts: t.column_stats().iter().map(|s| s.null_count).collect(),
        })
    }

    fn unknown(&self, name: &str) -> Error {
        let mut msg = format!("table `{name}` does not exist");
        // A common mistake: the table was registered with capitals and the
        // query used an unquoted (lower-cased) name.
        if let Some(other) = self.tables.keys().find(|k| k.eq_ignore_ascii_case(name)) {
            msg.push_str(&format!(
                "; did you mean \"{other}\"? (table names are case-sensitive; quote names that contain capitals)"
            ));
        }
        Error::new(ErrorKind::UnknownTable, msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{DataType, Field};

    fn table(name: &str, rows: usize) -> Table {
        let schema = Schema::new(vec![Field::nullable("a", DataType::Int64)]);
        Table::new(
            name,
            schema,
            (0..rows as i64).map(|i| vec![i.into()]).collect(),
        )
        .unwrap()
    }

    #[test]
    fn register_lookup_and_list() {
        let mut c = Catalog::new();
        assert!(c.is_empty());
        c.register(table("b", 2)).unwrap();
        c.register(table("a", 0)).unwrap();
        c.register(table("Sales", 1)).unwrap();
        assert_eq!(c.table_names(), vec!["Sales", "a", "b"]);
        assert_eq!(c.table("b").unwrap().num_rows(), 2);
        let info = c.describe("b").unwrap();
        assert_eq!((info.num_rows, info.null_counts.clone()), (2, vec![0]));
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn duplicate_and_unknown_tables() {
        let mut c = Catalog::new();
        c.register(table("t", 1)).unwrap();
        let e = c.register(table("t", 2)).unwrap_err();
        assert_eq!(e.kind, ErrorKind::DuplicateTable);
        assert_eq!(c.table("t").unwrap().num_rows(), 1, "original kept");
        assert!(c.register_or_replace(table("t", 5)));
        assert_eq!(c.table("t").unwrap().num_rows(), 5);

        let e = c.table("nope").unwrap_err();
        assert_eq!(e.kind, ErrorKind::UnknownTable);
        assert_eq!(e.message, "table `nope` does not exist");

        c.register(table("Sales", 1)).unwrap();
        let e = c.table("sales").unwrap_err();
        assert!(
            e.message.contains("did you mean \"Sales\"?"),
            "{}",
            e.message
        );

        c.drop_table("t").unwrap();
        assert!(!c.contains("t"));
        assert_eq!(c.drop_table("t").unwrap_err().kind, ErrorKind::UnknownTable);
    }
}
