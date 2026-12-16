//! End-to-end tests of the public engine API.

use asterdb::{DataType, Engine, ErrorKind, Field, ResultKind, Schema, Value};

fn orders() -> Engine {
    let mut e = Engine::new();
    let schema = Schema::new(vec![
        Field::new("order_id", DataType::Int64, false),
        Field::nullable("customer", DataType::Utf8),
        Field::nullable("amount", DataType::Float64),
        Field::nullable("qty", DataType::Int64),
        Field::nullable("shipped", DataType::Boolean),
    ]);
    let row = |id: i64, c: Option<&str>, a: Option<f64>, q: Option<i64>, s: Option<bool>| {
        vec![id.into(), c.into(), a.into(), q.into(), s.into()]
    };
    let rows = vec![
        row(1, Some("acme"), Some(120.0), Some(3), Some(true)),
        row(2, Some("globex"), Some(75.5), Some(1), Some(false)),
        row(3, Some("acme"), None, Some(2), None),
        row(4, None, Some(10.25), None, Some(true)),
        row(5, Some("initech"), Some(300.0), Some(10), Some(true)),
        row(6, Some("globex"), Some(75.5), Some(4), Some(false)),
        row(7, Some("Acme"), Some(5.0), Some(1), Some(true)),
    ];
    e.register_table("orders", schema, rows).unwrap();
    e
}

fn query(e: &Engine, sql: &str) -> Vec<Vec<Value>> {
    e.execute(sql)
        .unwrap_or_else(|err| panic!("{sql}: {err}"))
        .rows
}

#[test]
fn select_project_filter_sort_limit() {
    let e = orders();
    assert_eq!(
        query(
            &e,
            "SELECT o.order_id, o.amount * o.qty AS total \
             FROM orders AS o \
             WHERE o.shipped AND o.amount IS NOT NULL \
             ORDER BY total DESC LIMIT 2"
        ),
        // Order 4 has no qty, so its total is NULL, which DESC sorts first.
        vec![vec![4.into(), Value::Null], vec![5.into(), 3000.0.into()]]
    );
    // Ties keep storage order; OFFSET skips after sorting.
    assert_eq!(
        query(
            &e,
            "SELECT order_id FROM orders ORDER BY amount DESC NULLS LAST, customer OFFSET 1 LIMIT 3"
        ),
        vec![vec![1.into()], vec![2.into()], vec![6.into()]]
    );
    // Strings compare by code point: 'Acme' < 'acme'.
    assert_eq!(
        query(
            &e,
            "SELECT customer FROM orders WHERE customer < 'acme' ORDER BY 1"
        ),
        vec![vec!["Acme".into()]]
    );
}

#[test]
fn null_semantics_end_to_end() {
    let e = orders();
    // NULL comparisons never match.
    assert_eq!(
        query(&e, "SELECT order_id FROM orders WHERE customer = NULL"),
        Vec::<Vec<Value>>::new()
    );
    assert_eq!(
        query(&e, "SELECT order_id FROM orders WHERE customer IS NULL"),
        vec![vec![4.into()]]
    );
    // NOT of a NULL comparison is still NULL.
    assert_eq!(
        query(&e, "SELECT order_id FROM orders WHERE NOT (qty > 2)"),
        vec![vec![2.into()], vec![3.into()], vec![7.into()]]
    );
    // OR with a TRUE side is TRUE even when the other side is NULL.
    assert_eq!(
        query(&e, "SELECT order_id FROM orders WHERE shipped OR qty > 100"),
        vec![
            vec![1.into()],
            vec![4.into()],
            vec![5.into()],
            vec![7.into()]
        ]
    );
    // Arithmetic on NULL yields NULL.
    assert_eq!(
        query(
            &e,
            "SELECT amount + qty FROM orders WHERE order_id >= 3 AND order_id <= 4"
        ),
        vec![vec![Value::Null], vec![Value::Null]]
    );
}

#[test]
fn result_metadata() {
    let e = orders();
    let r = e
        .execute("SELECT order_id AS id, amount / 2, NULL, shipped IS NULL AS unknown FROM orders LIMIT 1")
        .unwrap();
    assert_eq!(r.kind, ResultKind::Rows);
    let fields: Vec<(&str, DataType, bool)> = r
        .schema
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.data_type, f.nullable))
        .collect();
    assert_eq!(
        fields,
        vec![
            ("id", DataType::Int64, false),
            ("amount / 2", DataType::Float64, true),
            ("NULL", DataType::Null, true),
            ("unknown", DataType::Boolean, false),
        ]
    );
    assert_eq!(r.metrics.rows_scanned, 1);
    assert_eq!(r.metrics.rows_returned, 1);
    let names: Vec<&str> = r.metrics.operators.iter().map(|o| o.name).collect();
    assert_eq!(names, vec!["Projection", "Limit", "Scan"]);
}

