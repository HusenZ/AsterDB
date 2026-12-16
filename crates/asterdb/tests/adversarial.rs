//! Malformed and adversarial input: the engine must return structured
//! errors (or correct results), never panic, hang or overflow the stack.

use asterdb::engine::csv::read_csv;
use asterdb::{DataType, Engine, ErrorKind, Field, Schema, Value};

/// A small deterministic PRNG (64-bit LCG), so failures reproduce.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn engine() -> Engine {
    let mut e = Engine::new();
    let schema = Schema::new(vec![
        Field::new("a", DataType::Int64, false),
        Field::nullable("b", DataType::Float64),
        Field::nullable("s", DataType::Utf8),
        Field::nullable("f", DataType::Boolean),
    ]);
    let rows = (0..50i64)
        .map(|i| {
            vec![
                Value::Int64(i - 25),
                if i % 5 == 0 {
                    Value::Null
                } else {
                    Value::Float64(i as f64 / 3.0)
                },
                Value::Utf8(format!("s{}", i % 4)),
                if i % 3 == 0 {
                    Value::Null
                } else {
                    Value::Boolean(i % 2 == 0)
                },
            ]
        })
        .collect();
    e.register_table("t", schema, rows).unwrap();
    e
}

#[test]
fn random_bytes_never_panic() {
    let e = engine();
    let mut rng = Lcg(42);
    let alphabet: Vec<char> = "SELECTFROMWHEREORDERBYLIMITOFFSETANDORNOTISNULL abfst*.,;()+-/%=<>!'\"\n\t0123456789eE_@#$\\é☃\u{0}"
        .chars()
        .collect();
    for _ in 0..20_000 {
        let len = rng.below(40);
        let sql: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        // Any outcome is fine as long as it is a value, not a panic.
        let _ = e.execute(&sql);
    }
}

#[test]
fn random_token_soup_never_panics() {
    let e = engine();
    let mut rng = Lcg(7);
    let tokens = [
        "SELECT",
        "FROM",
        "t",
        "WHERE",
        "ORDER",
        "BY",
        "LIMIT",
        "OFFSET",
        "a",
        "b",
        "s",
        "f",
        "t.a",
        "*",
        "t.*",
        ",",
        "(",
        ")",
        "+",
        "-",
        "*",
        "/",
        "%",
        "=",
        "<>",
        "<",
        ">=",
        "AND",
        "OR",
        "NOT",
        "IS",
        "NULL",
        "TRUE",
        "1",
        "0",
        "-9223372036854775808",
        "9223372036854775807",
        "1.5",
        "'x'",
        "''",
        "AS",
        "x",
        "DESC",
        "NULLS",
        "FIRST",
        "LAST",
        "ALL",
        ";",
        "EXPLAIN",
        "GROUP",
        "JOIN",
        "DISTINCT",
        "\"Q\"",
    ];
    let mut ok = 0;
    for _ in 0..20_000 {
        let mut parts = vec!["SELECT"];
        for _ in 0..rng.below(14) {
            parts.push(tokens[rng.below(tokens.len())]);
        }
        let sql = parts.join(" ");
        match e.execute(&sql) {
            Ok(r) => {
                ok += 1;
                for row in &r.rows {
                    assert_eq!(row.len(), r.schema.len(), "{sql}");
                }
            }
            Err(err) => {
                assert_ne!(err.kind, ErrorKind::Internal, "{sql}: {err}");
                assert!(!err.message.is_empty());
            }
        }
    }
    assert!(
        ok > 100,
        "the soup should produce some valid queries ({ok})"
    );
}

/// Runs `f` on a thread with a 2 MiB stack, the default for spawned
/// threads, so deep recursion would show up as a crash.
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn deep_expressions_execute_or_fail_cleanly() {
    on_small_stack(|| {
        let e = engine();
        // The deepest accepted expression trees run end to end.
        let chain = format!("SELECT 0{} FROM t LIMIT 1", " + 1".repeat(255));
        assert_eq!(
            e.execute(&chain).unwrap().rows,
            vec![vec![Value::Int64(255)]]
        );
        // 251 comparisons joined by OR: 250 OR nodes above a comparison
        // above its operands = depth 252.
        let ors = (0..250)
            .map(|i| format!("a = {}", i - 300))
            .collect::<Vec<_>>()
            .join(" OR ");
        let r = e
            .execute(&format!("SELECT a FROM t WHERE {ors} OR a = 3"))
            .unwrap();
        assert_eq!(r.rows, vec![vec![Value::Int64(3)]]);
        let parens = format!(
            "SELECT {}a{} FROM t LIMIT 1",
            "(".repeat(64),
            ")".repeat(64)
        );
        assert!(e.execute(&parens).is_ok());
        let nots = format!(
            "SELECT {}f FROM t WHERE f IS NOT NULL LIMIT 1",
            "NOT ".repeat(63)
        );
        assert!(e.execute(&nots).is_ok());

        // Past the limits: clean errors. (256 OR-ed comparisons have
        // depth 257.)
        let too_many_ors = (0..256)
            .map(|i| format!("a = {i}"))
            .collect::<Vec<_>>()
            .join(" OR ");
        for sql in [
            format!("SELECT a FROM t WHERE {too_many_ors}"),
            format!("SELECT 0{} FROM t", " + 1".repeat(256)),
            format!("SELECT {}1{}", "(".repeat(1_000_000), ")".repeat(1_000_000)),
            format!("SELECT {}1", "- ".repeat(500_000)),
            format!("SELECT {}TRUE", "NOT ".repeat(500_000)),
        ] {
            let err = e.execute(&sql).unwrap_err();
            assert_eq!(err.kind, ErrorKind::Unsupported);
        }
    });
}

