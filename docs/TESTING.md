# Testing AsterDB

## Quick reference

```bash
export PATH="$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"  # if cargo is not on PATH

cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo test --workspace --release
cargo build --workspace --release            # also builds target/release/asterdb for verify/

python3 -m unittest discover -s verify -v    # reference tests and differential tests
python3 verify/differential.py --seeds 1-20 --queries 1000 --mutations 250   # larger campaign
```

The differential tests need a built `asterdb` binary. They look for it in
`$ASTERDB_BIN`, then `target/release/asterdb`, then
`target/debug/asterdb`.

All tooling is offline: the Rust code has no third-party crates, and the
Python code uses only the standard library (`unittest`, no `pytest`).

## Rust tests

| Suite | Location | What it covers |
|---|---|---|
| Unit tests (69) | `#[cfg(test)]` modules in `crates/asterdb/src` | Lexer: tokens, positions, escapes, nested comments, malformed numbers. Parser: precedence, associativity, chained comparisons, `NOT` placement, unsupported features, nesting limits, round-trip printing. Types and comparisons. Table validation. Catalog. Binder: names, aliases, qualifiers, `*`, ORDER BY resolution, type errors. Evaluator: three-valued logic, short-circuiting, checked arithmetic, truncating division, remainder signs, float edge cases. Operators and metrics, including early termination and lazy sorting. CSV parsing and inference. Output formats |
| Engine API (8) | `tests/engine_api.rs` | End-to-end queries through `Engine`, `EXPLAIN`, script execution, error positions, a 300,000-row randomized check against a brute-force Rust computation, concurrent queries from several threads |
| CLI (9) | `tests/cli.rs` | The real `asterdb` binary: one-shot queries, `--load`, `--sample`, all three output formats, CSV round-tripping, `--batch` continuing after errors, the piped shell with dot-commands, error rendering and exit status 0/1/2 |
| Adversarial (7) | `tests/adversarial.rs` | 20,000 random byte strings and 20,000 random token sequences (no panic, no `internal_error`, well-formed results); the deepest accepted expressions (a 255-term chain, 251 OR-ed comparisons, 64 parentheses, 63 `NOT`s) run on a 2 MiB thread stack; a million `(` and half a million `-` or `NOT` fail cleanly; 1 MiB string literals, 5,000-column select lists, 100,000-character names, 1,000 sort keys; Unicode, NUL and bidi characters in names and literals; INT64 and FLOAT64 boundaries; 20,000 random CSV inputs |
| Doctest (1) | `src/engine/mod.rs` | The `Engine` example compiles and runs |

The randomized Rust tests use a fixed-seed LCG, so failures reproduce
exactly.

## Python reference model

`verify/asterdb_ref` is an **independent** implementation of the Phase 1
SQL subset in pure Python:

| File | Contents |
|---|---|
| `lexer.py` | tokenizer, from the lexical rules in `docs/SQL.md` |
| `parser.py` | Pratt parser producing a tuple-based AST, with the same nesting limits and `unsupported` classification |
| `engine.py` | CSV reader (typed headers), binder and type checker, evaluator, and a lazy pipeline: filter generator → sort (only when the first row is needed) → offset/limit → projection per returned row |
| `errors.py` | `RefError(code, message, line, column)`, using the engine's stable error codes |

It never imports, calls or shares code with the Rust engine. It was
written from the documented semantics, not translated from the Rust
source. Its algorithms differ where possible:

* Python's arbitrary-precision integers with explicit INT64 range checks,
  instead of checked machine arithmetic;
* Python's exact mixed int/float comparison, instead of AsterDB's
  hand-written `compare_int_float`;
* `functools.cmp_to_key` with Python's stable `list.sort`;
* generators for laziness.

`verify/test_reference.py` (14 tests) checks the reference alone against
hand-computed expectations. These cover tokens, precedence, CSV reading,
result schemas, arithmetic edge cases, three-valued logic, comparisons,
sorting, laziness, binding errors, and a regression test for the defect
below.

## Differential testing

`verify/differential.py`, for each seed:

1. **Generates datasets** (`generate.make_datasets`). There are four
   tables:
   * `people`: 30–70 rows (shuffled ids), with an INT64 NOT NULL id and nullable UTF8,
     INT64, FLOAT64 and BOOLEAN columns, plus a quoted mixed-case column
     `"Team"`;
   * `metrics`: 1,500 rows, with many duplicate values so sort stability
     matters;
   * `empty`: no rows;
   * `single`: one row.

   Values include NULLs, INT64 extremes, `-0.0`, `2^53 + 1`, large and
   tiny floats, empty strings, and strings with quotes, commas, newlines
   and non-ASCII characters.
2. **Writes them as CSV** and loads them into both systems: the engine
   through `--load`, the reference through its own CSV reader. A full scan
   of every table must reproduce the generated values exactly.
3. **Generates queries** (`generate.QueryGenerator`):
   * typed random expressions, printed with minimal, precedence-aware
     parentheses plus random extra ones;
   * aliases, `*` and `t.*`, `WHERE`;
   * `ORDER BY` with positions, aliases and expressions, `ASC`/`DESC` and
     `NULLS FIRST/LAST`;
   * `LIMIT`/`OFFSET` in either order;
   * queries without `FROM`;
   * guarded divisions (`b <> 0 AND a / b > 1`);
   * deliberately ill-typed expressions and unknown names.

   **Mutations** of those queries (deleted, duplicated or replaced
   characters) exercise the lexer and parser error paths.
4. **Runs every query** through `asterdb --batch --format json` (one JSON
   result per line) and through the reference.
5. **Compares the outcomes.** When both succeed, the column names, types
   and nullability must match. The rows must match in order, value by
   value:
   * a NULL equals only a NULL;
   * an INT64 never equals a FLOAT64;
   * booleans are distinct from integers;
   * floats must be equal and have the same sign, so `-0.0 ≠ 0.0`;
   * every value must have its column's declared type.

   When both fail, the error codes must match. Any other combination is a
   mismatch.

`verify/test_differential.py` runs 5 seeds × 754 queries (600 generated +
150 mutations + 4 full scans). It also checks that the workload is not
trivial: more than a third of the queries succeed, more than 1,000 rows
are compared per seed, and at least 6 different error codes occur.

### Is the harness sensitive?

Agreement is only meaningful if the harness would notice a disagreement.
`HarnessSensitivityTests` injects seven known faults into the reference
and asserts that the differential run reports mismatches for each:

* floor division instead of truncation;
* Python's remainder sign;
* no INT64 overflow check;
* flipped NULL ordering;
* an unstable sort;
* eager `AND`;
* eager `OR`.

All seven are detected.

### Results

The large campaign was run while finishing Phase 1: 20 seeds × 1,254
queries.

```
queries: 25080, agreed: 25080, mismatches: 0
  both succeeded: 15313 (1674559 rows compared)
  both failed with ambiguous_column: 193
  both failed with division_by_zero: 709
  both failed with overflow: 1647
  both failed with syntax_error: 3958
  both failed with type_error: 1047
  both failed with unknown_column: 1489
  both failed with unknown_table: 438
  both failed with unsupported: 286
```

### Discrepancies found

1. **Sorting under `LIMIT 0`** (a defect in the reference). The first
   20-seed run found 127 mismatches, all of the same kind: a query with
   `ORDER BY <key that fails on some row> LIMIT 0`.
   * The engine returned zero rows. Its `LimitExec` never pulls from its
     input when the limit is 0, so the sort keys are never evaluated.
   * The reference sorted eagerly before applying the limit, and reported
     the key's error.

   The documented semantics say rows are produced lazily, so the
   reference was wrong. Its sort now runs only when the first row is
   requested. Regression tests were added on both sides
   (`test_limit_zero_never_sorts` in Python;
   `limit_stops_the_pipeline_early` in `execution`).

No engine defect was found by the differential tests. Earlier defects in
the engine were caught by the Rust unit and adversarial tests during
development. One example is a stack overflow on deep nesting in debug
builds, which led to the Pratt-loop parser and `MAX_NESTING`.

## Adding tests

* A semantic rule changes: update `docs/TYPES_AND_NULLS.md` first, then
  the engine and the reference, and add a hand-computed test on each side.
* A new SQL feature: extend `generate.QueryGenerator` so the differential
  suite exercises it, and extend `HarnessSensitivityTests` if the feature
  has a semantic edge that could plausibly be implemented wrongly.
