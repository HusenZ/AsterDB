# AsterDB architecture (design, pre-implementation)

> **Status:** this is the planned design. No component below is
> implemented yet. Each section names the roadmap phase that introduces the
> component. The design will be revised as phases land, and each phase
> updates this document to describe what actually exists.

## 1. Overview

AsterDB is a standalone analytical query engine. A query passes through
these stages, each implemented in this repository:

```
 SQL text
   │  lexer (tokens with source spans)
   ▼
 parser ──► AST
   │  binder / analyser (name resolution, types, catalog lookup)
   ▼
 logical plan ──► logical optimiser (rule-based rewrites)
   │  physical planner (operator and algorithm selection)
   ▼
 physical plan ──► pipeline builder
   │
   ▼
 vectorised executor ── batches of columns ──► results
   │        ▲
   │        │ memory manager (budgets, accounting)
   ▼        │ spill manager (temporary files)
 columnar storage / catalog
```

Design rules that apply to every phase:

* **No external engine.** SQLite, PostgreSQL, DuckDB, DataFusion, Polars
  and similar are never used to parse, plan, store or execute queries. They
  may appear only as *offline comparison tools* in benchmarks, and only if
  they are installed locally.
* **Deterministic results.** Unordered query results are compared as
  multisets. `ORDER BY` results are compared exactly. Parallel execution
  (Phase 7) must produce the same results as serial execution.
* **Errors, not panics.** Parse, bind, type and execution errors are values
  that carry source spans where relevant.
* **Local only.** No network, Docker, cloud or GPU dependencies. Builds
  must work offline from the local cargo cache.

## 2. Planned workspace layout

The Rust workspace is split by stage, so each stage can be tested on its
own. The crate names are provisional.

| Crate / directory | Responsibility | Phase |
|---|---|---|
| `crates/sql` | lexer, tokens, parser, AST, pretty-printer | 1 |
| `crates/types` | scalar types, values, schemas, null semantics | 1 (row values), 2 (columnar) |
| `crates/catalog` | tables, schemas, statistics metadata | 1 (in-memory), 2 |
| `crates/plan` | binder, logical plan, expression IR | 1 |
| `crates/exec` | executor: row-at-a-time in Phase 1, vectorised from Phase 3 | 1, 3 |
| `crates/storage` | columnar arrays, null bitmaps, batches, table storage | 2 |
| `crates/optimizer` | logical rewrite rules, physical planning, cost model | 4 |
| `crates/memory` | memory pools, budgets, accounting, spill files | 6 |
| `crates/asterdb` | public API (`Engine::execute(sql)`) and the `asterdb` CLI / REPL | 1 |
| `verify/` (Python) | reference model, data generators, differential tests | 1 (basic), 8 (full) |
| `bench/` | benchmark data generators and runners | 3 onwards |

## 3. Components

### 3.1 SQL front end (Phase 1)

* **Lexer.** It is hand-written. It handles keywords (case-insensitive),
  identifiers (plain and quoted), integer, decimal and string literals,
  operators, and comments. Every token carries a byte span.
* **Parser.** It is a hand-written recursive-descent parser for
  statements, with precedence climbing (Pratt) for expressions. It produces
  an AST and does no semantic analysis.
* **Phase 1 grammar:**
  ```
  SELECT [DISTINCT]? select_list FROM table [WHERE expr] [LIMIT n]
  ```
  `select_list` is made of expressions with optional `AS` aliases, or `*`.
  Expressions cover:
  * literals and column references;
  * arithmetic (`+ - * / %`), comparison (`= <> < <= > >=`) and boolean
    logic (`AND OR NOT`);
  * `IS [NOT] NULL` and parentheses.

  `DISTINCT` is accepted only if the Phase 1 executor supports it;
  otherwise it is rejected with a clear error. `ORDER BY`, `GROUP BY`,
  joins and subqueries are parsed only from the phases that execute them.
* **Errors** report the byte span and what the parser expected.

### 3.2 Binder and logical plan (Phase 1)

