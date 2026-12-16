"""SQL parser for the reference implementation.

Written from the grammar in docs/SQL.md. Produces plain tuples and dicts:

Expressions::

    ("col", qualifier_or_None, name)
    ("lit", type_name, value)        type_name in INT64 FLOAT64 UTF8 BOOLEAN NULL
    ("unary", op, operand)           op in "-" "+" "NOT"
    ("bin", op, left, right)         op in + - * / % = <> < <= > >= AND OR
    ("isnull", operand, negated)

A SELECT is a dict with keys items, from_, where, order_by, limit, offset.
Each item is ("star",), ("qstar", name) or ("expr", expr, alias, source).

Precedence, loosest first: OR, AND, NOT, IS [NOT] NULL, comparisons (not
chainable), + -, * / %, prefix + -, primary.
"""

from .errors import RefError
from .lexer import tokenize

MAX_EXPR_DEPTH = 256
MAX_NESTING = 64
I64_MIN = -(2**63)
I64_MAX = 2**63 - 1

# Keywords whose appearance where a clause could continue means "valid SQL
# that is not supported yet".
UNSUPPORTED_CLAUSES = frozenset(
    "GROUP HAVING WINDOW UNION INTERSECT EXCEPT JOIN INNER LEFT RIGHT FULL CROSS NATURAL FETCH".split()
)
UNSUPPORTED_STATEMENTS = frozenset("INSERT UPDATE DELETE CREATE DROP ALTER VALUES TABLE".split())

P_OR, P_AND, P_NOT, P_IS, P_CMP, P_ADD, P_MUL, P_PREFIX, P_PRIMARY = range(1, 10)

INFIX = {
    ("kw", "OR"): ("OR", P_OR),
    ("kw", "AND"): ("AND", P_AND),
    ("kw", "IS"): ("IS", P_IS),
    ("op", "="): ("=", P_CMP),
    ("op", "<>"): ("<>", P_CMP),
    ("op", "<"): ("<", P_CMP),
    ("op", "<="): ("<=", P_CMP),
    ("op", ">"): (">", P_CMP),
    ("op", ">="): (">=", P_CMP),
    ("op", "+"): ("+", P_ADD),
    ("op", "-"): ("-", P_ADD),
    ("op", "*"): ("*", P_MUL),
    ("op", "/"): ("/", P_MUL),
    ("op", "%"): ("%", P_MUL),
}


def depth(e):
    kind = e[0]
    if kind in ("col", "lit"):
        return 1
    if kind == "unary":
        return 1 + depth(e[2])
    if kind == "isnull":
        return 1 + depth(e[1])
    return 1 + max(depth(e[2]), depth(e[3]))


