# AsterDB architecture

> **Status:** Phase 1 is implemented. Sections 1–4 describe the code as it
> is. Section 5 describes the planned design for later phases, which has
> not been implemented. Each phase updates this document.

## 1. Overview

A query passes through these stages, each implemented in this repository
with no third-party crates:

```
 SQL text
   │  sql::lexer      tokens with line/column positions
   ▼
 sql::parser ──► ast::Statement        (Pratt parser for expressions)
   │  logical::binder  names → column indexes, type checking, ORDER BY
   ▼                   resolution, output names
 logical::LogicalPlan  (bound, typed expressions::BoundExpr inside)
   │  execution::create_physical_plan
   ▼
 physical operators (pull-based, one row at a time)
   │  pull rows from the root
   ▼
 engine::QueryResult (schema + rows + metrics) ──► table / CSV / JSON
```

Tables live in an in-memory `catalog::Catalog` as validated row vectors
(`storage::Table`). They are registered through the API or loaded from CSV
files with typed headers.

Rules that apply everywhere:

* **No external engine.** Nothing delegates parsing, planning or execution
  to another database or dataframe library.
* **Errors are values.** Every failure is an `asterdb::Error` with a kind,
  a message and, for SQL errors, a position. Malformed input, deep nesting
  and arithmetic overflow cannot cause a panic or a stack overflow. The
  adversarial and randomized tests check this.
* **Deterministic results.** Evaluation order, sort stability and NULL
  ordering are all specified (see [`TYPES_AND_NULLS.md`](TYPES_AND_NULLS.md)),
  so every query has exactly one correct result, row order included.
* **Local only.** No network, Docker, cloud or GPU. Cargo is configured
  for offline builds (`.cargo/config.toml`).

## 2. Workspace layout

| Path | Contents |
|---|---|
| `crates/asterdb` | the engine library (`asterdb`) and the `asterdb` CLI binary |
| `crates/asterdb-bench` | the benchmark binary (`asterdb-bench`) |
| `verify/` | the independent Python reference model and the differential tests |
| `bench/run.sh` | runs the benchmark and records the environment (results go to the git-ignored `bench/out/`) |
| `data/sample/` | sample CSV tables embedded in the CLI (`--sample`) |
| `docs/` | this document, the SQL reference, types and NULLs, testing, benchmarks |

Phase 1 is a single library crate with one module per stage. The module
boundaries follow the planned crate split. While the modules are small,
separate crates would only add build overhead. A module becomes its own
crate when a later phase makes it large or gives it an independent user.

## 3. Modules of `crates/asterdb`

| Module | Responsibility | Main items |
|---|---|---|
| `error` | Structured errors with positions, stable codes, caret rendering | `Error`, `ErrorKind`, `Position`, `Result` |
| `sql::token`, `sql::lexer` | Tokenization: keywords, plain and quoted identifiers (unquoted ones folded to lower case), numbers, strings, operators, nested comments | `tokenize`, `Token`, `TokenKind`, `Keyword` |
| `sql::parser` | Recursive descent for statements, Pratt parsing for expressions, nesting limits, `unsupported` classification of later-phase SQL | `parse_statement`, `parse_statements`, `parse_expression` |
| `ast` | Syntax tree, with a `Display` that prints canonical, fully parenthesised SQL | `Statement`, `Select`, `SelectItem`, `Expr`, `ExprKind`, `BinaryOp` |
| `types` | Data types, values, type rules, exact numeric comparison, schemas | `DataType`, `Value`, `Field`, `Schema`, `compare_values` |
| `storage` | Validated in-memory row tables with per-column statistics, and result batches | `Table`, `RecordBatch`, `Row`, `ColumnStats` |
| `catalog` | Named tables: register, replace, drop, look up, describe | `Catalog`, `TableInfo` |
| `expressions` | Bound, typed expression IR (column references are indexes), and the evaluator | `BoundExpr`, `BoundExprKind`, `eval::evaluate` |
| `logical` | Logical plan nodes, `EXPLAIN` text, and the binder that builds plans from the AST | `LogicalPlan`, `SortKey`, `binder::bind_statement` |
| `execution` | Physical operators, the physical planner and execution metrics | `create_physical_plan`, `execute`, `ExecutionMetrics` |
| `engine` | Public API, CSV loader, output formats, sample tables | `Engine`, `QueryResult`, `csv::read_csv`, `format::to_table` |

