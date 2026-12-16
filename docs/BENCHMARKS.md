# Benchmarks (Phase 1)

These numbers describe the Phase 1 baseline: row-oriented storage and a
row-at-a-time pull executor, with no optimiser. They are a reference
point for measuring Phases 2–4, not a performance claim. AsterDB has not
been compared with any other engine.

## How to reproduce

```bash
bench/run.sh                     # 1,000, 100,000 and 1,000,000 rows
bench/run.sh 1000 50000          # any row counts
cargo run --release -p asterdb-bench -- --rows 100000 --reps 5 --json
```

`bench/run.sh` builds `asterdb-bench` in release mode and writes a report
to `bench/out/phase1-<timestamp>.md` (git-ignored). The report includes
the date, commit, CPU, memory, OS and `rustc` version. It runs the
benchmark once per row count under `/usr/bin/time` to record peak
resident memory, then once more for the timings.

## Method

**Data.** There is one table, `t`. It is generated in memory from a
fixed-seed 64-bit LCG, so every run uses identical data:

| Column | Type | Values |
|---|---|---|
| `id` | INT64 NOT NULL | 0 … n−1, in order |
| `a` | INT64 | uniform in [0, 1,000,000), 5% NULL |
| `b` | FLOAT64 | uniform in [0, 1), 5% NULL |
| `c` | UTF8 | `v0` … `v999` (1,000 distinct values), 5% NULL |
| `d` | BOOLEAN | 50/50, 5% NULL |

The table is registered through `Engine::register_table`, which validates
every value. CSV parsing is not part of the measurement.

**Queries.**

| Id | SQL | Exercises |
|---|---|---|
| Q1 | `SELECT id, a, b FROM t` | scan and projection of every row |
| Q2 | `SELECT id, a FROM t WHERE a < 10000` | selective filter (about 1%) |
| Q3 | `SELECT id, a * 2 + 1 AS a2, b / 3.0 AS b3 FROM t WHERE d AND b > 0.5` | filter with checked arithmetic in the projection |
| Q4 | `SELECT id FROM t WHERE (a IS NULL OR a % 7 = 3) AND NOT c = 'v42' AND b IS NOT NULL` | three-valued logic, string comparison |
| Q5 | `SELECT id, b FROM t ORDER BY b DESC NULLS LAST` | full sort on a float key |
| Q6 | `SELECT id, c FROM t ORDER BY c, a DESC LIMIT 10` | two-key sort (string, int) with a small limit |
| Q7 | `SELECT * FROM t WHERE d LIMIT 100` | early termination |
| Q8 | `SELECT id FROM t ORDER BY a OFFSET n/2 LIMIT 100` | sort with a large offset |

**Measurement.** Each query runs 50 times at 1K rows, 7 times at 100K
rows and 3 times at 1M rows. The tables report the **median** of each
phase:

* parse: SQL → AST;
* plan: binding → logical plan;
* execute: building the physical plan and pulling every result row into
  a `QueryResult`.

Times come from the engine's own `QueryMetrics` (`std::time::Instant`).
The scan rate is rows scanned divided by execute time. The benchmark
checks its own results:

* Q2's row count must equal a count computed directly from the generated
  data;
* Q5 must return every row.

The table memory estimate counts `Vec<Value>` headers, `Value` slots and
string bytes. Peak RSS is the whole process, including the generated data
before registration and all intermediate results.

## Results

**Environment**

| Item | Value |
|---|---|
| Date | 2026-12-16 |
| Commit | Phase 1 milestone 8 (working tree before the final commit; the engine code is unchanged from the commit) |
| Machine | Apple M4, 10 cores, 16 GiB RAM |
| OS | macOS 27.2.1 (arm64) |
| Rust | rustc 1.100.1 (20ddd0171 2026-11-25), release profile (opt-level 3) |
| Threads | 1 (Phase 1 is single-threaded) |

**Parsing.** A 2,624-character query with 50 select-list expressions and
a 50-term `OR` predicate parses in **84.5 µs** (2,000 runs).

**Setup and memory**

| Rows | Generate data | Register (validate) | Table memory (est.) | Peak RSS |
|---:|---:|---:|---:|---:|
| 1,000 | 0.1 ms | 0.0 ms | 0.1 MiB | 3.3 MiB |
| 100,000 | 4.9 ms | 0.6 ms | 14.5 MiB | 63.1 MiB |
| 1,000,000 | 49.2 ms | 5.9 ms | 144.5 MiB | 615.4 MiB |

**Queries**

