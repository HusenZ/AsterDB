# AsterDB SQL reference (Phase 1)

This page describes the SQL that AsterDB accepts **today**. Anything not
listed here is rejected: with an `unsupported` error if it is valid SQL
that a later phase will add, or with a `syntax_error` otherwise. For types,
NULL handling and arithmetic, see [`TYPES_AND_NULLS.md`](TYPES_AND_NULLS.md).

## Statements

```
statement   := select | EXPLAIN select
select      := SELECT select_item [, select_item]...
               [FROM table_name [[AS] alias]]
               [WHERE expr]
               [ORDER BY order_item [, order_item]...]
               [limit_offset]
select_item := *
             | name.*
             | expr [[AS] alias]
order_item  := expr [ASC | DESC] [NULLS FIRST | NULLS LAST]
limit_offset:= LIMIT count [OFFSET count]
             | OFFSET count [LIMIT count]
count       := non-negative integer literal  (LIMIT also accepts ALL)
```

* One statement per `Engine::execute` call. A single trailing `;` is
  allowed. The CLI and `Engine::execute_script` split scripts into
  statements.
* `FROM` is optional. Without it the query reads one row with no columns,
  so `SELECT 1 + 1` returns one row. `*` needs a `FROM` clause.
* `*` expands to every column of the table, and `t.*` to every column of
  the table bound as `t`. Both may appear several times and be mixed with
  expressions: `SELECT *, a * 2 AS b, t.* FROM t`.
* `EXPLAIN` returns the logical plan as rows of text (see below) and does
  not execute the query.

## Names

* Keywords are case-insensitive.
* **Unquoted identifiers are folded to lower case**: `SELECT Name FROM T`
  reads column `name` of table `t`.
* **Quoted identifiers** (`"Team"`, `"my col"`, `"a""b"`) keep their exact
  spelling. Table and column names are case-sensitive, so a column created
  as `Team` must be written `"Team"`. Error messages suggest the right
  spelling when only the case differs.
* An identifier starts with a letter or `_` and continues with letters,
  digits or `_`. Letters may be any Unicode letters.
* Reserved words cannot be used as unquoted names. Quote them instead:
  `SELECT "order" FROM t`. The reserved words are:
  `ALL ALTER AND AS ASC BETWEEN BY CASE CAST CREATE CROSS DELETE DESC
  DISTINCT DROP ELSE END EXCEPT EXISTS EXPLAIN FALSE FETCH FROM FULL GROUP
  HAVING ILIKE IN INNER INSERT INTERSECT INTO IS JOIN LEFT LIKE LIMIT
  NATURAL NOT NULL OFFSET ON OR ORDER OUTER RIGHT SELECT SET TABLE THEN TRUE
  UNION UPDATE USING VALUES WHEN WHERE WINDOW WITH`.
  `NULLS`, `FIRST` and `LAST` are not reserved.
* A column reference is `column` or `qualifier.column`. When the table has
  an alias, the qualifier must be the alias (`FROM people AS p` makes
  `p.age` valid and `people.age` an `unknown_table` error), as in standard
  SQL.

## Literals

| Literal | Examples | Type |
|---|---|---|
| Integer | `0`, `42`, `-9223372036854775808` | INT64 (an out-of-range literal is an `overflow` error) |
| Float | `1.5`, `.5`, `3.`, `1e3`, `2.5E-4` | FLOAT64 (a literal that rounds to infinity is an `overflow` error) |
| String | `'text'`, `'it''s'`, `''` | UTF8 (`''` inside a string is one quote) |
| Boolean | `TRUE`, `FALSE` | BOOLEAN |
| Null | `NULL` | NULL (takes its type from context) |

A `-` directly before a number literal is part of the literal, so
`-9223372036854775808` is valid even though `9223372036854775808` is not.
Numbers followed directly by letters (`12abc`) or a second `.` (`1.2.3`)
are syntax errors.

## Operators

From lowest to highest precedence:

| Precedence | Operators | Associativity |
|---|---|---|
| 1 | `OR` | left |
| 2 | `AND` | left |
| 3 | `NOT` | prefix |
| 4 | `IS NULL`, `IS NOT NULL` | postfix |
| 5 | `=`, `<>`, `!=`, `<`, `<=`, `>`, `>=` | none: `a < b < c` is an error |
| 6 | `+`, `-` | left |
| 7 | `*`, `/`, `%` | left |
| 8 | unary `-`, unary `+` | prefix |