### 3.1 Front end

The **lexer** produces tokens with character-based line and column
positions, so error carets line up under non-ASCII text. Malformed numbers
(`12abc`, `1.2.3`, `1e`) are rejected at the lexer, not passed on.

The **parser** is hand-written:

* statements use recursive descent;
* expressions use a single Pratt loop (`expr_bp`) with explicit binding
  powers (OR=1, AND=2, NOT=3, IS=4, comparison=5, additive=6,
  multiplicative=7, prefix=8);
* comparisons do not chain;
* `NOT` is accepted only where its precedence allows (PostgreSQL rules);
* `-` before a number literal is folded into the literal, so
  `-9223372036854775808` parses.

Recursion is bounded twice:

* `MAX_NESTING = 64` for parentheses and prefix operators, checked
  *before* recursing;
* `MAX_EXPR_DEPTH = 256` for the depth of the resulting tree.

So hostile input such as a million `(` gets a clean `unsupported` error.
Syntax that later phases will support (joins, `GROUP BY`, functions,
`IN`, `DISTINCT`, ...) is detected and reported as `unsupported`, with the
feature named, rather than as a confusing syntax error.

### 3.2 Binder and logical plan

The binder (`logical::binder`) turns an AST into a `LogicalPlan`:

1. **Scope.** It resolves the `FROM` table in the catalog. The binding
   name is the alias if there is one, else the table name. Without `FROM`
   it uses a one-row, zero-column source (`SingleRow`).
2. **WHERE.** It binds the predicate and requires `BOOLEAN` (or `NULL`).
3. **Select list.** It expands `*` and `t.*`, binds each expression and
   computes the output column names (alias, else column name, else the
   source text).
4. **ORDER BY.** It resolves each key as a position, then an output
   column name, then an input expression (see `docs/SQL.md`). Keys
   that refer to the select list are rebound against the *input*, because
   sorting happens below projection.
5. **Type checking.** Every expression gets a type and a nullability flag
   (`binary_result_type`). Mismatches are `type_error`s with the
   operator's position.
6. **Plan.** The plan is always this shape, with unneeded nodes left out:
   `Projection > Limit > Offset > Sort > Filter > Scan|SingleRow`.

`BoundExpr` replaces names with column indexes, so evaluation does no name
lookups. `LogicalPlan::explain` prints the tree, and `explain_verbose`
adds schemas.

There is deliberately **no optimiser** in Phase 1. The plan shape is
fixed, and the only "optimisation" is the early termination that the
pull model gives for free (section 3.3).

### 3.3 Execution

The physical operators implement a pull-based (Volcano) interface:

```rust
trait Operator {
    fn schema(&self) -> &Arc<Schema>;
    fn next(&mut self) -> Result<Option<Row>>;
    fn collect_metrics(&self, out: &mut Vec<OperatorMetrics>);
}
```

| Operator | Behaviour |
|---|---|
| `ScanExec` | Clones rows from the shared `Arc<Table>` one at a time, and counts rows scanned |
| `SingleRowExec` | Yields one empty row (`SELECT` without `FROM`) |
| `FilterExec` | Evaluates the predicate and keeps rows where it is TRUE |
| `SortExec` | On the first `next`, drains its input, evaluates each key once per row, and stable-sorts `(keys, row)` pairs; then yields them |
| `OffsetExec` | Discards the first *n* rows |
| `LimitExec` | Returns `None` once *n* rows have been returned, **without pulling its input again** |
| `ProjectionExec` | Evaluates the output expressions for each row it returns |

Because the plan is pulled from the root:

* `LIMIT` without `ORDER BY` stops the scan early. The benchmark's Q7
  scans 196 of 1,000,000 rows.
* Rows cut by `LIMIT` or skipped by `OFFSET` are never projected.
* `LIMIT 0` never reads its input.

The expression evaluator (`expressions::eval`) implements the rules in
`TYPES_AND_NULLS.md`:

* three-valued logic with left-decided short-circuiting;
* checked INT64 arithmetic;
* IEEE-754 doubles with errors for non-finite results and division by
  zero;
* exact comparison between INT64 and FLOAT64.

