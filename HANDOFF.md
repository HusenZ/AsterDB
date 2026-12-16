# AsterDB — Handoff

## Current state (2026-12-16)

**Phase 1 (SQL foundation) is complete and awaiting review.** Phase 2 has
not started and starts only after explicit approval.

AsterDB is a working SQL query engine for `SELECT` over in-memory tables:

* lexer → Pratt parser → AST → binder → logical plan → pull-based
  physical operators → results;
* `WHERE`, expressions, three-valued logic, checked arithmetic;
* multi-key stable `ORDER BY` with `NULLS FIRST/LAST`, `LIMIT`, `OFFSET`;
* `EXPLAIN`;
* an `Engine` library API, CSV loading with typed headers, and the
  `asterdb` CLI and interactive shell with table, CSV and JSON output.

The specifications are in `docs/`:

* [`ARCHITECTURE.md`](docs/ARCHITECTURE.md): module design;
* [`SQL.md`](docs/SQL.md): the accepted SQL;
* [`TYPES_AND_NULLS.md`](docs/TYPES_AND_NULLS.md): semantics;
* [`TESTING.md`](docs/TESTING.md): the test strategy and results;
* [`BENCHMARKS.md`](docs/BENCHMARKS.md): the method and results.

### Verification status (all executed at the end of Phase 1)

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | clean |
| `cargo test --workspace` (debug) | 94 passed: 69 unit, 8 engine API, 9 CLI, 7 adversarial, 1 doctest |
| `cargo test --workspace --release` | 94 passed |
| `cargo build --workspace --release` | succeeds |
| `python3 -m unittest discover -s verify` | 22 passed: 14 reference, 1 differential (5 seeds × 754 queries), 7 harness-sensitivity |
| Differential campaign, 20 seeds × 1,254 queries | 25,080 of 25,080 agree, 0 mismatches |
| `bench/run.sh` (1K / 100K / 1M rows) | see `docs/BENCHMARKS.md` |

## Repository

* Public repository: <https://github.com/HusenZ/AsterDB>, branch `master`.
* Commits: the initial commit `5e9eba4` (plan and architecture), then one
  commit per Phase 1 milestone (`git log --oneline`).
* There are no dependencies, and builds are offline
  (`.cargo/config.toml`). The release profile sets `strip = "none"`,
  because this machine's `rust-objcopy` cannot load libLLVM.
* On the development machine, the toolchain is at
  `~/.rustup/toolchains/stable-aarch64-apple-darwin/bin`, which is **not
  on `PATH`**. Export it before running `cargo`.

## Where things are

| Need to... | Look at |
|---|---|
| change the grammar | `crates/asterdb/src/sql/parser.rs` (and `verify/asterdb_ref/parser.py`) |
| change semantics | `docs/TYPES_AND_NULLS.md` first, then `expressions/eval.rs`, `logical/binder.rs` and `verify/asterdb_ref/engine.py` |
| add an operator | `logical/mod.rs` (node + EXPLAIN), `logical/binder.rs`, `execution/operators.rs`, `execution/mod.rs` |
| change the CLI | `crates/asterdb/src/main.rs`, `tests/cli.rs` |
| extend random testing | `verify/generate.py` (`QueryGenerator`), `verify/test_differential.py` |

## Known limitations (Phase 1)

**SQL**

* One table per query: no joins and no multiple `FROM` items.
* No `GROUP BY`, aggregates, `DISTINCT`, `HAVING`, window functions,
  subqueries, `WITH` or set operations.
* No scalar functions, `CAST`, `CASE`, `IN`, `LIKE`, `BETWEEN`, or
  `IS TRUE`/`IS FALSE`.
* No string concatenation. `%` is INT64-only.
* No DDL or DML. Tables come only from the API or CSV files.
* `LIMIT`/`OFFSET` accept integer literals only, not expressions or
  parameters.
* `ORDER BY 1` is a position, as in PostgreSQL. A parenthesised `(1)` is
  also treated as a position, because the parser drops redundant
  parentheses. Write `1 + 0` to sort by a constant.
* Only four data types (BOOLEAN, INT64, FLOAT64, UTF8). There are no
  dates, timestamps, decimals or narrower integers.
* Strings compare by code point, with no collations.

**Engine**

* Row-oriented storage: each row is a `Vec<Value>`, about 150 bytes per
  row for 5 columns. The 1M-row benchmark table uses 145 MiB.
* Row-at-a-time execution: a scan clones every row it reads. It runs at
  11–21 M rows/s on one core.
* No optimiser: no predicate or projection pushdown, no constant folding,
  no top-N. `ORDER BY ... LIMIT 10` sorts the whole input.
* Single-threaded execution per query. Separate queries can run
  concurrently, because `Engine` is `Sync`.
* Everything is in memory: no persistence, no memory limits, no spilling.
  A sort materialises its whole input.