Parentheses override precedence. `NOT` cannot appear directly as the
operand of a comparison or arithmetic operator: write `a = (NOT b)`, not
`a = NOT b`. This matches PostgreSQL.

## Comments and whitespace

`-- to end of line` and `/* block */` comments are allowed anywhere that
whitespace is. Block comments nest: `/* a /* b */ c */` is one comment.

## Output column names

1. The alias, if there is one.
2. Otherwise, for a plain column reference, the column name (`p.age`
   gives `age`).
3. Otherwise, the expression's source text as written, with whitespace
   preserved: `SELECT a+1` gives a column named `a+1`.

Output column names do not need to be unique.

## ORDER BY

Each `ORDER BY` item is resolved in this order:

1. A plain integer literal is a **position** in the select list, from 1:
   `ORDER BY 2 DESC`. Position 0 or a position past the end is an error.
2. An unqualified name that matches an **output column name** (usually an
   alias) sorts by that output column: `SELECT a * 2 AS d ... ORDER BY d`.
   If several output columns have that name and they are different
   expressions, the name is `ambiguous_column`.
3. Otherwise the item is an **expression over the input columns**, which
   need not appear in the select list: `SELECT name FROM t ORDER BY age`.

Sorting is stable. Ascending order puts NULLs last and descending order
puts them first, unless `NULLS FIRST` or `NULLS LAST` says otherwise. See
[`TYPES_AND_NULLS.md`](TYPES_AND_NULLS.md#ordering) for how values compare.

## LIMIT and OFFSET

* `LIMIT n` returns at most `n` rows. `LIMIT ALL` means no limit.
* `OFFSET n` skips the first `n` rows (after sorting).
* They can appear in either order, each at most once. Their values must be
  non-negative integer literals; expressions and parameters are not
  supported.
* Execution stops pulling rows once the limit is reached. Rows that are
  skipped or not returned are never projected, so an expression that would
  fail on them does not fail. Without `ORDER BY`, rows that are never read
  are also never filtered.

## EXPLAIN

`EXPLAIN SELECT ...` returns one `UTF8` column named `plan`, with one row
per plan line:

```
Projection: name, (salary * 1.1) AS raised
  Limit: 5
    Offset: 2
      Sort: (salary * 1.1) DESC NULLS FIRST
        Filter: (age >= 30)
          Scan: employees AS e rows=20
```

The plan has a fixed shape. Operators that the query does not need are
left out:

```
Projection > Limit > Offset > Sort > Filter > (Scan | SingleRow)
```

Expressions in plans are printed fully parenthesised, so the evaluation
order is explicit. `Engine::logical_plan` returns the plan as a value, and
`LogicalPlan::explain_verbose` adds the schema of every node.

## Not supported yet

These are recognised and rejected with an `unsupported` error that names
the feature, or a `syntax_error` where they cannot be recognised:

| Feature | Planned for |
|---|---|
| Joins, multiple tables in `FROM`, `USING`, `NATURAL` | Phase 5 |
| `GROUP BY`, `HAVING`, aggregate functions, `DISTINCT` | Phase 5 |
| Scalar functions (`abs(x)`, `lower(s)`, ...), `CAST`, `CASE` | not yet scheduled |
| `IN`, `LIKE`, `ILIKE`, `BETWEEN`, `IS TRUE`/`IS FALSE` | not yet scheduled |
| Subqueries, `EXISTS`, `WITH`, `UNION`/`INTERSECT`/`EXCEPT` | not yet scheduled |
| `CREATE`, `INSERT`, `UPDATE`, `DELETE`, `DROP` | not planned: tables come from the API or CSV |
| Window functions, `FETCH`, schema-qualified names | not yet scheduled |
| Expressions in `LIMIT`/`OFFSET` | not yet scheduled |

## Limits

* Expression trees are at most **256 levels** deep (`a + b` is 2 levels:
  the `+` and its operands). A long chain like `a + a + ... + a` with 255
  terms is accepted.
* Parentheses and prefix operators (`NOT`, unary `-`) nest at most **64
  levels**.
* Exceeding either limit is an `unsupported` error, never a crash.
