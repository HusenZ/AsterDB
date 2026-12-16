"""Deterministic generators for differential testing.

* :func:`make_datasets` builds tables (as CSV text with typed headers) from
  a seed. They mix ordinary values with edge cases: NULLs, empty strings,
  quotes, commas, newlines and non-ASCII text, INT64 extremes, -0.0, values
  that collide after int-to-float conversion, and many duplicates (so that
  sort stability matters).
* :class:`QueryGenerator` builds random SELECT statements within the
  supported subset, mostly well-typed, sometimes deliberately wrong (type
  errors, unknown names, out-of-range ORDER BY positions), plus
  character-level mutations of valid queries to exercise lexer and parser
  errors.

Everything is driven by ``random.Random(seed)``, so a seed reproduces the
exact same data and queries.
"""

import random

I64_MIN = -(2**63)
I64_MAX = 2**63 - 1

# Column specs per table: (name, type, nullable).
TABLES = {
    "people": [
        ("id", "INT64", False),
        ("name", "UTF8", True),
        ("age", "INT64", True),
        ("score", "FLOAT64", True),
        ("active", "BOOLEAN", True),
        ("Team", "UTF8", True),
    ],
    "metrics": [
        ("k", "INT64", False),
        ("a", "INT64", True),
        ("b", "INT64", True),
        ("x", "FLOAT64", True),
        ("y", "FLOAT64", True),
        ("flag", "BOOLEAN", True),
        ("label", "UTF8", True),
    ],
    "empty": [
        ("id", "INT64", False),
        ("v", "FLOAT64", True),
        ("s", "UTF8", True),
        ("f", "BOOLEAN", True),
    ],
    "single": [
        ("n", "INT64", True),
        ("t", "UTF8", True),
    ],
}

STRINGS = [
    "alpha", "beta", "Beta", "gamma", "", " lead", "trail ", "a,b", 'say "hi"',
    "it's", "multi\nline", "ünïcödé", "日本", "zzz", "NULL", "0", "-", "a\tb",
]
LABELS = ["red", "green", "blue", "Red", ""]


def _csv_field(v, typ):
    if v is None:
        return ""
    if typ == "BOOLEAN":
        return "true" if v else "false"
    if typ == "FLOAT64":
        return repr(float(v))
    if typ == "INT64":
        return str(v)
    if v == "" or any(c in v for c in ',"\n\r') or v != v.strip():
        return '"' + v.replace('"', '""') + '"'
    return v


def to_csv(columns, rows):
    header = ",".join(
        "%s:%s%s" % (n, t, "" if nullable else " NOT NULL") for n, t, nullable in columns
    )
    lines = [header]
    for row in rows:
        lines.append(",".join(_csv_field(v, c[1]) for v, c in zip(row, columns)))
    return "\n".join(lines) + "\n"


def _maybe_null(rng, value, p=0.15):
    return None if rng.random() < p else value


def make_datasets(seed, metrics_rows=1500):
    """Returns {table_name: (columns, rows)} for a seed."""
    rng = random.Random(seed * 7919 + 1)
    out = {}

    n = rng.randint(30, 70)
    ids = list(range(1, n + 1))
    rng.shuffle(ids)
    people = []
    for i in ids:
        score = rng.choice(
            [rng.uniform(-100, 100), round(rng.uniform(0, 10), 1), 0.0, -0.0, 0.1, 2.5, 1e300, -1e-300]
        )
        people.append(
            [
                i,
                _maybe_null(rng, rng.choice(STRINGS)),
                _maybe_null(rng, rng.choice([rng.randint(-5, 90), 0, 1, I64_MAX, I64_MIN])),
                _maybe_null(rng, score),
                _maybe_null(rng, rng.random() < 0.5),
                _maybe_null(rng, rng.choice(["Red", "blue", "Green", "red"])),
            ]
        )
    out["people"] = (TABLES["people"], people)

    metrics = []
    for k in range(metrics_rows):
        a = rng.choice(
            [rng.randint(-1000, 1000)] * 6
            + [rng.randint(-(2**40), 2**40), I64_MAX - rng.randint(0, 3), I64_MIN + rng.randint(0, 3), 2**53 + 1]
        )
        metrics.append(
            [
                k,
                _maybe_null(rng, a, 0.1),
                _maybe_null(rng, rng.randint(-3, 3), 0.1),
                _maybe_null(rng, rng.choice([round(rng.uniform(-50, 50), 2), float(rng.randint(-3, 3)), 0.5]), 0.1),
                _maybe_null(rng, rng.choice([rng.uniform(-1e6, 1e6), 1e308, -0.0, float(2**53)]), 0.1),
                _maybe_null(rng, rng.random() < 0.3, 0.2),
                _maybe_null(rng, rng.choice(LABELS), 0.1),
            ]
        )
    out["metrics"] = (TABLES["metrics"], metrics)
    out["empty"] = (TABLES["empty"], [])
    out["single"] = (TABLES["single"], [[_maybe_null(rng, rng.randint(-9, 9), 0.3), _maybe_null(rng, "x", 0.3)]])
    return out