* Tables are immutable once registered. To change one, replace it with
  `register_or_replace`.
* CSV loading reads the whole file into memory. There is no streaming
  loader.

**Verification**

* The reference model covers exactly the Phase 1 subset. The query
  generator never produces `EXPLAIN`, so plans are tested with Rust unit
  tests and golden strings only.
* The random tests use fixed seeds. There is no coverage-guided fuzzing,
  because `cargo-fuzz` is not available offline.

## Proposed Phase 2 architecture: columnar storage

*This is a proposal for review. None of it is implemented.*

**Goal:** replace row storage with typed columnar arrays and batches,
without changing any query result. The Phase 1 executor keeps working on
top of the new storage, and the existing tests (Rust and differential)
become the regression suite.

### Data layout (`storage::column`)

```rust
pub struct Bitmap { bits: Vec<u64>, len: usize }   // validity: 1 = valid

pub enum Column {
    Boolean { values: Bitmap, validity: Option<Bitmap> },
    Int64   { values: Vec<i64>, validity: Option<Bitmap> },
    Float64 { values: Vec<f64>, validity: Option<Bitmap> },
    Utf8    { offsets: Vec<u32>, data: Vec<u8>, validity: Option<Bitmap> },
}

pub struct Batch {                        // a horizontal slice of a table
    schema: Arc<Schema>,
    columns: Vec<Arc<Column>>,            // equal lengths
    num_rows: usize,
    stats: Vec<ColumnStats>,              // per column: null_count, min, max
}

pub struct Table { name: String, schema: Arc<Schema>, batches: Vec<Batch> }
```

* `validity` is `None` when a column has no NULLs, so there is no bitmap
  cost for NOT NULL data.
* UTF8 uses `u32` offsets (4 GiB per column per batch). A batch that
  would exceed this is split.
* Batches have a configurable target size, default 8,192 rows.
* The expected footprint for the benchmark table is about 35 MiB at 1M
  rows, against 145 MiB today.
* Min and max per batch are computed at load time. Phase 4 uses them for
  pruning.

### Loading and building

* A `ColumnBuilder` per type appends values and NULLs, then `finish()`es
  into a `Column`.
* `Table::from_rows` keeps the existing `register_table(name, schema,
  rows)` API working by building columns from rows. Validation (arity,
  type, NOT NULL, finite floats) is unchanged.
* The CSV loader appends straight into builders: no intermediate
  `Vec<Value>` rows, and streaming over the input in batches. Type
  inference runs a first pass over a sample, or over the whole file when
  the header declares no types, as today.

### Executor integration

* `ScanExec` reads batches and yields rows by materialising
  `Value`s on demand. This adapter is the only executor change in
  Phase 2. Every operator above it stays as it is, so results are
  identical by construction.
* `EXPLAIN` shows `Scan: t rows=N batches=B`.
* `RecordBatch` (query results) stays row-based in Phase 2. Columnar
  results arrive with the vectorised executor in Phase 3.

### Verification and benchmarks for Phase 2

* Unit tests for bitmaps, builders and columns: empty columns, all-NULL
  columns, columns of exactly the batch size and one row more, `u32`
  offset boundaries, `-0.0`, and non-ASCII strings.
* Property-style round trips:
  * rows → columns → rows;
  * CSV → columns → CSV;
  * with random schemas and seeds.
* The full Phase 1 suite and the differential campaign must pass
  unchanged, run with several batch sizes (1, 7 and 8,192) to exercise
  batch boundaries.
* Benchmarks: table memory, CSV load throughput, and scan throughput
  through the adapter, against the Phase 1 numbers in
  `docs/BENCHMARKS.md`.

### Explicitly not in Phase 2

* Vectorised operators (Phase 3).
* Using statistics for pruning (Phase 4).
* Compression, dictionary encoding and a native file format. These can be
  proposed separately if wanted.
* Persistence.

### Open questions for the Phase 2 review

1. Batch size default: 8,192 rows, or configurable per table only?
2. Should UTF8 use `u32` offsets (smaller) or `u64` offsets (no 4 GiB
   batch limit)?
3. Should Phase 2 add a native columnar file format for fast reloads, or
   leave persistence out of scope as it is now?
4. Should dictionary encoding for low-cardinality strings be in Phase 2,
   or wait until vectorisation can exploit it?

## Project origin

This repository previously held an unrelated earlier project. On
2026-12-16 it was deliberately reset for AsterDB: the GitHub repository
was renamed, the Git history was replaced by a new initial commit, and the
local folder was renamed. None of the earlier project's code or history is
part of AsterDB. A full local backup of the previous repository is stored
outside this project, at `../FlowGuard-backup-2026-12-16/` (see its
`MANIFEST.txt`). Keep that backup; it is not needed to build AsterDB.
