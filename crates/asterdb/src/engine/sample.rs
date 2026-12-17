//! Built-in sample datasets for trying AsterDB (`asterdb --sample`).
//!
//! The files live in `data/sample/` and are embedded at compile time.
//!
//! * `employees`: 20 placeholder employees (no real or realistic names) with NULLs in several columns.
//! * `cities`: 16 cities with approximate populations and areas (values are
//!   illustrative, not authoritative), including an all-NULL row.

use crate::engine::Engine;
use crate::error::Result;

/// `(table name, CSV text)` of every sample dataset.
pub const SAMPLES: &[(&str, &str)] = &[
    (
        "employees",
        include_str!("../../../../data/sample/employees.csv"),
    ),
    ("cities", include_str!("../../../../data/sample/cities.csv")),
];

/// Registers every sample dataset, replacing tables with the same names.
pub fn register_samples(engine: &mut Engine) -> Result<()> {
    for (name, csv) in SAMPLES {
        engine.register_or_replace(crate::engine::csv::read_csv(name, csv)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Value;

    #[test]
    fn samples_load_and_query() {
        let mut e = Engine::new();
        register_samples(&mut e).unwrap();
        assert_eq!(e.table_names(), vec!["cities", "employees"]);
        assert_eq!(e.describe_table("employees").unwrap().num_rows, 20);
        assert_eq!(e.describe_table("cities").unwrap().num_rows, 16);
        let r = e
            .execute(
                "SELECT name FROM employees WHERE department = 'Data' AND salary > 100000 ORDER BY salary DESC",
            )
            .unwrap();
        assert_eq!(
            r.rows,
            vec![
                vec![Value::from("Employee 06")],
                vec![Value::from("Employee 18")],
                vec![Value::from("Employee 07")],
            ]
        );
    }
}