| Rows | Query | Parse (µs) | Plan (µs) | Execute (ms) | Rows scanned | Rows returned | Scan rate (M rows/s) |
|---:|---|---:|---:|---:|---:|---:|---:|
| 1,000 | Q1 scan+project | 1.2 | 0.2 | 0.065 | 1,000 | 1,000 | 15.5 |
| 1,000 | Q2 filter 1% | 1.3 | 0.2 | 0.050 | 1,000 | 10 | 20.1 |
| 1,000 | Q3 filter+arith | 2.4 | 0.4 | 0.074 | 1,000 | 229 | 13.5 |
| 1,000 | Q4 3-valued logic | 2.5 | 0.4 | 0.088 | 1,000 | 175 | 11.3 |
| 1,000 | Q5 full sort | 1.5 | 0.2 | 0.122 | 1,000 | 1,000 | 8.2 |
| 1,000 | Q6 sort+limit | 1.6 | 0.3 | 0.142 | 1,000 | 10 | 7.0 |
| 1,000 | Q7 early limit | 0.8 | 0.3 | 0.019 | 196 | 100 | 10.5 |
| 1,000 | Q8 sort+offset | 1.2 | 0.2 | 0.103 | 1,000 | 100 | 9.7 |
| 100,000 | Q1 scan+project | 2.2 | 0.4 | 6.049 | 100,000 | 100,000 | 16.5 |
| 100,000 | Q2 filter 1% | 1.7 | 0.3 | 4.840 | 100,000 | 915 | 20.7 |
| 100,000 | Q3 filter+arith | 4.8 | 0.6 | 7.281 | 100,000 | 22,461 | 13.7 |
| 100,000 | Q4 3-valued logic | 3.6 | 0.5 | 8.581 | 100,000 | 16,936 | 11.7 |
| 100,000 | Q5 full sort | 6.9 | 1.2 | 26.081 | 100,000 | 100,000 | 3.8 |
| 100,000 | Q6 sort+limit | 5.1 | 1.1 | 27.065 | 100,000 | 10 | 3.7 |
| 100,000 | Q7 early limit | 0.8 | 0.3 | 0.017 | 196 | 100 | 11.5 |
| 100,000 | Q8 sort+offset | 4.6 | 1.1 | 17.813 | 100,000 | 100 | 5.6 |
| 1,000,000 | Q1 scan+project | 6.1 | 1.1 | 66.656 | 1,000,000 | 1,000,000 | 15.0 |
| 1,000,000 | Q2 filter 1% | 3.9 | 0.8 | 48.141 | 1,000,000 | 9,354 | 20.8 |
| 1,000,000 | Q3 filter+arith | 6.1 | 1.0 | 72.653 | 1,000,000 | 224,926 | 13.8 |
| 1,000,000 | Q4 3-valued logic | 8.8 | 1.6 | 83.820 | 1,000,000 | 168,046 | 11.9 |
| 1,000,000 | Q5 full sort | 7.4 | 1.5 | 484.077 | 1,000,000 | 1,000,000 | 2.1 |
| 1,000,000 | Q6 sort+limit | 9.6 | 1.8 | 555.374 | 1,000,000 | 10 | 1.8 |
| 1,000,000 | Q7 early limit | 1.3 | 0.5 | 0.019 | 196 | 100 | 10.6 |
| 1,000,000 | Q8 sort+offset | 7.7 | 1.6 | 363.316 | 1,000,000 | 100 | 2.8 |

A second run on the same machine earlier that day gave execute times
within about 5% of these. Parse and plan times do not depend on the table
size. Their variation between rows of the table (1–10 µs for the same
query) comes from allocator and cache state after building large tables,
not from any real dependency.

## Observations

* **Scans and filters run at 11–21 million rows per second** on one core,
  and the rate is flat from 1K to 1M rows. Execution time is linear in
  the input size. The cost is dominated by cloning each row out of the
  table (`Vec<Value>`, including string allocations for `c`) and by
  per-value enum dispatch. Phases 2–3 (columnar batches, vectorised
  evaluation) target exactly this.
* **Early termination works.** Q7 reads 196 rows whatever the table size,
  so it takes about 19 µs at 1K and at 1M rows.
* **Sorting dominates the slow queries.** It runs at 2–4 M rows/s at
  100K–1M rows. That is the cost of a comparison sort over boxed
  `Value` keys: O(n log n), plus a materialised `(keys, row)` vector.
* **Q6 shows the missing optimiser.** It sorts all 1M rows to return 10,
  and is slower than Q5 because its first key is a string. A top-N
  operator for `ORDER BY ... LIMIT` (Phase 4) would make this O(n log k).
* **Memory.** The 1M-row table is about 145 MiB as rows, which is about
  150 bytes per row for 5 values. Each row is a separate heap allocation
  with a 24-byte `Vec` header and five 24-byte `Value` enums, plus the
  bytes of its string. Peak RSS of 615 MiB includes:
  * the generated rows;
  * the table;
  * Q1's 1M-row result;
  * Q5's sort buffer.

  A columnar layout should reduce the table to about 35 MiB:
  * 8 bytes per INT64 or FLOAT64 value;
  * the string bytes plus an offset;
  * 1 bit per BOOLEAN;
  * validity bitmaps.
