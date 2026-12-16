"""Name resolution, type checking and evaluation for the reference.

Written from docs/SQL.md and docs/TYPES_AND_NULLS.md. Values are plain
Python objects: None (NULL), bool, int, float and str. Python ints are
unbounded, so INT64 overflow is detected by a range check after each
operation.
"""

import math
import re
from collections import namedtuple
from functools import cmp_to_key

from .errors import RefError
from .parser import I64_MAX, I64_MIN, parse_statement

Column = namedtuple("Column", "name type nullable")
Result = namedtuple("Result", "columns rows")

NUMERIC = ("INT64", "FLOAT64")


# ---------------------------------------------------------------- CSV input


def _split_csv(text):
    """Splits CSV text into records of (value, was_quoted) fields."""
    if text.startswith("﻿"):
        text = text[1:]
    records = []
    i, n = 0, len(text)
    while i < n:
        record = []
        while True:
            if i < n and text[i] == '"':
                i += 1
                buf = []
                while True:
                    if i >= n:
                        raise RefError("invalid_data", "unterminated quoted field")
                    if text[i] == '"':
                        if i + 1 < n and text[i + 1] == '"':
                            buf.append('"')
                            i += 2
                            continue
                        i += 1
                        break
                    buf.append(text[i])
                    i += 1
                record.append(("".join(buf), True))
            else:
                j = i
                while j < n and text[j] not in ',\r\n':
                    if text[j] == '"':
                        raise RefError("invalid_data", "quote in unquoted field")
                    j += 1
                record.append((text[i:j], False))
                i = j
            if i < n and text[i] == ",":
                i += 1
                continue
            if i < n and text[i] == "\r":
                i += 1
            if i < n and text[i] == "\n":
                i += 1
            break
        records.append(record)
    while records and records[-1] == [("", False)]:
        records.pop()
    return records


TYPE_NAMES = {
    "boolean": "BOOLEAN", "bool": "BOOLEAN",
    "int64": "INT64", "bigint": "INT64", "int": "INT64", "integer": "INT64",
    "float64": "FLOAT64", "double": "FLOAT64", "float": "FLOAT64", "real": "FLOAT64",
    "utf8": "UTF8", "string": "UTF8", "text": "UTF8", "varchar": "UTF8",
}
INT_RE = re.compile(r"[+-]?[0-9]+\Z")
FLOAT_RE = re.compile(r"[+-]?([0-9]+\.?[0-9]*|\.[0-9]+)([eE][+-]?[0-9]+)?\Z")


def _parse_value(text, quoted, typ):
    if text == "" and not quoted:
        return None
    if typ == "UTF8":
        return text
    if typ == "BOOLEAN":
        if text.lower() == "true":
            return True
        if text.lower() == "false":
            return False
    elif typ == "INT64":
        if INT_RE.match(text):
            v = int(text)
            if I64_MIN <= v <= I64_MAX:
                return v
    elif typ == "FLOAT64":
        if FLOAT_RE.match(text):
            v = float(text)
            if math.isfinite(v):
                return v
    raise RefError("invalid_data", "bad %s value %r" % (typ, text))


def read_csv(text):
    """Reads CSV with a fully typed header (`name:TYPE [NOT NULL]`)."""
    records = _split_csv(text)
    if not records:
        raise RefError("invalid_data", "missing header")
    columns = []
    for spec, _ in records[0]:
        nullable = True
        if spec.upper().endswith(" NOT NULL"):
            spec = spec[: -len(" NOT NULL")].rstrip()
            nullable = False
        name, _, typ = spec.rpartition(":")
        if not name or typ.strip().lower() not in TYPE_NAMES:
            raise RefError("invalid_data", "the reference needs typed headers: %r" % spec)
        columns.append(Column(name, TYPE_NAMES[typ.strip().lower()], nullable))
    names = [c.name for c in columns]
    if len(set(names)) != len(names):
        raise RefError("duplicate_column", "duplicate column")
    rows = []
    for record in records[1:]:
        if len(record) != len(columns):
            raise RefError("invalid_data", "wrong number of fields")
        row = []
        for (text, quoted), col in zip(record, columns):
            v = _parse_value(text, quoted, col.type)
            if v is None and not col.nullable:
                raise RefError("invalid_data", "NULL in NOT NULL column")
            row.append(v)
        rows.append(row)
    return columns, rows


# ------------------------------------------------------------------ binding
#
# Bound expressions are tuples whose last two fields are (type, nullable):
#   ("col", index, type, nullable)
#   ("lit", value, type, nullable)
#   ("unary", op, operand, type, nullable)
#   ("bin", op, left, right, type, nullable)
#   ("isnull", operand, negated, "BOOLEAN", False)


def etype(b):
    return b[-2]