#[test]
fn large_inputs_are_handled() {
    let e = engine();
    let big_string = "x".repeat(1 << 20);
    let r = e
        .execute(&format!(
            "SELECT '{big_string}' AS s, '{big_string}' = '{big_string}'"
        ))
        .unwrap();
    assert_eq!(r.rows[0][1], Value::Boolean(true));
    let wide = format!("SELECT {} FROM t LIMIT 2", vec!["a + 1"; 5_000].join(", "));
    let r = e.execute(&wide).unwrap();
    assert_eq!((r.rows.len(), r.schema.len()), (2, 5_000));
    let long_name = "c".repeat(100_000);
    let err = e
        .execute(&format!("SELECT {long_name} FROM t"))
        .unwrap_err();
    assert_eq!(err.kind, ErrorKind::UnknownColumn);
    let many_keys = format!(
        "SELECT a FROM t ORDER BY {}",
        vec!["b DESC, s"; 500].join(", ")
    );
    assert_eq!(e.execute(&many_keys).unwrap().rows.len(), 50);
}

#[test]
fn hostile_text_in_names_and_literals() {
    let e = engine();
    for sql in [
        "SELECT 'a\u{0}b' AS \"\u{0}\"",
        "SELECT '\u{202e}evil' AS \"x\u{200b}y\"",
        "SELECT '☃' AS \"日本\" FROM t WHERE s <> '🦀' LIMIT 1",
        "SELECT 1 AS \"a\"\"b\"",
    ] {
        let r = e.execute(sql).unwrap();
        assert_eq!(r.rows.len(), 1, "{sql}");
    }
    // Positions count characters, so carets line up under multi-byte text.
    let err = e.execute("SELECT 'é☃', nope FROM t").unwrap_err();
    assert_eq!(err.position.unwrap().column, 14);
}

#[test]
fn arithmetic_edge_cases() {
    let e = engine();
    let one = |sql: &str| e.execute(sql).map(|r| r.rows[0][0].clone());
    assert_eq!(
        one("SELECT -9223372036854775808").unwrap(),
        Value::Int64(i64::MIN)
    );
    assert_eq!(
        one("SELECT -9223372036854775808 + 0").unwrap(),
        Value::Int64(i64::MIN)
    );
    assert_eq!(
        one("SELECT 9223372036854775807 * -1 - 1").unwrap(),
        Value::Int64(i64::MIN)
    );
    assert_eq!(
        one("SELECT 1.7976931348623157e308").unwrap(),
        Value::Float64(f64::MAX)
    );
    assert_eq!(one("SELECT 5e-324 / 2").unwrap(), Value::Float64(0.0));
    for (sql, kind) in [
        ("SELECT -9223372036854775808 * -1", ErrorKind::Overflow),
        ("SELECT - -9223372036854775808", ErrorKind::Overflow),
        ("SELECT 1.7976931348623157e308 * 2", ErrorKind::Overflow),
        ("SELECT 1e309", ErrorKind::Overflow),
        ("SELECT 0 / 0", ErrorKind::DivisionByZero),
        ("SELECT 0.0 / 0", ErrorKind::DivisionByZero),
        ("SELECT 5 % 0", ErrorKind::DivisionByZero),
        ("SELECT 99999999999999999999", ErrorKind::Overflow),
        (
            "SELECT 1 FROM t LIMIT 99999999999999999999",
            ErrorKind::Overflow,
        ),
    ] {
        assert_eq!(one(sql).unwrap_err().kind, kind, "{sql}");
    }
}

#[test]
fn random_csv_never_panics() {
    let mut rng = Lcg(99);
    let alphabet: Vec<char> = "ab,\"\n\r:01.-eTRUEfalse INT64UTF8FLOAT64BOOLEANNOTNULL"
        .chars()
        .collect();
    let mut loaded = 0;
    for _ in 0..20_000 {
        let len = rng.below(60);
        let text: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        if let Ok(t) = read_csv("t", &text) {
            loaded += 1;
            for row in t.rows() {
                assert_eq!(row.len(), t.num_columns());
            }
        }
    }
    assert!(loaded > 0);
}
