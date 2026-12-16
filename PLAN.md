# AsterDB — Project plan

AsterDB is an analytical SQL query engine built from scratch in Rust, with
Python used for independent verification. This plan defines the roadmap,
the constraints, and the scope of each phase. Every phase ends with a
review: the next phase starts only after explicit approval.

## Status

| Item | Status |
|---|---|
| Project setup: repository, licence, plan, architecture design | **Done** (initial commit) |
| Phase 1: SQL foundation | **In progress** (milestones below) |
| Phases 2–8 | Not started |

## Phase 1 implementation milestones

Phase 1 is delivered as eight reviewable commits. Each commit builds and
passes its own tests.

| # | Milestone | Deliverables | Status |
|---|---|---|---|
| 1 | SQL lexer and tokens | `error` (structured errors with line/column positions), `sql::token`, `sql::lexer`: keywords, identifiers, quoted identifiers, numbers, strings with `''` escapes, operators, comments; lexer tests | Pending |
| 2 | AST and parser | `ast` (statements, expressions, canonical SQL printer), `sql::parser`: recursive descent with precedence climbing; SELECT/FROM/WHERE, aliases, `*`, ORDER BY, LIMIT, OFFSET, EXPLAIN; clear errors for unsupported syntax; nesting limit; parser tests and printer round-trip tests | Pending |
| 3 | Types, catalog, storage | `types` (DataType, Value, Field, Schema, type rules), `storage` (validated in-memory row tables, query result batches), `catalog` (registration, lookup, duplicates); tests | Pending |
| 4 | Logical plans | `expressions` (bound, typed expression IR), `logical` (Scan, SingleRow, Filter, Projection, Sort, Offset, Limit; binder with name resolution and type checking; EXPLAIN text); tests | Pending |
| 5 | Execution | expression evaluator (three-valued logic, checked arithmetic, exact numeric comparison), pull-based operators (scan, filter, project, sort, offset, limit), physical planner, execution metrics; tests | Pending |
| 6 | Engine API and CLI | `engine` (`Engine::new`, `register_table`, `execute`, `explain`), CSV loader with typed headers, `asterdb` CLI (one-shot queries, script files, REPL, table/JSON/CSV output, EXPLAIN), sample datasets; integration and CLI tests | Pending |
| 7 | Python reference and differential testing | independent Python lexer, parser, type checker and evaluator (`verify/`); deterministic dataset and query generators; Rust-vs-Python differential tests; reference unit tests | Pending |
| 8 | Docs, benchmarks, hardening | benchmark binary and runner (1K/100K/1M rows), adversarial input tests, documentation (README, ARCHITECTURE, SQL reference, types and NULL semantics, testing, benchmarks), final quality gate | Pending |

### Phase 1 design decisions

* **One library crate, many modules.** `crates/asterdb` holds the modules
  `error`, `sql` (tokens, lexer, parser), `ast`, `types`, `catalog`,
  `storage`, `expressions`, `logical`, `execution` and `engine`, plus the
  `asterdb` binary. Module boundaries mirror the planned crate split. The
  modules are small in Phase 1, so separate crates would add build overhead
  without adding isolation. The split into crates can happen when Phase 2
  or 3 makes a module large.
* **No third-party dependencies.** The engine, CLI, JSON output and CSV
  loader use only `std`. Builds are offline and reproducible.
* **Row-oriented storage in Phase 1.** Tables are validated vectors of rows.
  Columnar storage is Phase 2.
* **Pull-based (Volcano) execution**, one row at a time. This is a correct
  baseline and the test oracle for the vectorised executor of Phase 3.
* **Deterministic semantics**, documented in `docs/TYPES_AND_NULLS.md`:
  * PostgreSQL-style three-valued logic;
  * checked integer arithmetic (overflow is an error);
  * division by zero is an error;
  * a non-finite float result is an error;
  * exact comparison between Int64 and Float64;
  * stable sorting, with `NULLS LAST` for ascending and `NULLS FIRST` for
    descending order by default;
  * lazy, left-to-right evaluation order, so the same query fails with
    the same error on both implementations.

## Constraints

* **Rust** for the database engine. **Python** for the reference model,
  data generators and differential tests.
* Everything runs locally on a desktop: **no Docker, no cloud, no GPU**.
* **No external database engine as the execution backend.** SQLite,
  PostgreSQL, DuckDB, DataFusion and Polars may be used only as optional,
  local, offline comparison tools in benchmarks, never inside AsterDB.
