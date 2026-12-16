//! Phase 1 benchmark: parse, plan and execution times for a fixed set of
//! queries over synthetic tables of increasing size.
//!
//! Usage: asterdb-bench [--rows 1000,100000,1000000] [--reps N] [--json]
//!
//! Each query runs `reps` times (default: chosen per table size) and the
//! median of each phase is reported. Run `bench/run.sh` for the full,
//! recorded benchmark (it also measures peak memory).

use asterdb::{DataType, Engine, Field, QueryResult, Schema, Value};
use std::time::{Duration, Instant};

/// The dataset: `t(id, a, b, c, d)` with 5% NULLs in every nullable column.
///
/// * `id` INT64 NOT NULL: 0..n in order
/// * `a` INT64: uniform in [0, 1_000_000)
/// * `b` FLOAT64: uniform in [0, 1)
/// * `c` UTF8: "v0" .. "v999" (1,000 distinct values)
/// * `d` BOOLEAN: true or false with equal probability
///
/// Values come from a fixed-seed 64-bit LCG, so every run builds identical
/// data.
fn build_table(n: usize) -> (Schema, Vec<Vec<Value>>) {
    let schema = Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::nullable("a", DataType::Int64),
        Field::nullable("b", DataType::Float64),
        Field::nullable("c", DataType::Utf8),
        Field::nullable("d", DataType::Boolean),
    ]);
    let mut state: u64 = 42;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 11
    };
    let nullable = |v: Value, r: u64| if r.is_multiple_of(20) { Value::Null } else { v };
    let rows = (0..n)
        .map(|i| {
            let a = next();
            let b = next();
            let c = next();
            let d = next();
            vec![
                Value::Int64(i as i64),
                nullable(Value::Int64((a % 1_000_000) as i64), a >> 40),
                nullable(
                    Value::Float64((b >> 11) as f64 / (1u64 << 42) as f64),
                    b >> 40,
                ),
                nullable(Value::Utf8(format!("v{}", c % 1000)), c >> 40),
                nullable(Value::Boolean(d % 2 == 0), d >> 40),
            ]
        })
        .collect();
    (schema, rows)
}

/// Approximate heap bytes of the table's rows.
fn table_bytes(rows: &[Vec<Value>]) -> usize {
    rows.iter()
        .map(|r| {
            std::mem::size_of::<Vec<Value>>()
                + r.capacity() * std::mem::size_of::<Value>()
                + r.iter()
                    .map(|v| match v {
                        Value::Utf8(s) => s.capacity(),
                        _ => 0,
                    })
                    .sum::<usize>()
        })
        .sum()
}

