# AsterDB

**An analytical SQL query engine built from scratch in Rust.**

AsterDB parses, plans and executes SQL with its own lexer, parser,
binder, logical planner and executor. It is not a wrapper around SQLite,
PostgreSQL, DuckDB, DataFusion or any other engine, and it uses no
third-party crates. A separate Python reference implementation checks
its results through differential testing.

## Status

**Phase 1 (SQL foundation) is complete and awaiting review.** AsterDB
runs `SELECT` queries over in-memory tables:

* filtering, projection and expressions;
* three-valued NULL logic and checked arithmetic;
* multi-key sorting, `LIMIT` and `OFFSET`;
* `EXPLAIN`.

Storage is row-oriented and execution is row-at-a-time, single-threaded
and unoptimised. Columnar storage, vectorisation, the optimiser, joins and
aggregation are later phases.

| Phase | Scope | Status |
|---|---|---|
| 1 | SQL foundation: lexer, parser, AST, binder, logical plans, row executor (scan, filter, project, sort, limit, offset), engine API, CLI, Python reference, differential tests | **Done** (awaiting review) |
| 2 | Columnar storage: column arrays, validity bitmaps, batches, metadata | Not started |
| 3 | Vectorised execution: batch processing, vectorised operators, pipelines | Not started |
| 4 | Query optimisation: rewrites, predicate pushdown, projection pruning, top-N | Not started |
| 5 | Advanced operators: hash join, sort-merge join, aggregation, `DISTINCT` | Not started |
| 6 | Memory and disk: memory limits, buffer management, spill to disk | Not started |
| 7 | Parallel execution: parallel operators, scheduling, deterministic results | Not started |
| 8 | Verification and performance: full reference model, large benchmarks, profiling | Not started |

## Quick start

You need Rust (stable, 2024 edition) and, for the verification suite,
Python 3.11 or newer. Nothing is downloaded: there are no dependencies.

```bash
# The rustup toolchain on the development machine is not on PATH by default:
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"

cargo build --release
target/release/asterdb --sample -c "SELECT name, department, salary FROM employees
    WHERE remote AND salary > 120000 ORDER BY salary DESC LIMIT 3"
```

```
+--------------+-------------+----------+
| name         | department  | salary   |
+--------------+-------------+----------+
| Bilal Hassan | Engineering | 162500.5 |
| Chen Wei     | Engineering | 141000.0 |
| Søren Berg   | Engineering | 139500.0 |
+--------------+-------------+----------+
(3 rows)
```

### Command-line interface

```bash
asterdb --sample                                  # interactive shell with sample tables
asterdb -l data/sample/cities.csv -c "SELECT * FROM cities WHERE population IS NULL"
asterdb -l people=/path/to/people.csv -f queries.sql --format json
asterdb --sample --explain -c "SELECT name FROM employees WHERE age > 40 ORDER BY age"
asterdb --sample --timing -c "SELECT department, salary FROM employees ORDER BY salary DESC LIMIT 2"
```

Options:

* `-l/--load [NAME=]PATH` loads a CSV file;
* `--sample` registers the built-in `employees` and `cities` tables;
* `-c SQL` or a positional argument runs SQL;
* `-f FILE` runs a script;
* `--batch FILE` runs one statement per line and continues after errors;
* `--format table|csv|json` chooses the output;
* `--explain` shows plans instead of running queries;
* `--timing` prints timings and row counts to stderr.

The interactive shell accepts multi-line statements and `.tables`,
`.schema [t]`, `.load`, `.sample`, `.format`, `.timing`, `.explain`,
`.help` and `.quit`. Piped standard input runs through the same shell.
The exit status is 0 on success, 1 when a statement fails and 2 for bad
arguments.

Errors point at the problem:

```
Error: unknown column at line 1, column 8: column `nme` does not exist in `employees`
  SELECT nme FROM employees
         ^
```

### Library API

```rust
use asterdb::{DataType, Engine, Field, Schema, Value};

let mut engine = Engine::new();
engine.register_table(
    "t",
    Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::nullable("score", DataType::Float64),
    ]),
    vec![
        vec![Value::Int64(1), Value::Float64(2.5)],
        vec![Value::Int64(2), Value::Null],
    ],
)?;
let result = engine.execute("SELECT id, score * 2 AS s FROM t ORDER BY s DESC")?;
assert_eq!(result.rows[0], vec![Value::Int64(2), Value::Null]); // NULLs first in DESC
println!("{}", result.to_table_string());
```

`Engine` also provides:

* `register_csv` and `register_csv_str`;
* `explain`, `logical_plan` and `execute_script`;
* `describe_table` and `drop_table`.

`Engine` is `Sync`, so several threads can run queries at once.

## Supported SQL

```sql
[EXPLAIN] SELECT { * | t.* | expr [[AS] alias] } [, ...]
[FROM table [[AS] alias]]
[WHERE predicate]
[ORDER BY { expr | position | output_name } [ASC|DESC] [NULLS FIRST|LAST] [, ...]]
[LIMIT n | ALL] [OFFSET n]
```

