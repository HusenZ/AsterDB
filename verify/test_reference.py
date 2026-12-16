"""Unit tests for the Python reference implementation on its own.

Expected values are worked out by hand from the documented semantics; the
Rust engine is not involved. Run: python3 -m unittest discover -s verify
"""

import math
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from asterdb_ref import Database, RefError  # noqa: E402
from asterdb_ref.lexer import tokenize  # noqa: E402
from asterdb_ref.parser import parse_statement  # noqa: E402

PEOPLE = (
    "id:INT64 NOT NULL,name:UTF8,age:INT64,score:FLOAT64,ok:BOOLEAN\n"
    "1,ann,30,1.5,true\n"
    "2,bob,,2.5,false\n"
    '3,"c, ""d""",25,,\n'
    "4,,30,-0.0,true\n"
)


def db():
    d = Database()
    d.register_csv("p", PEOPLE)
    return d


def rows(sql):
    return db().execute(sql).rows


def err(sql):
    try:
        db().execute(sql)
    except RefError as e:
        return e.code
    raise AssertionError("no error for " + sql)


class LexerTests(unittest.TestCase):
    def test_tokens(self):
        kinds = [(t[0], t[1]) for t in tokenize("SeLeCt \"Ab\"\"c\", x1 -- c\n 'it''s' 1.5e3 .5 <> != /* /* n */ */ ;")]
        self.assertEqual(
            kinds,
            [
                ("kw", "SELECT"), ("ident", ('Ab"c', True)), ("op", ","), ("ident", ("x1", False)),
                ("str", "it's"), ("float", 1500.0), ("float", 0.5), ("op", "<>"), ("op", "<>"),
                ("op", ";"), ("eof", None),
            ],
        )

    def test_positions(self):
        t = tokenize("SELECT\n  x")
        self.assertEqual((t[1][4], t[1][5]), (2, 3))

    def test_errors(self):
        for sql, code in [("'abc", "syntax_error"), ("12abc", "syntax_error"), ("@", "syntax_error"),
                          ("/* x", "syntax_error"), ('""', "syntax_error"), ("1e999", "overflow")]:
            with self.assertRaises(RefError) as cm:
                tokenize(sql)
            self.assertEqual(cm.exception.code, code, sql)


class ParserTests(unittest.TestCase):
    def where(self, sql):
        return parse_statement("SELECT 1 FROM t WHERE " + sql)[1]["where"]

    def test_precedence(self):
        c = lambda n: ("col", None, n)  # noqa: E731
        self.assertEqual(self.where("a OR b AND c"), ("bin", "OR", c("a"), ("bin", "AND", c("b"), c("c"))))
        self.assertEqual(self.where("NOT a = b"), ("unary", "NOT", ("bin", "=", c("a"), c("b"))))
        self.assertEqual(self.where("a = b IS NULL"), ("isnull", ("bin", "=", c("a"), c("b")), False))
        self.assertEqual(
            self.where("a - b - c * d > 0"),
            ("bin", ">", ("bin", "-", ("bin", "-", c("a"), c("b")), ("bin", "*", c("c"), c("d"))), ("lit", "INT64", 0)),
        )
        self.assertEqual(self.where("-9223372036854775808 < a"), ("bin", "<", ("lit", "INT64", -(2**63)), c("a")))

    def test_errors(self):
        for sql, code in [
            ("SELECT a < b < c", "syntax_error"),
            ("SELECT a FROM t GROUP BY a", "unsupported"),
            ("SELECT count(a) FROM t", "unsupported"),
            ("SELECT a FROM t WHERE a IN (1)", "unsupported"),
            ("SELECT a = NOT b", "syntax_error"),
            ("SELECT 9223372036854775808", "overflow"),
            ("SELECT " + "(" * 65 + "1" + ")" * 65, "unsupported"),
            ("SELECT 1" + " + 1" * 256, "unsupported"),
            ("", "syntax_error"),
        ]:
            with self.assertRaises(RefError) as cm:
                parse_statement(sql)
            self.assertEqual(cm.exception.code, code, sql)