class Parser:
    def __init__(self, sql):
        self.sql = sql
        self.toks = tokenize(sql)
        self.pos = 0
        self.nesting = 0

    # -- helpers --------------------------------------------------------

    def tok(self, k=0):
        return self.toks[min(self.pos + k, len(self.toks) - 1)]

    def kind(self, k=0):
        return self.tok(k)[0]

    def is_(self, kind, value=None, k=0):
        t = self.tok(k)
        return t[0] == kind and (value is None or t[1] == value)

    def is_kw(self, word, k=0):
        return self.is_("kw", word, k)

    def advance(self):
        t = self.tok()
        if t[0] != "eof":
            self.pos += 1
        return t

    def error(self, code, message, t=None):
        t = t or self.tok()
        return RefError(code, message, t[4], t[5])

    def unexpected(self, expected):
        t = self.tok()
        if t[0] == "kw" and t[1] in UNSUPPORTED_CLAUSES:
            return self.error("unsupported", t[1] + " is not supported")
        return self.error("syntax_error", "expected %s, found %r" % (expected, t[1]))

    def expect_kw(self, word):
        if self.is_kw(word):
            self.advance()
        else:
            raise self.unexpected(word)

    def identifier(self, what):
        t = self.tok()
        if t[0] == "ident":
            self.advance()
            return t[1][0]
        if t[0] == "kw" and t[1] not in UNSUPPORTED_CLAUSES:
            raise self.error("syntax_error", "expected %s, found keyword %s" % (what, t[1]))
        raise self.unexpected(what)

    def at_end(self):
        return self.kind() == "eof"

    # -- statements -----------------------------------------------------

    def statements(self):
        out = []
        while True:
            while self.is_("op", ";"):
                self.advance()
            if self.at_end():
                return out
            out.append(self.statement())
            if not self.at_end():
                if self.is_("op", ";"):
                    self.advance()
                else:
                    raise self.unexpected("; or end of input")

    def statement(self):
        t = self.tok()
        if t[0] == "kw" and t[1] == "SELECT":
            return ("select", self.select())
        if t[0] == "kw" and t[1] == "EXPLAIN":
            self.advance()
            if self.is_kw("SELECT"):
                return ("explain", self.select())
            if self.is_kw("EXPLAIN"):
                raise self.error("unsupported", "EXPLAIN only applies to SELECT")
            raise self.unexpected("SELECT after EXPLAIN")
        if t[0] == "kw" and t[1] == "WITH":
            raise self.error("unsupported", "WITH is not supported")
        if t[0] == "kw" and t[1] in UNSUPPORTED_STATEMENTS:
            raise self.error("unsupported", t[1] + " statements are not supported")
        if t[0] == "op" and t[1] == "(":
            raise self.error("unsupported", "parenthesised queries are not supported")
        raise self.unexpected("a statement")

    def select(self):
        self.expect_kw("SELECT")
        if self.is_kw("DISTINCT"):
            raise self.error("unsupported", "DISTINCT is not supported")
        if self.is_kw("ALL"):
            self.advance()
        items = [self.select_item()]
        while self.is_("op", ","):
            self.advance()
            items.append(self.select_item())
        from_ = None
        if self.is_kw("FROM"):
            self.advance()
            from_ = self.table_ref()
        where = None
        if self.is_kw("WHERE"):
            self.advance()
            where = self.expr()
        order_by = []
        if self.is_kw("ORDER"):
            self.advance()
            self.expect_kw("BY")
            order_by.append(self.order_item())
            while self.is_("op", ","):
                self.advance()
                order_by.append(self.order_item())
        limit_seen = False
        limit = None
        offset = None
        while True:
            if self.is_kw("LIMIT"):
                t = self.advance()
                if limit_seen:
                    raise self.error("syntax_error", "LIMIT specified twice", t)
                limit_seen = True
                if self.is_kw("ALL"):
                    self.advance()
                    limit = None
                else:
                    limit = self.count()
            elif self.is_kw("OFFSET"):
                t = self.advance()
                if offset is not None:
                    raise self.error("syntax_error", "OFFSET specified twice", t)
                offset = self.count()
            else:
                break
        if not self.at_end() and not self.is_("op", ";"):
            raise self.unexpected("end of statement")
        return {
            "items": items,
            "from_": from_,
            "where": where,
            "order_by": order_by,
            "limit": limit,
            "offset": offset,
        }

    def count(self):
        t = self.tok()
        if t[0] == "int":
            self.advance()
            v = int(t[1])
            if v > I64_MAX:
                raise self.error("overflow", "count too large", t)
            return v
        raise self.error("syntax_error", "expected a non-negative integer")

    def select_item(self):
        if self.is_("op", "*"):
            self.advance()
            return ("star",)
        if self.kind() == "ident" and self.is_("op", ".", 1) and self.is_("op", "*", 2):
            q = self.identifier("a table name")
            self.advance()
            self.advance()
            return ("qstar", q)
        start = self.tok()[2]
        e = self.expr()
        source = self.sql[start : self.toks[self.pos - 1][3]]
        alias = None
        if self.is_kw("AS"):
            self.advance()
            alias = self.identifier("an alias")
        elif self.kind() == "ident":
            alias = self.identifier("an alias")
        return ("expr", e, alias, source)

    def table_ref(self):
        if self.is_("op", "("):
            raise self.error("unsupported", "subqueries in FROM are not supported")
        if self.is_kw("VALUES"):
            raise self.error("unsupported", "VALUES is not supported")
        name = self.identifier("a table name")
        if self.is_("op", "."):
            raise self.error("unsupported", "schema-qualified names are not supported")
        if self.is_("op", "("):
            raise self.error("unsupported", "table functions are not supported")
        alias = None
        if self.is_kw("AS"):
            self.advance()
            alias = self.identifier("an alias")
        elif self.kind() == "ident":
            alias = self.identifier("an alias")
        if self.is_("op", ","):
            raise self.error("unsupported", "several tables in FROM are not supported")
        return (name, alias)

    def order_item(self):
        e = self.expr()
        desc = False
        if self.is_kw("DESC"):
            self.advance()
            desc = True
        elif self.is_kw("ASC"):
            self.advance()
        nulls_first = None
        if self.is_word("nulls"):
            self.advance()
            if self.is_word("first"):
                self.advance()
                nulls_first = True
            elif self.is_word("last"):
                self.advance()
                nulls_first = False
            else:
                raise self.unexpected("FIRST or LAST")
        return (e, desc, nulls_first)

    def is_word(self, word):
        t = self.tok()
        return t[0] == "ident" and t[1] == (word, False)

    # -- expressions ----------------------------------------------------

    def expr(self):
        return self.expr_bp(P_OR)

    def nested(self, t, fn):
        if self.nesting >= MAX_NESTING:
            raise self.error("unsupported", "expression nested too deeply", t)
        self.nesting += 1
        try:
            return fn()
        finally:
            self.nesting -= 1

    def check_depth(self, e, t):
        if depth(e) > MAX_EXPR_DEPTH:
            raise self.error("unsupported", "expression nested too deeply", t)
        return e

    def reject_unsupported_predicate(self):
        t = self.tok()
        if t[0] != "kw":
            return
        word = t[1]
        if word == "NOT":
            nxt = self.tok(1)
            if nxt[0] != "kw":
                return
            word = nxt[1]
        if word in ("BETWEEN", "IN", "LIKE", "ILIKE"):
            raise self.error("unsupported", word + " is not supported", t)

    def expr_bp(self, min_prec):
        left, left_prec = self.prefix(min_prec)
        while True:
            self.reject_unsupported_predicate()
            t = self.tok()
            op = INFIX.get((t[0], t[1])) if t[0] in ("kw", "op") else None
            if op is None:
                break
            name, prec = op
            if prec < min_prec:
                break
            if prec == P_CMP and left_prec == P_CMP:
                raise self.error("syntax_error", "comparison operators cannot be chained", t)
            if left_prec < prec:
                break
            self.advance()
            if name == "IS":
                negated = False
                if self.is_kw("NOT"):
                    self.advance()
                    negated = True
                if self.is_kw("NULL"):
                    self.advance()
                else:
                    n = self.tok()
                    if n[0] == "kw" and n[1] in ("TRUE", "FALSE", "DISTINCT"):
                        raise self.error("unsupported", "only IS [NOT] NULL is supported")
                    raise self.unexpected("NULL")
                left = self.check_depth(("isnull", left, negated), t)
            else:
                right = self.expr_bp(prec + 1)
                left = self.check_depth(("bin", name, left, right), t)
            left_prec = prec
        return left

    def prefix(self, min_prec):
        t = self.tok()
        if t[0] == "kw" and t[1] == "NOT" and min_prec <= P_NOT:
            op = "NOT"
        elif t[0] == "op" and t[1] in ("+", "-"):
            op = t[1]
        else:
            return self.primary(), P_PRIMARY
        self.advance()
        if op == "-":
            n = self.tok()
            if n[0] == "int":
                self.advance()
                v = -int(n[1])
                if v < I64_MIN:
                    raise self.error("overflow", "integer literal out of range", n)
                return ("lit", "INT64", v), P_PRIMARY
            if n[0] == "float":
                self.advance()
                return ("lit", "FLOAT64", -n[1]), P_PRIMARY
        if op == "NOT":
            operand = self.nested(t, lambda: self.expr_bp(P_NOT))
            return self.check_depth(("unary", "NOT", operand), t), P_NOT
        operand = self.nested(t, lambda: self.expr_bp(P_PREFIX))
        return self.check_depth(("unary", op, operand), t), P_PREFIX

    def primary(self):
        t = self.tok()
        k, v = t[0], t[1]
        if k == "int":
            self.advance()
            iv = int(v)
            if iv > I64_MAX:
                raise self.error("overflow", "integer literal out of range", t)
            return ("lit", "INT64", iv)
        if k == "float":
            self.advance()
            return ("lit", "FLOAT64", v)
        if k == "str":
            self.advance()
            return ("lit", "UTF8", v)
        if k == "kw" and v in ("TRUE", "FALSE"):
            self.advance()
            return ("lit", "BOOLEAN", v == "TRUE")
        if k == "kw" and v == "NULL":
            self.advance()
            return ("lit", "NULL", None)
        if k == "op" and v == "(":
            self.advance()
            if self.is_kw("SELECT"):
                raise self.error("unsupported", "subqueries are not supported")
            inner = self.nested(t, self.expr)
            if self.is_("op", ","):
                raise self.error("unsupported", "row values are not supported")
            if not self.is_("op", ")"):
                raise self.unexpected(")")
            self.advance()
            return inner
        if k == "ident":
            first = self.identifier("a column name")
            if self.is_("op", "("):
                raise self.error("unsupported", "function calls are not supported", t)
            if self.is_("op", "."):
                self.advance()
                if self.is_("op", "*"):
                    raise self.error("syntax_error", "* is only allowed as a whole SELECT item")
                name = self.identifier("a column name")
                if self.is_("op", "."):
                    raise self.error("unsupported", "more than one qualifier")
                return ("col", first, name)
            return ("col", None, first)
        if k == "kw" and v in ("CASE", "CAST", "EXISTS", "DISTINCT"):
            raise self.error("unsupported", v + " is not supported")
        if k == "op" and v == "*":
            raise self.error("syntax_error", "* is only allowed as a whole SELECT item")
        raise self.unexpected("an expression")


def parse_statement(sql):
    statements = Parser(sql).statements()
    if len(statements) != 1:
        raise RefError(
            "syntax_error",
            "empty query" if not statements else "expected one statement",
            1,
            1,
        )
    return statements[0]