The supported syntax:

* Types: `BOOLEAN`, `INT64`, `FLOAT64`, `UTF8`.
* Literals: `42`, `1.5e3`, `'it''s'`, `TRUE`, `NULL`.
* Operators:
  * arithmetic: `+ - * / %`;
  * comparison: `= <> != < <= > >=`;
  * logic: `AND OR NOT`;
  * `IS [NOT] NULL`;
  * parentheses.
* Unquoted names fold to lower case. `"Quoted"` names keep their exact
  spelling.

The semantics are specified precisely:

* SQL three-valued logic;
* INT64 overflow and division by zero are errors, never wrapping or
  infinity;
* `/` truncates toward zero;
* INT64 and FLOAT64 compare exactly;
* sorting is stable, with NULLs last ascending and first descending;
* evaluation is left to right and short-circuits.

Unsupported SQL (joins, `GROUP BY`, functions, `IN`, `LIKE`, subqueries,
DDL and DML) is rejected with an `unsupported` error that names the
feature.

* [`docs/SQL.md`](docs/SQL.md): grammar, names, operators, ORDER BY
  resolution, EXPLAIN, limits.
* [`docs/TYPES_AND_NULLS.md`](docs/TYPES_AND_NULLS.md): types, NULLs,
  arithmetic, comparison, ordering, evaluation order, error codes.

### CSV files

The first line is a header. A column can declare its type, otherwise the
type is inferred:

```
id:INT64 NOT NULL,name:UTF8,score:FLOAT64,active
1,Ann,9.5,true
2,"Bob ""B"" Jones",,false
```

An empty unquoted field is NULL, and `""` is an empty string. CSV output
(`--format csv`) uses the same format, so results load back unchanged.

## Verification

The correctness checks have three layers:

1. **Rust tests (94).** These are unit tests for every stage, API and CLI
   integration tests, randomized checks against brute-force computation,
   and adversarial tests:
   * 60,000 random SQL and CSV inputs;
   * maximum-depth expressions on a small stack;
   * a million nested parentheses;
   * megabyte literals;
   * thousands of columns.
2. **An independent Python reference** (`verify/asterdb_ref`, standard
   library only). It has its own lexer, parser, type checker and
   evaluator, written from the documentation. It never calls the engine.
3. **Differential testing** (`verify/differential.py`). Seeded random
   datasets and queries, plus mutated queries, run through both
   implementations. Schemas, types, nullability, row order and values
   (floats bit-exact) must match, or both must fail with the same error
   code. A 20-seed campaign agreed on all 25,080 queries, covering
   15,313 successful queries and 1,674,559 compared rows. Injected faults
   in the reference are all detected, so agreement is meaningful.

```bash
cargo test --workspace
cargo build --release && python3 -m unittest discover -s verify -v
```

Details: [`docs/TESTING.md`](docs/TESTING.md).

## Performance (Phase 1 baseline)

These numbers are for a single thread on an Apple M4, measured with
`bench/run.sh` on 1M rows:

* scans and filters run at 11–21 M rows/s;
* a full sort takes 0.48 s;
* `LIMIT 100` without `ORDER BY` stops after 196 rows, whatever the table
  size.

These numbers are a baseline for the columnar and vectorised phases, not a
comparison with other systems. Method, environment and the full results:
[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md).

## Repository layout

```
crates/asterdb/          engine library and the asterdb CLI
  src/sql/               tokens, lexer, parser
  src/ast.rs             syntax tree and SQL printer
  src/types.rs           data types, values, schemas
  src/storage.rs         validated in-memory tables
  src/catalog.rs         table registry
  src/expressions/       bound expressions and the evaluator
  src/logical/           logical plans, EXPLAIN, binder
  src/execution/         physical operators and execution
  src/engine/            Engine API, CSV loader, output formats, samples
  src/main.rs            CLI
  tests/                 API, CLI and adversarial tests
crates/asterdb-bench/    benchmark binary
bench/run.sh             benchmark runner (writes bench/out/)
verify/                  Python reference model and differential tests
data/sample/             sample CSV tables
docs/                    architecture, SQL, types and NULLs, testing, benchmarks
PLAN.md                  roadmap and phase status
HANDOFF.md               current state, limitations, next steps
```

## Design principles

* **From scratch.** Every stage is implemented here, with no external
  query engine and no third-party crates.
* **Correctness first, verified independently.** Semantics are written
  down, implemented twice, and compared on generated workloads.
* **Errors, not panics.** Bad input of any kind produces a structured
  error with a position.
* **Measured performance.** No speed claim without a reproducible
  benchmark.
* **Local and self-contained.** There is no Docker, cloud or GPU, and
  builds are offline.

FastAPI and React + TypeScript front ends are optional future components.
They are not part of any planned phase and do not exist.

## License

AsterDB is released under the [MIT License](LICENSE).