* The binder resolves table and column names against the catalog, infers
  expression types, and applies SQL three-valued logic rules for `NULL`.
* The logical plan is a tree of relational operators: `Scan`, `Filter`,
  `Projection` and `Limit` in Phase 1. `Join`, `Aggregate` and `Sort` come
  in Phase 5.
* The expression IR is typed, independent of the AST, and printable (for
  `EXPLAIN`).

### 3.3 Execution (Phase 1 basic, Phase 3 vectorised)

* **Phase 1:** a simple pull-based (Volcano-style) executor over
  in-memory row tables. Its purpose is to give every later phase a correct
  baseline and a test oracle.
* **Phase 3:** a vectorised, batch-at-a-time executor. Operators consume
  and produce batches of columns (target: about 1–4 K rows per batch).
  Expression evaluation is vectorised over arrays with null bitmaps.
  Operators are organised into pipelines separated by pipeline breakers
  (hash build, sort, aggregate).

### 3.4 Columnar storage (Phase 2)

* Typed column arrays (integers, floats, booleans, decimals, strings,
  dates) with validity bitmaps for nulls.
* Record batches: a schema plus equal-length columns. Table storage is a
  sequence of batches with per-batch metadata (row counts, min/max, null
  counts), which later feeds pruning and the cost model.
* Data loading from CSV, and possibly a simple native columnar file
  format. The format is decided in Phase 2.

### 3.5 Optimiser (Phase 4)

* Rule-based logical rewrites: constant folding, predicate simplification,
  predicate pushdown, projection pruning, limit pushdown.
* Physical planning: algorithm selection (for example hash join or
  sort-merge join), guided by statistics from storage metadata.
* `EXPLAIN` shows the logical and physical plans before and after
  optimisation.

### 3.6 Advanced operators (Phase 5)

* Hash join (inner and outer variants) and sort-merge join.
* Hash aggregation with the standard aggregate functions (`COUNT`, `SUM`,
  `AVG`, `MIN`, `MAX`).
* Sorting with multi-key `ORDER BY`, `NULLS FIRST/LAST`, and top-N for
  `ORDER BY ... LIMIT`.

### 3.7 Memory and disk (Phase 6)

* A memory manager that tracks allocations per query and per operator
  against configurable limits.
* Operators that can exceed their budget (hash join build, aggregation,
  sort) spill partitions or sorted runs to temporary files and merge them
  back.
* Spill files are always cleaned up, including on errors and cancellation.

### 3.8 Parallel execution (Phase 7)

* Morsel-driven parallelism: work is split into batches scheduled on a
  fixed worker pool.
* Parallel scan, filter, projection, partitioned hash join and aggregation,
  and parallel sort with a merge step.
* Determinism checks: for every query, parallel results must equal serial
  results (as multisets when the query is unordered).

### 3.9 Profiling and statistics (Phases 3–8)

* Per-operator counters: rows in and out, batches, time, peak memory,
  bytes spilled.
* `EXPLAIN ANALYZE`-style output and a machine-readable JSON form for
  benchmarks.

## 4. Verification strategy

* **Unit tests** for each crate: lexer, parser, binder, every operator.
* **SQL golden tests:** query files with expected results checked into the
  repository.
* **Independent Python reference model** (`verify/`). It is a deliberately
  simple, row-based evaluator of the supported SQL subset. It shares no
  code with the engine, and its semantics, including null semantics, are
  documented. Its basic form arrives in Phase 1; Phase 8 extends it to the
  full subset.
* **Differential testing:** randomly generated schemas, data and queries,
  produced deterministically from a seed, run through both the engine and
  the reference model. The results must match.
* **Benchmarks** with recorded machine details. Reproducible data
  generators replace downloaded datasets.

## 5. Out of scope (for the whole roadmap unless the plan changes)

* Transactions, concurrency control between writers, durability and
  write-ahead logging (AsterDB targets analytical, read-mostly workloads).
* Distributed execution across machines.
* Network protocol compatibility with existing databases.