# ------------------------------------------------------------------ queries

P_OR, P_AND, P_NOT, P_IS, P_CMP, P_ADD, P_MUL, P_PREFIX, P_PRIMARY = range(1, 10)
BIN_PREC = {
    "OR": P_OR, "AND": P_AND,
    "=": P_CMP, "<>": P_CMP, "!=": P_CMP, "<": P_CMP, "<=": P_CMP, ">": P_CMP, ">=": P_CMP,
    "+": P_ADD, "-": P_ADD, "*": P_MUL, "/": P_MUL, "%": P_MUL,
}
KEYWORDS_LOWER = {"select", "from", "where", "order", "by", "limit", "offset", "and", "or", "not", "null", "is", "as"}


def quote_ident(name):
    plain = (
        name
        and (name[0].islower() or name[0] == "_")
        and all(c.islower() or c.isdigit() or c == "_" for c in name)
        and name.isascii()
        and name not in KEYWORDS_LOWER
    )
    return name if plain else '"' + name.replace('"', '""') + '"'


class Node:
    """A generated expression: SQL text plus its precedence level."""

    def __init__(self, sql, prec):
        self.sql = sql
        self.prec = prec


class QueryGenerator:
    def __init__(self, seed):
        self.rng = random.Random(seed)

    # -- expressions ----------------------------------------------------

    def wrap(self, node, min_prec, strict=False):
        """Parenthesises `node` if it binds more loosely than required."""
        need = node.prec <= min_prec if strict else node.prec < min_prec
        if need or self.rng.random() < 0.08:
            return "(" + node.sql + ")"
        return node.sql

    def binary(self, op, left, right):
        p = BIN_PREC[op]
        # Comparisons do not chain: the left operand must bind more tightly.
        l = self.wrap(left, p, strict=(p == P_CMP))
        r = self.wrap(right, p, strict=True)
        return Node("%s %s %s" % (l, op, r), p)

    def column(self, typ):
        cols = [c for c in self.columns if c[1] == typ]
        if not cols:
            return None
        name = self.rng.choice(cols)[0]
        sql = quote_ident(name)
        if self.binding and self.rng.random() < 0.25:
            sql = quote_ident(self.binding) + "." + sql
        return Node(sql, P_PRIMARY)

    def literal(self, typ):
        r = self.rng
        if typ == "INT64":
            v = r.choice([r.randint(-10, 10), r.randint(0, 3), r.randint(-(2**20), 2**20), I64_MAX, I64_MIN, 2**53 + 1, 0])
            return Node(str(v), P_PRIMARY)
        if typ == "FLOAT64":
            v = r.choice([0.5, 2.0, -1.5, 0.1, 1e300, -0.0, 3.25, 1e-5, float(r.randint(-5, 5))])
            text = repr(v)
            if r.random() < 0.2 and v == 2.0:
                text = "2."
            if r.random() < 0.2 and v == 0.5:
                text = ".5e0"
            return Node(text, P_PRIMARY)
        if typ == "UTF8":
            s = r.choice(["alpha", "Beta", "", "it''s", "zzz", "a,b", "日本", "red", "0"])
            return Node("'" + s + "'", P_PRIMARY)
        if typ == "BOOLEAN":
            return Node(r.choice(["TRUE", "FALSE", "true"]), P_PRIMARY)
        return Node("NULL", P_PRIMARY)

    def expr(self, typ, depth):
        r = self.rng
        leaf = depth <= 0 or r.random() < 0.3
        if r.random() < 0.06:
            return Node("NULL", P_PRIMARY)
        if leaf:
            if self.columns and r.random() < 0.65:
                c = self.column(typ)
                if c is not None:
                    return c
            return self.literal(typ)
        d = depth - 1
        if typ == "BOOLEAN" and r.random() < 0.12:
            guarded = self.guarded_division()
            if guarded is not None:
                return guarded
        if typ == "BOOLEAN":
            choice = r.random()
            if choice < 0.35:
                t = r.choice(["INT64", "FLOAT64", "UTF8", "BOOLEAN", "INT64"])
                t2 = t if t not in ("INT64", "FLOAT64") else r.choice(["INT64", "FLOAT64"])
                op = r.choice(["=", "<>", "!=", "<", "<=", ">", ">="])
                return self.binary(op, self.expr(t, d), self.expr(t2, d))
            if choice < 0.6:
                return self.binary(r.choice(["AND", "OR"]), self.expr("BOOLEAN", d), self.expr("BOOLEAN", d))
            if choice < 0.75:
                operand = self.expr("BOOLEAN", d)
                return Node("NOT " + self.wrap(operand, P_NOT), P_NOT)
            operand = self.expr(r.choice(["INT64", "FLOAT64", "UTF8", "BOOLEAN"]), d)
            return Node(
                self.wrap(operand, P_IS) + (" IS NOT NULL" if r.random() < 0.5 else " IS NULL"),
                P_IS,
            )
        if typ in ("INT64", "FLOAT64"):
            choice = r.random()
            if choice < 0.15:
                operand = self.expr(typ, d)
                sign = r.choice(["-", "+", "-"])
                return Node(sign + " " + self.wrap(operand, P_PREFIX), P_PREFIX)
            if typ == "INT64":
                op = r.choice(["+", "-", "*", "/", "%", "+", "-", "*"])
                return self.binary(op, self.expr("INT64", d), self.expr("INT64", d))
            op = r.choice(["+", "-", "*", "/"])
            lt, rt = r.choice([("FLOAT64", "FLOAT64"), ("INT64", "FLOAT64"), ("FLOAT64", "INT64")])
            return self.binary(op, self.expr(lt, d), self.expr(rt, d))
        return self.leaf_or(typ)

    def guarded_division(self):
        """The guarded-division idiom: `b <> 0 AND a / b > 1`, or
        `b = 0 OR a / b > 1`. Whether it fails depends on AND/OR evaluating
        the right operand only when the left one does not decide."""
        r = self.rng
        divisor = self.column("INT64")
        if divisor is None:
            return None
        dividend = self.leaf_or(r.choice(["INT64", "INT64", "FLOAT64"]))
        test = Node("%s / %s" % (dividend.sql, divisor.sql), P_MUL)
        cmp = self.binary(r.choice([">", "=", "<"]), test, self.literal("INT64"))
        if r.random() < 0.5:
            return self.binary("AND", self.binary("<>", divisor, Node("0", P_PRIMARY)), cmp)
        return self.binary("OR", self.binary("=", divisor, Node("0", P_PRIMARY)), cmp)

    def leaf_or(self, typ):
        if self.columns and self.rng.random() < 0.6:
            c = self.column(typ)
            if c is not None:
                return c
        return self.literal(typ)

    def wrong_expr(self):
        """An expression that fails to bind."""
        r = self.rng
        k = r.random()
        if k < 0.3:
            return Node("nonexistent_col", P_PRIMARY)
        if k < 0.45:
            return Node("zz.id", P_PRIMARY)
        if k < 0.7:
            return self.binary("+", self.expr("UTF8", 1), self.expr("INT64", 1))
        if k < 0.85:
            return Node("NOT " + self.wrap(self.expr("INT64", 1), P_NOT), P_NOT)
        return self.binary("%", self.expr("FLOAT64", 1), self.expr("INT64", 1))

    # -- queries --------------------------------------------------------

    def query(self, tables):
        r = self.rng
        parts = ["SELECT"]
        if r.random() < 0.08:
            table = None
            self.columns, self.binding = [], None
        else:
            table = r.choice(sorted(tables))
            self.columns = TABLES[table]
            alias = r.choice([None, None, "t", "q", "Alias"])
            self.binding = alias or table
        items = []
        names = []
        for _ in range(r.randint(1, 4)):
            k = r.random()
            if table and k < 0.12:
                items.append("*")
                names.extend(c[0] for c in self.columns)
            elif table and k < 0.17:
                items.append(quote_ident(self.binding) + ".*")
                names.extend(c[0] for c in self.columns)
            else:
                typ = r.choice(["INT64", "FLOAT64", "UTF8", "BOOLEAN", "INT64", "FLOAT64"])
                node = self.wrong_expr() if r.random() < 0.03 else self.expr(typ, r.randint(0, 3))
                text = node.sql
                if r.random() < 0.4:
                    alias_name = r.choice(["c1", "c2", "v", "id", "x", "My Col", "k"])
                    text += (" AS " if r.random() < 0.7 else " ") + quote_ident(alias_name)
                    names.append(alias_name)
                else:
                    names.append(None)
                items.append(text)
        parts.append(", ".join(items))
        if table:
            parts.append("FROM " + quote_ident(table))
            if self.binding != table:
                parts.append(("AS " if r.random() < 0.5 else "") + quote_ident(self.binding))
        if r.random() < 0.6:
            cond = self.wrong_expr() if r.random() < 0.03 else self.expr("BOOLEAN", r.randint(1, 4))
            if r.random() < 0.02:
                cond = self.expr("INT64", 1)  # a non-boolean WHERE
            parts.append("WHERE " + cond.sql)
        if r.random() < 0.6:
            keys = []
            for _ in range(r.randint(1, 3)):
                k = r.random()
                if k < 0.25:
                    n = r.randint(1, len(names)) if r.random() < 0.95 else len(names) + 1
                    key = str(n)
                elif k < 0.45 and any(names):
                    key = quote_ident(r.choice([n for n in names if n]))
                else:
                    key = self.expr(r.choice(["INT64", "FLOAT64", "UTF8", "BOOLEAN"]), r.randint(0, 2)).sql
                key += r.choice(["", "", " ASC", " DESC"])
                key += r.choice(["", "", "", " NULLS FIRST", " NULLS LAST"])
                keys.append(key)
            parts.append("ORDER BY " + ", ".join(keys))
        clauses = []
        if r.random() < 0.5:
            clauses.append("LIMIT " + r.choice([str(r.randint(0, 20)), "ALL", "0", "1"]))
        if r.random() < 0.3:
            clauses.append("OFFSET " + str(r.randint(0, 40)))
        r.shuffle(clauses)
        parts.extend(clauses)
        sql = " ".join(parts)
        if r.random() < 0.1:
            sql += ";"
        return sql

    def mutate(self, sql):
        """A character-level mutation of a query (usually invalid)."""
        r = self.rng
        chars = list(sql)
        for _ in range(r.randint(1, 3)):
            k = r.random()
            pos = r.randrange(len(chars) + 1)
            if k < 0.4 and chars:
                del chars[min(pos, len(chars) - 1)]
            elif k < 0.8:
                chars.insert(pos, r.choice("(),;*+-/'\"x0.=<>!@ "))
            else:
                word = r.choice([" GROUP BY a", " JOIN u", " SELECT", " FROM", " NOT", " IS", " IN (1)", " DISTINCT", " 9999999999999999999", " 1e999"])
                chars[pos:pos] = list(word)
        out = "".join(chars).replace("\n", " ").replace("\r", " ").strip()
        return out if out and not out.startswith("--") else "SELECT"
