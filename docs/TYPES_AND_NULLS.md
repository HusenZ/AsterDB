# Data types, NULL semantics and evaluation rules

These rules define what AsterDB computes. The Rust engine and the
independent Python reference (`verify/asterdb_ref`) both implement them,
and the differential tests check that they agree on every generated query.

## Types

| Type | Values | Accepted names (API, CSV headers) |
|---|---|---|
| `BOOLEAN` | `true`, `false` | `BOOLEAN`, `BOOL` |
| `INT64` | signed 64-bit integers | `INT64`, `BIGINT`, `INT`, `INTEGER` |
| `FLOAT64` | IEEE-754 doubles, **finite only** | `FLOAT64`, `DOUBLE`, `FLOAT`, `REAL` |
| `UTF8` | Unicode strings | `UTF8`, `STRING`, `TEXT`, `VARCHAR` |

There is also a `NULL` type for expressions whose only possible value is
NULL, such as the literal `NULL` or `-NULL`. It is never a table column
type. When it meets a typed operand it takes that operand's type:
`NULL + 1` is `INT64`.

Every column and every expression has a **nullability** flag. Table
columns are nullable unless declared `NOT NULL`. An expression is nullable
if any input can be NULL, except `IS [NOT] NULL`, which is never NULL.

Floats in tables must be finite. NaN and infinities are rejected when a
table is created or a CSV file is loaded, and no expression can produce
one (see Arithmetic).

## Three-valued logic

`NULL` means "unknown". Comparisons and arithmetic with a NULL operand
give NULL. `AND`, `OR` and `NOT` follow SQL's three-valued logic:

| `a` | `b` | `a AND b` | `a OR b` |
|---|---|---|---|
| TRUE | NULL | NULL | TRUE |
| FALSE | NULL | FALSE | NULL |
| NULL | NULL | NULL | NULL |

`NOT NULL` is NULL. `x IS NULL` and `x IS NOT NULL` are always TRUE or
FALSE. `NULL = NULL` is NULL, not TRUE.

`WHERE` keeps a row only when the predicate is TRUE: rows where it is
FALSE **or NULL** are dropped. The predicate must have type `BOOLEAN` (or
`NULL`, which drops every row).

## Evaluation order

The order is fixed, so a query that can fail fails the same way every
time and in both implementations:

* Operands are evaluated **left to right**.
* `AND` evaluates its right operand only if the left one is not FALSE.
  `OR` evaluates its right operand only if the left one is not TRUE. So
  `b <> 0 AND a / b > 1` never divides by zero. A NULL left operand does
  **not** short-circuit, because the result can still depend on the right
  side.
* Arithmetic and comparisons evaluate both operands, even if the left one
  is NULL. So `NULL + 1 / 0` is a division-by-zero error.
* Rows are processed in table order. The first error stops the query.
  Rows past a `LIMIT` are never read when there is no `ORDER BY`. Rows
  skipped by `OFFSET` or cut by `LIMIT` are never projected. With
  `ORDER BY`, every row that passes `WHERE` has its sort keys evaluated
  before the first row is returned, unless the limit is `0`.

## Arithmetic

`+ - * /` accept numeric operands. `%` accepts only `INT64`. Unary `-`
and `+` accept numbers. There is no string concatenation and no implicit
conversion from strings or booleans.

| Operands | Result |
|---|---|
| INT64 with INT64 | INT64 |
| INT64 with FLOAT64 (either order) | FLOAT64: the INT64 is converted to the nearest double |
| FLOAT64 with FLOAT64 | FLOAT64 |

**INT64 rules**

* Overflow is an `overflow` error, never wrapping: `9223372036854775807 + 1`
  fails, and so do `-9223372036854775808 / -1` and
  `-(-9223372036854775808)`.
* `/` truncates toward zero: `7 / 2 = 3` and `-7 / 2 = -3`.
* `%` takes the sign of the dividend: `-7 % 2 = -1` and `7 % -2 = 1`.
  `-9223372036854775808 % -1 = 0`.
* Division or remainder by zero is a `division_by_zero` error.

**FLOAT64 rules**

* Division by `0.0` or `-0.0` is a `division_by_zero` error (no
  infinities).
* A result that is not finite (for example `1e308 * 10`) is an `overflow`
  error.
* Otherwise IEEE-754 double arithmetic applies, with round-to-nearest.
  `-0.0` is a distinct value that prints as `-0.0`.

## Comparison

`= <> != < <= > >=` compare two values of compatible types:

* **Numbers.** INT64 and FLOAT64 compare by **exact mathematical value**,
  with no rounding: `9007199254740993 = 9007199254740992.0` is FALSE, even
  though converting the integer to a double would make them equal.
  `0.0 = -0.0` is TRUE.
* **Strings** compare by Unicode code point, so `'B' < 'a'` and
  `'é' > 'z'`. There is no collation or case folding.
* **Booleans**: `FALSE < TRUE`.
* Any other pair of types (for example INT64 with UTF8) is a `type_error`
  at planning time.

## Ordering

`ORDER BY` uses the same comparison, with these additions:

* NULLs sort **last** in ascending order and **first** in descending
  order. `NULLS FIRST` or `NULLS LAST` overrides this.
* `0.0` and `-0.0` are equal for sorting.
* The sort is **stable**: rows with equal keys keep their input (table)
  order. Results are therefore fully deterministic.
* Each key is evaluated once per row.

## Output

* The table format prints NULL as `NULL`. CSV output prints it as an
  empty unquoted field, and JSON output as `null`.
* FLOAT64 values always print with a decimal point or exponent (`3.0`,
  `1e300`, `-0.0`), so they cannot be confused with integers.
* Result schemas report each column's type and nullability. A column whose
  expression has the `NULL` type reports type `NULL`.

## Errors

Every failure is a value of type `asterdb::Error`: a kind, a message and,
for errors in SQL text, a line and column. Nothing in the engine panics on
bad input. The kinds and their stable codes (as used in JSON output and by
the Python reference) are:

| Code | Meaning |
|---|---|
| `syntax_error` | Malformed SQL |
| `unsupported` | Valid SQL that is not implemented, or nesting past the limits |
| `unknown_table` | A table or qualifier that does not exist |
| `unknown_column` | A column that does not exist, or an `ORDER BY` position out of range |
| `ambiguous_column` | An `ORDER BY` name that matches several different output columns |
| `duplicate_table` | Registering a table name that already exists |
| `duplicate_column` | A table schema with two columns of the same name |
| `type_error` | Operands of the wrong type, or a non-BOOLEAN `WHERE` |
| `invalid_data` | Table rows that do not match the schema, or a malformed CSV file |
| `division_by_zero` | `/` or `%` by zero |
| `overflow` | An INT64 or FLOAT64 result, or a literal, out of range |
| `io_error` | A file could not be read |
| `internal_error` | A bug in AsterDB (never expected) |
