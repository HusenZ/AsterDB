# AsterDB

**A high-performance analytical query engine built from scratch in Rust.**

AsterDB is a standalone engine for analytical (OLAP) SQL queries. It has
its own SQL parser, planner, optimiser, columnar storage and vectorised
executor. It is not a wrapper around SQLite, PostgreSQL, DuckDB, DataFusion
or any other query engine, and it never delegates query execution to one.

## Status

**Early development. No engine code exists yet.**

The repository currently holds the project plan, the architecture design
and the roadmap. Implementation starts with Phase 1 (SQL foundation), which
has not begun. Everything in "Goals" below is *planned* functionality, not
something AsterDB can do today.

| Phase | Scope | Status |
|---|---|---|
| 1 | SQL foundation: lexer, parser, AST, logical plans, basic execution, filter/project/expressions | Not started |
| 2 | Columnar storage: column representation, data types, nulls, batches, metadata | Not started |
| 3 | Vectorised execution: batch processing, vectorised operators, pipelines | Not started |
| 4 | Query optimisation: logical rewrites, predicate pushdown, projection pruning, physical plan selection | Not started |
| 5 | Advanced operators: hash join, sort-merge join, aggregation, sorting | Not started |
| 6 | Memory and disk: memory limits, buffer management, spill to disk | Not started |
| 7 | Parallel execution: parallel operators, worker scheduling, synchronisation, deterministic results | Not started |
| 8 | Verification and performance: Python reference model, differential testing, large benchmarks, profiling, hardening | Not started |

See [`PLAN.md`](PLAN.md) for the detailed roadmap and
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the design.

## Goals (planned)

When the roadmap is complete, AsterDB is intended to provide:

* SQL parsing into a typed abstract syntax tree;
* logical and physical query plans;
* columnar in-memory storage with explicit null handling;
* vectorised, batch-at-a-time query execution;
* rule-based and cost-guided query optimisation;
* hash joins and sort-merge joins;
* aggregations and sorting;
* memory accounting with configurable limits;
* spilling to disk when an operator exceeds its memory budget;
* parallel query execution across CPU cores;
* query profiling and per-operator execution statistics (`EXPLAIN ANALYZE`
  style).

## Design principles

* **From scratch.** Parsing, planning, optimisation, storage and execution
  are all implemented in this repository.
* **Correctness first, verified independently.** A separate Python
  reference implementation and differential tests check the engine's
  results. Every operator must produce deterministic, verifiable output.
* **Measured performance.** Benchmarks and profiling drive optimisation
  work. No speed claim goes in the documentation without a reproducible
  measurement.
* **Local and self-contained.** Everything runs on a desktop machine:
  no Docker, no cloud services, no GPU, and no external database engine.

## Technology

| Part | Technology | Status |
|---|---|---|
| Query engine | Rust | planned (Phase 1 onwards) |
| Reference model, differential tests, data generators | Python (standard library first) | planned (Phase 1 tests, Phase 8 in full) |
| HTTP API | FastAPI | optional future component, not planned for any current phase |
| Web UI | React + TypeScript | optional future component, not planned for any current phase |

## Repository layout

```
README.md            this file
PLAN.md              roadmap, phase scopes and status
HANDOFF.md           current state and next steps
LICENSE              MIT
docs/ARCHITECTURE.md planned architecture
```

The Rust workspace, Python verification packages, tests and benchmarks are
added from Phase 1 onwards, as described in `docs/ARCHITECTURE.md`.

## Building and running

There is nothing to build yet. Build, test and usage instructions will be
added with the first Phase 1 code.

## License

AsterDB is released under the [MIT License](LICENSE).