#[test]
fn errors_are_structured() {
    let e = orders();
    for (sql, kind) in [
        ("SELEC 1", ErrorKind::Syntax),
        ("SELECT * FROM missing", ErrorKind::UnknownTable),
        ("SELECT nope FROM orders", ErrorKind::UnknownColumn),
        ("SELECT customer + 1 FROM orders", ErrorKind::Type),
        (
            "SELECT order_id FROM orders WHERE customer",
            ErrorKind::Type,
        ),
        (
            "SELECT qty / (qty - 3) FROM orders",
            ErrorKind::DivisionByZero,
        ),
        (
            "SELECT order_id * 9223372036854775807 FROM orders",
            ErrorKind::Overflow,
        ),
        (
            "SELECT * FROM orders GROUP BY customer",
            ErrorKind::Unsupported,
        ),
        (
            "SELECT order_id AS a, qty AS a FROM orders ORDER BY a",
            ErrorKind::AmbiguousColumn,
        ),
    ] {
        let err = e.execute(sql).unwrap_err();
        assert_eq!(err.kind, kind, "{sql}: {err}");
        assert!(!err.message.is_empty());
    }
}

#[test]
fn registration_validates_data() {
    let mut e = Engine::new();
    let schema = Schema::new(vec![Field::new("a", DataType::Int64, false)]);
    let err = e
        .register_table("t", schema.clone(), vec![vec![Value::Utf8("x".into())]])
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidData);
    let err = e
        .register_table("t", schema.clone(), vec![vec![Value::Null]])
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidData);
    e.register_table("t", schema.clone(), vec![]).unwrap();
    let err = e.register_table("t", schema, vec![]).unwrap_err();
    assert_eq!(err.kind, ErrorKind::DuplicateTable);
    let dup = Schema::new(vec![
        Field::nullable("x", DataType::Int64),
        Field::nullable("x", DataType::Utf8),
    ]);
    let err = e.register_table("u", dup, vec![]).unwrap_err();
    assert_eq!(err.kind, ErrorKind::DuplicateColumn);
}

#[test]
fn explain_and_plan_inspection() {
    let e = orders();
    let plan = e
        .explain("SELECT customer FROM orders WHERE qty > 1 ORDER BY customer LIMIT 5 OFFSET 1")
        .unwrap();
    assert_eq!(
        plan,
        "Projection: customer\n\
         \x20 Limit: 5\n\
         \x20   Offset: 1\n\
         \x20     Sort: customer ASC NULLS LAST\n\
         \x20       Filter: (qty > 1)\n\
         \x20         Scan: orders rows=7"
    );
    let r = e.execute("EXPLAIN SELECT 1").unwrap();
    assert_eq!(r.kind, ResultKind::Explain);
    assert_eq!(r.metrics.rows_scanned, 0, "EXPLAIN does not run the query");
    let lp = e.logical_plan("SELECT qty FROM orders").unwrap();
    assert_eq!(lp.schema().names(), vec!["qty"]);
}

#[test]
fn results_are_deterministic_and_engine_is_shareable() {
    let e = orders();
    let sql = "SELECT customer, amount FROM orders ORDER BY amount, customer DESC";
    let first = query(&e, sql);
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..4).map(|_| s.spawn(|| query(&e, sql))).collect();
        for h in handles {
            assert_eq!(h.join().unwrap(), first);
        }
    });
}

#[test]
fn large_synthetic_table() {
    let mut e = Engine::new();
    let n = 300_000i64;
    let schema = Schema::new(vec![
        Field::new("k", DataType::Int64, false),
        Field::nullable("v", DataType::Float64),
        Field::nullable("tag", DataType::Utf8),
    ]);
    let rows = (0..n)
        .map(|i| {
            vec![
                Value::Int64(i),
                if i % 10 == 0 {
                    Value::Null
                } else {
                    Value::Float64((i % 997) as f64 / 4.0)
                },
                Value::Utf8(format!("t{}", i % 7)),
            ]
        })
        .collect();
    e.register_table("big", schema, rows).unwrap();
    let r = e
        .execute("SELECT k, v FROM big WHERE tag = 't3' AND v > 240 ORDER BY v DESC, k LIMIT 3")
        .unwrap();
    // Brute-force the expected answer.
    let mut expected: Vec<(i64, f64)> = (0..n)
        .filter(|i| i % 10 != 0 && i % 7 == 3)
        .map(|i| (i, (i % 997) as f64 / 4.0))
        .filter(|(_, v)| *v > 240.0)
        .collect();
    expected.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap().then(a.0.cmp(&b.0)));
    let expected: Vec<Vec<Value>> = expected
        .into_iter()
        .take(3)
        .map(|(k, v)| vec![k.into(), v.into()])
        .collect();
    assert_eq!(r.rows, expected);
    assert_eq!(r.metrics.rows_scanned, n as u64);
    let count = e
        .execute("SELECT k FROM big WHERE v IS NULL")
        .unwrap()
        .num_rows();
    assert_eq!(count, (n / 10) as usize);
}