def enull(b):
    return b[-1]


class Scope:
    def __init__(self, binding, table_name, columns):
        self.binding = binding  # visible name (alias or table name), or None
        self.table_name = table_name
        self.columns = columns


def check_qualifier(scope, q):
    if scope.binding is None or scope.binding != q:
        raise RefError("unknown_table", "unknown table or alias %r" % q)


def bind(scope, e):
    kind = e[0]
    if kind == "col":
        _, q, name = e
        if q is not None:
            check_qualifier(scope, q)
        for i, c in enumerate(scope.columns):
            if c.name == name:
                return ("col", i, c.type, c.nullable)
        raise RefError("unknown_column", "unknown column %r" % name)
    if kind == "lit":
        _, typ, value = e
        return ("lit", value, typ, value is None)
    if kind == "unary":
        _, op, operand = e
        b = bind(scope, operand)
        t = etype(b)
        if op == "NOT":
            if t not in ("BOOLEAN", "NULL"):
                raise RefError("type_error", "NOT needs BOOLEAN")
            return ("unary", op, b, "BOOLEAN", enull(b))
        if t not in NUMERIC + ("NULL",):
            raise RefError("type_error", "unary %s needs a number" % op)
        return ("unary", op, b, t, enull(b))
    if kind == "isnull":
        _, operand, negated = e
        return ("isnull", bind(scope, operand), negated, "BOOLEAN", False)
    _, op, left, right = e
    lb = bind(scope, left)
    rb = bind(scope, right)
    return ("bin", op, lb, rb, binary_type(op, etype(lb), etype(rb)), enull(lb) or enull(rb))


def binary_type(op, l, r):
    if op in ("AND", "OR"):
        if l in ("BOOLEAN", "NULL") and r in ("BOOLEAN", "NULL"):
            return "BOOLEAN"
        raise RefError("type_error", "%s needs BOOLEAN operands" % op)
    if op in ("=", "<>", "<", "<=", ">", ">="):
        if l == r or (l in NUMERIC and r in NUMERIC) or "NULL" in (l, r):
            return "BOOLEAN"
        raise RefError("type_error", "cannot compare %s with %s" % (l, r))
    if op == "%":
        if l in ("INT64", "NULL") and r in ("INT64", "NULL"):
            return "INT64" if "INT64" in (l, r) else "NULL"
        raise RefError("type_error", "%% needs INT64 operands")
    # + - * /
    if l == "NULL" and r == "NULL":
        return "NULL"
    if l in NUMERIC + ("NULL",) and r in NUMERIC + ("NULL",):
        if "FLOAT64" in (l, r):
            return "FLOAT64"
        return "INT64"
    raise RefError("type_error", "%s needs numbers" % op)


# --------------------------------------------------------------- evaluation


def check_int(v):
    if v < I64_MIN or v > I64_MAX:
        raise RefError("overflow", "INT64 overflow")
    return v


def check_float(v):
    if not math.isfinite(v):
        raise RefError("overflow", "FLOAT64 overflow")
    return v


def int_div(a, b):
    """Integer division truncating toward zero."""
    q = abs(a) // abs(b)
    return q if (a >= 0) == (b >= 0) else -q


def int_rem(a, b):
    """Remainder with the sign of the dividend."""
    r = abs(a) % abs(b)
    return r if a >= 0 else -r


def evaluate(b, row):
    kind = b[0]
    if kind == "col":
        return row[b[1]]
    if kind == "lit":
        return b[1]
    if kind == "isnull":
        return (evaluate(b[1], row) is None) != b[2]
    if kind == "unary":
        op = b[1]
        v = evaluate(b[2], row)
        if v is None:
            return None
        if op == "NOT":
            return not v
        if op == "+":
            return v
        if type(v) is int:
            return check_int(-v)
        return -v
    op, left, right = b[1], b[2], b[3]
    if op == "AND":
        lv = evaluate(left, row)
        if lv is False:
            return False
        rv = evaluate(right, row)
        if rv is False:
            return False
        if lv is True and rv is True:
            return True
        return None
    if op == "OR":
        lv = evaluate(left, row)
        if lv is True:
            return True
        rv = evaluate(right, row)
        if rv is True:
            return True
        if lv is False and rv is False:
            return False
        return None
    lv = evaluate(left, row)
    rv = evaluate(right, row)
    if lv is None or rv is None:
        return None
    if op == "=":
        return lv == rv
    if op == "<>":
        return lv != rv
    if op == "<":
        return lv < rv
    if op == "<=":
        return lv <= rv
    if op == ">":
        return lv > rv
    if op == ">=":
        return lv >= rv
    if type(lv) is int and type(rv) is int:
        if op == "+":
            return check_int(lv + rv)
        if op == "-":
            return check_int(lv - rv)
        if op == "*":
            return check_int(lv * rv)
        if rv == 0:
            raise RefError("division_by_zero", "division by zero")
        if op == "/":
            return check_int(int_div(lv, rv))
        return int_rem(lv, rv)
    a, c = float(lv), float(rv)
    if op == "+":
        return check_float(a + c)
    if op == "-":
        return check_float(a - c)
    if op == "*":
        return check_float(a * c)
    if c == 0.0:
        raise RefError("division_by_zero", "division by zero")
    return check_float(a / c)