`execute` returns a `RecordBatch` and `ExecutionMetrics` (rows scanned,
rows returned, rows out of each operator). The engine adds parse, plan and
execute timings. The CLI prints them with `--timing`.

### 3.4 Engine, CSV and CLI

`Engine` owns a `Catalog` and runs SQL text:

* `execute(sql)` runs parse → bind → execute;
* `explain(sql)` and `logical_plan(sql)` return the plan;
* `execute_script(sql)` runs several statements;
* `register_table(name, schema, rows)` and `register_csv(name, path)`
  add tables.

`execute` takes `&self`, and `Engine` is `Sync`, so several threads can
query one engine at once. The `engine_api` tests do this.

The CSV loader is RFC 4180 with an optional typed header
(`id:INT64 NOT NULL,name:UTF8,...`):

* columns without a declared type are inferred;
* an empty unquoted field is NULL, while `""` is an empty string;
* errors give the line number.

The `asterdb` CLI supports:

* one-shot queries (`-c`, positional SQL), script files (`-f`) and
  line-per-query batches (`--batch`, which continues after errors);
* an interactive shell with dot-commands (`.tables`, `.schema`, `.load`,
  `.sample`, `.format`, `.timing`, `.explain`);
* the output formats `table`, `csv` (round-trips through the loader) and
  `json` (one object per statement, errors included).

Exit status is 0 on success, 1 when a statement fails and 2 for usage
errors.

## 4. Verification architecture

```
 verify/generate.py ── seed ──► datasets (CSV, typed headers) + queries
            │                                 │
            ▼                                 ▼
 asterdb --load ... --batch q.sql --format json      verify/asterdb_ref (pure Python)
            │                                 │
            └──────────► verify/differential.py ◄──────┘
                         compares schemas, types, nullability,
                         row order, values (floats bit-exact), error codes
```

The Python reference is a separate implementation written from the
documented semantics. It has its own lexer, Pratt parser, binder and
evaluator. It uses Python's arbitrary-precision integers with explicit
INT64 range checks, and Python's built-in int/float comparison, which is
exact (an algorithm independent of the engine's `compare_int_float`). It
never imports, calls or shares code with the Rust engine. The only
interface between the two is the CLI's JSON output. See
[`TESTING.md`](TESTING.md).

## 5. Planned architecture (Phases 2–8, not implemented)

### 5.1 Phase 2: columnar storage

* Typed column arrays (`Int64Array`, `Float64Array`, `BooleanArray`
  bit-packed, `Utf8Array` with offsets and one data buffer), each with a
  validity bitmap.
* Tables as a sequence of record batches (target about 4–64 K rows each),
  with per-batch metadata: row count, null count, min and max.
* The CSV loader builds batches directly.
* The Phase 1 row executor reads columnar tables through a row adapter.
  Results must be identical, and the differential suite runs unchanged.

### 5.2 Phase 3: vectorised execution

* Operators exchange record batches, not rows. Expressions are evaluated
  over whole arrays, with selection vectors for filters.
* Pipelines separated by pipeline breakers (sort; later hash build and
  aggregate).
* The Phase 1 executor stays as an in-tree test oracle.

### 5.3 Phases 4–8

| Phase | Planned components |
|---|---|
| 4: Optimisation | constant folding, predicate simplification and pushdown, projection pruning, top-N for `ORDER BY ... LIMIT`, `EXPLAIN` before and after optimisation, statistics from batch metadata |
| 5: Advanced operators | hash join and sort-merge join, hash aggregation (`GROUP BY`, `COUNT/SUM/AVG/MIN/MAX`), `DISTINCT` |
| 6: Memory and disk | per-query and per-operator memory budgets and accounting; spilling of sort runs, hash partitions and aggregation state to temporary files, with guaranteed cleanup |
| 7: Parallelism | morsel-driven scheduling on a worker pool; parallel scan, filter, project, partitioned join and aggregation, parallel sort with merge; checks that parallel results equal serial results |
| 8: Verification and performance | the reference model extended to the full SQL subset; larger differential campaigns; profiling and hardening |

## 6. Out of scope for the whole roadmap

* Transactions, concurrency control between writers, durability and
  write-ahead logging. AsterDB targets analytical, read-mostly workloads.
* Distributed execution across machines.
* Network protocol compatibility with existing databases.