fn queries(n: usize) -> Vec<(&'static str, String)> {
    vec![
        ("Q1 scan+project", "SELECT id, a, b FROM t".into()),
        ("Q2 filter 1%", "SELECT id, a FROM t WHERE a < 10000".into()),
        (
            "Q3 filter+arith",
            "SELECT id, a * 2 + 1 AS a2, b / 3.0 AS b3 FROM t WHERE d AND b > 0.5".into(),
        ),
        (
            "Q4 3-valued logic",
            "SELECT id FROM t WHERE (a IS NULL OR a % 7 = 3) AND NOT c = 'v42' AND b IS NOT NULL"
                .into(),
        ),
        (
            "Q5 full sort",
            "SELECT id, b FROM t ORDER BY b DESC NULLS LAST".into(),
        ),
        (
            "Q6 sort+limit",
            "SELECT id, c FROM t ORDER BY c, a DESC LIMIT 10".into(),
        ),
        ("Q7 early limit", "SELECT * FROM t WHERE d LIMIT 100".into()),
        (
            "Q8 sort+offset",
            format!("SELECT id FROM t ORDER BY a OFFSET {} LIMIT 100", n / 2),
        ),
    ]
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

struct Measurement {
    rows: usize,
    name: &'static str,
    parse: Duration,
    plan: Duration,
    execute: Duration,
    scanned: u64,
    returned: u64,
}

fn run_query(engine: &Engine, sql: &str, reps: usize) -> (QueryResult, Measurement) {
    let mut parse = Vec::new();
    let mut plan = Vec::new();
    let mut execute = Vec::new();
    let mut last = None;
    for _ in 0..reps {
        let r = engine.execute(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        parse.push(r.metrics.parse);
        plan.push(r.metrics.plan);
        execute.push(r.metrics.execute);
        last = Some(r);
    }
    let r = last.expect("reps >= 1");
    let m = Measurement {
        rows: 0,
        name: "",
        parse: median(parse),
        plan: median(plan),
        execute: median(execute),
        scanned: r.metrics.rows_scanned,
        returned: r.metrics.rows_returned,
    };
    (r, m)
}

fn micros(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

fn main() {
    let mut sizes = vec![1_000usize, 100_000, 1_000_000];
    let mut reps_override = None;
    let mut json = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--rows" => {
                sizes = args
                    .next()
                    .expect("--rows needs a value")
                    .split(',')
                    .map(|s| s.trim().replace('_', "").parse().expect("row count"))
                    .collect();
            }
            "--reps" => {
                reps_override = Some(
                    args.next()
                        .expect("--reps needs a value")
                        .parse()
                        .expect("reps"),
                )
            }
            "--json" => json = true,
            "-h" | "--help" => {
                println!("usage: asterdb-bench [--rows 1000,100000,1000000] [--reps N] [--json]");
                return;
            }
            other => panic!("unknown argument {other}"),
        }
    }

    // Parsing alone, on a query with many expressions.
    let long_query = format!(
        "SELECT {} FROM t WHERE {} ORDER BY a DESC, b NULLS FIRST LIMIT 10 OFFSET 5",
        (0..50)
            .map(|i| format!("a * {i} + b / 2.0 AS c{i}"))
            .collect::<Vec<_>>()
            .join(", "),
        (0..50)
            .map(|i| format!("(a > {i} AND c <> 'v{i}')"))
            .collect::<Vec<_>>()
            .join(" OR ")
    );
    let parse_reps = 2_000;
    let start = Instant::now();
    for _ in 0..parse_reps {
        std::hint::black_box(asterdb::sql::parse_statement(&long_query).expect("parses"));
    }
    let parse_each = start.elapsed() / parse_reps;

    let mut results = Vec::new();
    let mut builds = Vec::new();
    for &n in &sizes {
        let start = Instant::now();
        let (schema, rows) = build_table(n);
        let generate = start.elapsed();
        let bytes = table_bytes(&rows);
        // Independent check for Q2: count matching rows directly.
        let q2_expected = rows
            .iter()
            .filter(|r| matches!(r[1], Value::Int64(a) if a < 10_000))
            .count() as u64;
        let mut engine = Engine::new();
        let start = Instant::now();
        engine
            .register_table("t", schema, rows)
            .expect("valid table");
        let register = start.elapsed();
        builds.push((n, generate, register, bytes));

        let reps = reps_override.unwrap_or(match n {
            0..=10_000 => 50,
            10_001..=200_000 => 7,
            _ => 3,
        });
        for (name, sql) in queries(n) {
            let (r, mut m) = run_query(&engine, &sql, reps);
            if name.starts_with("Q2") {
                assert_eq!(m.returned, q2_expected, "Q2 returned a wrong row count");
            }
            if name.starts_with("Q5") {
                assert_eq!(r.num_rows(), n, "Q5 must return every row");
            }
            m.rows = n;
            m.name = name;
            results.push(m);
        }
    }

    if json {
        for m in &results {
            println!(
                "{{\"rows\":{},\"query\":\"{}\",\"parse_us\":{:.2},\"plan_us\":{:.2},\"execute_us\":{:.2},\"rows_scanned\":{},\"rows_returned\":{}}}",
                m.rows,
                m.name,
                micros(m.parse),
                micros(m.plan),
                micros(m.execute),
                m.scanned,
                m.returned
            );
        }
        return;
    }

    println!(
        "Parse only: {:.1} µs per parse of a {}-character query with 100 select-list and predicate terms ({} runs).\n",
        micros(parse_each),
        long_query.len(),
        parse_reps
    );
    println!("| Rows | Generate data | Register (validate) | Table memory (est.) |");
    println!("|---:|---:|---:|---:|");
    for (n, generate, register, bytes) in &builds {
        println!(
            "| {n} | {:.1} ms | {:.1} ms | {:.1} MiB |",
            generate.as_secs_f64() * 1e3,
            register.as_secs_f64() * 1e3,
            *bytes as f64 / (1024.0 * 1024.0)
        );
    }
    println!();
    println!(
        "| Rows | Query | Parse (µs) | Plan (µs) | Execute (ms) | Rows scanned | Rows returned | Scan rate (M rows/s) |"
    );
    println!("|---:|---|---:|---:|---:|---:|---:|---:|");
    for m in &results {
        let exec_s = m.execute.as_secs_f64();
        let rate = if exec_s > 0.0 {
            m.scanned as f64 / exec_s / 1e6
        } else {
            0.0
        };
        println!(
            "| {} | {} | {:.1} | {:.1} | {:.3} | {} | {} | {:.1} |",
            m.rows,
            m.name,
            micros(m.parse),
            micros(m.plan),
            exec_s * 1e3,
            m.scanned,
            m.returned,
            rate
        );
    }
}