def compare_keys(keys, x, y):
    for (_, desc, nulls_first), a, b in zip(keys, x, y):
        if a is None and b is None:
            continue
        if a is None:
            return -1 if nulls_first else 1
        if b is None:
            return 1 if nulls_first else -1
        if a == b:
            continue
        c = -1 if a < b else 1
        return -c if desc else c
    return 0


# ------------------------------------------------------------------ queries


class Database:
    def __init__(self):
        self.tables = {}

    def register(self, name, columns, rows):
        if name in self.tables:
            raise RefError("duplicate_table", name)
        self.tables[name] = (list(columns), [list(r) for r in rows])

    def register_csv(self, name, text):
        columns, rows = read_csv(text)
        self.register(name, columns, rows)

    def execute(self, sql):
        """Runs one SELECT; returns Result(columns, rows) or raises RefError."""
        kind, select = parse_statement(sql)
        if kind != "select":
            raise RefError("unsupported", "the reference does not produce plans")
        return self.run_select(select)

    def run_select(self, s):
        # FROM
        if s["from_"] is not None:
            name, alias = s["from_"]
            if name not in self.tables:
                raise RefError("unknown_table", name)
            columns, table_rows = self.tables[name]
            scope = Scope(alias if alias is not None else name, name, columns)
        else:
            columns, table_rows = [], [[]]
            scope = Scope(None, None, [])

        # Select list.
        exprs, out_cols = [], []
        for item in s["items"]:
            if item[0] in ("star", "qstar"):
                if item[0] == "qstar":
                    check_qualifier(scope, item[1])
                elif scope.binding is None:
                    raise RefError("syntax_error", "SELECT * needs FROM")
                for i, c in enumerate(columns):
                    exprs.append(("col", i, c.type, c.nullable))
                    out_cols.append(c)
                continue
            _, e, alias, source = item
            b = bind(scope, e)
            if alias is not None:
                name = alias
            elif b[0] == "col":
                name = columns[b[1]].name
            else:
                name = source
            exprs.append(b)
            out_cols.append(Column(name, etype(b), enull(b)))

        # WHERE
        where = None
        if s["where"] is not None:
            where = bind(scope, s["where"])
            if etype(where) not in ("BOOLEAN", "NULL"):
                raise RefError("type_error", "WHERE must be BOOLEAN")

        # ORDER BY
        keys = []
        for e, desc, nulls_first in s["order_by"]:
            if e[0] == "lit" and e[1] == "INT64":
                n = e[2]
                if n < 1 or n > len(exprs):
                    raise RefError("unknown_column", "ORDER BY position out of range")
                b = exprs[n - 1]
            elif e[0] == "col" and e[1] is None:
                hits = [i for i, c in enumerate(out_cols) if c.name == e[2]]
                if not hits:
                    b = bind(scope, e)
                else:
                    if any(exprs[i] != exprs[hits[0]] for i in hits):
                        raise RefError("ambiguous_column", "ambiguous ORDER BY name")
                    b = exprs[hits[0]]
            else:
                b = bind(scope, e)
            keys.append((b, desc, desc if nulls_first is None else nulls_first))

        # Execution: rows flow lazily Scan -> Filter -> Sort -> Offset ->
        # Limit -> Projection, like a pull-based pipeline.
        def filtered():
            for row in table_rows:
                if where is None or evaluate(where, row) is True:
                    yield row

        def sorted_rows():
            # Runs only when the first row is requested, so `LIMIT 0`
            # never evaluates sort keys.
            keyed = []
            for row in filtered():
                keyed.append(([evaluate(k[0], row) for k in keys], row))
            keyed.sort(key=cmp_to_key(lambda x, y: compare_keys(keys, x[0], y[0])))
            for _, row in keyed:
                yield row

        source_rows = sorted_rows() if keys else filtered()

        limit, offset = s["limit"], s["offset"] or 0
        out = []
        if limit == 0:
            return Result(out_cols, out)
        skipped = 0
        for row in source_rows:
            if skipped < offset:
                skipped += 1
                continue
            out.append([evaluate(b, row) for b in exprs])
            if limit is not None and len(out) >= limit:
                break
        return Result(out_cols, out)