class QueryTests(unittest.TestCase):
    def test_csv_reading(self):
        self.assertEqual(
            rows("SELECT * FROM p"),
            [
                [1, "ann", 30, 1.5, True],
                [2, "bob", None, 2.5, False],
                [3, 'c, "d"', 25, None, None],
                [4, None, 30, -0.0, True],
            ],
        )
        self.assertTrue(math.copysign(1, rows("SELECT score FROM p WHERE id = 4")[0][0]) < 0)

    def test_schema(self):
        r = db().execute("SELECT id, age + 1, score * 2 AS s, name IS NULL, NULL FROM p LIMIT 0")
        self.assertEqual(
            [tuple(c) for c in r.columns],
            [("id", "INT64", False), ("age + 1", "INT64", True), ("s", "FLOAT64", True),
             ("name IS NULL", "BOOLEAN", False), ("NULL", "NULL", True)],
        )

    def test_arithmetic(self):
        self.assertEqual(rows("SELECT -7 / 2, -7 % 2, 7 % -2, 7 / 2.0, 2 * 3 + 1"), [[-3, -1, 1, 3.5, 7]])
        self.assertEqual(err("SELECT 9223372036854775807 + 1"), "overflow")
        self.assertEqual(err("SELECT -9223372036854775808 / -1"), "overflow")
        self.assertEqual(rows("SELECT -9223372036854775808 % -1"), [[0]])
        self.assertEqual(err("SELECT 1 / 0"), "division_by_zero")
        self.assertEqual(err("SELECT 1.0 / -0.0"), "division_by_zero")
        self.assertEqual(err("SELECT 1e308 * 10"), "overflow")
        self.assertEqual(rows("SELECT 9007199254740993 + 0.0"), [[9007199254740992.0]])

    def test_null_logic(self):
        self.assertEqual(
            rows("SELECT NULL AND FALSE, NULL AND TRUE, NULL OR TRUE, NULL OR FALSE, NOT NULL, NULL = NULL"),
            [[False, None, True, None, None, None]],
        )
        self.assertEqual(rows("SELECT FALSE AND 1 / 0 = 1, TRUE OR 1 / 0 = 1"), [[False, True]])
        self.assertEqual(err("SELECT NULL AND 1 / 0 = 1"), "division_by_zero")
        self.assertEqual(rows("SELECT id FROM p WHERE age = 30 OR ok"), [[1], [4]])
        self.assertEqual(rows("SELECT id FROM p WHERE NOT ok"), [[2]])

    def test_comparisons(self):
        self.assertEqual(
            rows("SELECT 9007199254740993 > 9007199254740992.0, 1 = 1.0, 'B' < 'a', FALSE < TRUE, 0.0 = -0.0"),
            [[True, True, True, True, True]],
        )

    def test_sorting(self):
        self.assertEqual(rows("SELECT id FROM p ORDER BY age"), [[3], [1], [4], [2]])
        self.assertEqual(rows("SELECT id FROM p ORDER BY age DESC"), [[2], [1], [4], [3]])
        self.assertEqual(rows("SELECT id FROM p ORDER BY age NULLS FIRST, id DESC"), [[2], [3], [4], [1]])
        self.assertEqual(rows("SELECT id, -id AS age FROM p ORDER BY age"), [[4, -4], [3, -3], [2, -2], [1, -1]])
        self.assertEqual(rows("SELECT id FROM p ORDER BY p.age DESC NULLS LAST LIMIT 2 OFFSET 1"), [[4], [3]])
        self.assertEqual(rows("SELECT name FROM p ORDER BY 1"), [["ann"], ["bob"], ['c, "d"'], [None]])

    def test_limit_offset_laziness(self):
        # Rows past the limit are never filtered or projected.
        self.assertEqual(rows("SELECT 10 / (id - 3) FROM p LIMIT 2"), [[-5], [-10]])
        self.assertEqual(err("SELECT 10 / (id - 3) FROM p LIMIT 3"), "division_by_zero")
        # Skipped rows are never projected.
        self.assertEqual(rows("SELECT 10 / (id - 3) FROM p LIMIT 1 OFFSET 3"), [[10]])

    def test_limit_zero_never_sorts(self):
        # Regression: the reference used to sort before applying LIMIT 0,
        # and so reported sort-key errors that the engine (correctly) never
        # evaluates. Found by the differential tests.
        self.assertEqual(rows("SELECT id FROM p ORDER BY 1 / (id - 3) LIMIT 0"), [])
        self.assertEqual(err("SELECT id FROM p ORDER BY 1 / (id - 3) LIMIT 1"), "division_by_zero")

    def test_binding_errors(self):
        for sql, code in [
            ("SELECT x FROM p", "unknown_column"),
            ("SELECT * FROM nope", "unknown_table"),
            ("SELECT p.id FROM p AS q", "unknown_table"),
            ("SELECT name + 1 FROM p", "type_error"),
            ("SELECT id FROM p WHERE id", "type_error"),
            ("SELECT score % 2 FROM p", "type_error"),
            ("SELECT id AS a, age AS a FROM p ORDER BY a", "ambiguous_column"),
            ("SELECT id FROM p ORDER BY 2", "unknown_column"),
            ("SELECT *", "syntax_error"),
        ]:
            self.assertEqual(err(sql), code, sql)
        self.assertEqual(rows("SELECT id, id FROM p ORDER BY id DESC LIMIT 1"), [[4, 4]])


if __name__ == "__main__":
    unittest.main()