* Builds must work **offline** with the crates available in the local
  cargo cache. Python verification code uses the standard library unless a
  dependency is explicitly agreed.
* FastAPI and React + TypeScript front ends are **optional future
  components**. They are not part of any phase below.
* Honest documentation: planned features are labelled as planned, and
  performance claims need reproducible measurements.

## Development environment (recorded 2026-12-16)

| Item | Value |
|---|---|
| Machine | Apple M4, 10 cores, 16 GiB RAM, macOS (Darwin 27.2, arm64) |
| Rust | rustup stable 1.100.1 with clippy and rustfmt. `~/.rustup/toolchains/stable-aarch64-apple-darwin/bin` is **not on `PATH` by default**. The toolchain's `rust-objcopy` cannot load its bundled libLLVM, so release profiles should set `strip = "none"` |
| Python | 3.14.4 (`python3`), also 3.12 and 3.11. `pytest` is not installed, so tests use `unittest` |
| Network | Not assumed |

## Roadmap

### Phase 1 — SQL foundation

Goal: run simple `SELECT` queries end to end with a correct, well-tested
baseline executor.

* A SQL lexer with byte spans and a hand-written recursive-descent parser
  (Pratt parsing for expressions).
* An AST for `SELECT ... FROM ... WHERE ... LIMIT`, with expressions:
  * literals and column references;
  * arithmetic, comparison and boolean operators;
  * `IS [NOT] NULL` and parentheses.
* A binder that resolves names against an in-memory catalog and checks
  types, using SQL three-valued null logic.
* Logical plans: `Scan`, `Filter`, `Projection`, `Limit`, with `EXPLAIN`
  output.
* A basic (row-at-a-time, pull-based) execution engine over in-memory
  tables, loaded from CSV or created through the API.
* A CLI or REPL (`asterdb`) and a library API.
* Tests:
  * unit tests for every stage;
  * SQL golden tests;
  * a first Python reference evaluator with differential tests for the
    Phase 1 subset.

Phase 1 excludes columnar storage, vectorisation, the optimiser, joins,
aggregation, sorting and parallelism.

### Phase 2 — Columnar storage

* Column-oriented arrays for the supported data types.
* Data types and null handling (validity bitmaps).
* Storage batches with metadata (row counts, min/max, null counts).
* A loader from CSV into columnar tables. The Phase 1 executor reads from
  columnar storage through an adapter.

### Phase 3 — Vectorised execution

* Batch-at-a-time processing.
* Vectorised expression evaluation and operators (scan, filter,
  projection, limit).
* An execution pipeline model with pipeline breakers, and per-operator
  statistics.
* The Phase 1 executor stays as a test oracle.

### Phase 4 — Query optimisation

* Logical optimisation: constant folding, predicate simplification.
* Predicate pushdown and projection pruning.
* Physical plan selection using storage statistics. `EXPLAIN` shows the
  plans before and after optimisation.

### Phase 5 — Advanced operators

* Hash joins and sort-merge joins.
* Aggregations (`GROUP BY` with `COUNT`, `SUM`, `AVG`, `MIN`, `MAX`).
* Sorting (`ORDER BY`, multi-key, null ordering, top-N).

### Phase 6 — Memory and disk management

* Memory limits per query and per operator.
* Buffer management and memory accounting.
* Spill-to-disk for hash join, aggregation and sort, with guaranteed
  cleanup of temporary files.

### Phase 7 — Parallel query execution

* Parallel operators: scan, filter, projection, partitioned hash join,
  aggregation, parallel sort.
* Worker scheduling (morsel-driven) and synchronisation.
* Deterministic result verification: parallel results must equal serial
  results.

### Phase 8 — Verification and performance

* An independent Python reference implementation covering the full
  supported SQL subset.
* Differential testing on generated schemas, data and queries.
* Benchmarks on large generated datasets, with recorded machine details.
* Performance profiling and reliability hardening: error paths,
  resource limits, fuzzing of the parser.

## Phase completion criteria (every phase)

1. All new functionality has tests. `cargo fmt --check`,
   `cargo clippy -D warnings` and all tests pass.
2. Documentation (README status table, PLAN, HANDOFF, ARCHITECTURE) is
   updated to describe what actually exists.
3. Commits are logical and each one builds.
4. The phase ends with a written report, and work stops until it is
   reviewed and approved.
