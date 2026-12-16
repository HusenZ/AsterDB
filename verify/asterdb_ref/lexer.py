"""SQL tokeniser for the reference implementation.

Written from the lexical rules in docs/SQL.md. Tokens are tuples::

    (kind, value, start, end, line, column)

kind is one of ``kw`` (value: upper-case keyword), ``ident`` (value:
``(name, quoted)``), ``int`` (value: digit string), ``float`` (value:
float), ``str`` (value: string), ``op`` (value: the symbol) or ``eof``.
start and end are character offsets into the SQL text.
"""

import math

from .errors import RefError

KEYWORDS = frozenset(
    """
    ALL ALTER AND AS ASC BETWEEN BY CASE CAST CREATE CROSS DELETE DESC DISTINCT
    DROP ELSE END EXCEPT EXISTS EXPLAIN FALSE FETCH FROM FULL GROUP HAVING ILIKE
    IN INNER INSERT INTERSECT INTO IS JOIN LEFT LIKE LIMIT NATURAL NOT NULL
    OFFSET ON OR ORDER OUTER RIGHT SELECT SET TABLE THEN TRUE UNION UPDATE USING
    VALUES WHEN WHERE WINDOW WITH
    """.split()
)

WHITESPACE = " \t\n\r\x0b\x0c"
ASCII_LETTERS = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
DIGITS = "0123456789"


def is_ident_start(c):
    return c in ASCII_LETTERS or c == "_"


def is_ident_char(c):
    return c in ASCII_LETTERS or c in DIGITS or c == "_"


def tokenize(sql):
    tokens = []
    i = 0
    line = 1
    col = 1
    n = len(sql)

    def advance(k=1):
        nonlocal i, line, col
        for _ in range(k):
            if sql[i] == "\n":
                line += 1
                col = 1
            else:
                col += 1
            i += 1

    def peek(k=0):
        return sql[i + k] if i + k < n else ""

    while True:
        # Whitespace and comments.
        while i < n:
            c = sql[i]
            if c in WHITESPACE:
                advance()
            elif c == "-" and peek(1) == "-":
                while i < n and sql[i] != "\n":
                    advance()
            elif c == "/" and peek(1) == "*":
                sl, sc = line, col
                advance(2)
                depth = 1
                while depth > 0:
                    if i >= n:
                        raise RefError("syntax_error", "unterminated block comment", sl, sc)
                    if sql[i] == "*" and peek(1) == "/":
                        advance(2)
                        depth -= 1
                    elif sql[i] == "/" and peek(1) == "*":
                        advance(2)
                        depth += 1
                    else:
                        advance()
            else:
                break
        start, sline, scol = i, line, col
        if i >= n:
            tokens.append(("eof", None, i, i, line, col))
            return tokens
        c = sql[i]
        if is_ident_start(c):
            while i < n and is_ident_char(sql[i]):
                advance()
            word = sql[start:i]
            if word.upper() in KEYWORDS:
                tokens.append(("kw", word.upper(), start, i, sline, scol))
            else:
                tokens.append(("ident", (word.lower(), False), start, i, sline, scol))
        elif c in DIGITS or (c == "." and peek(1) in DIGITS and peek(1) != ""):
            is_float = False
            int_digits = 0
            while i < n and sql[i] in DIGITS:
                advance()
                int_digits += 1
            if peek() == ".":
                is_float = True
                advance()
                frac = 0
                while i < n and sql[i] in DIGITS:
                    advance()
                    frac += 1
                if int_digits == 0 and frac == 0:
                    raise RefError("syntax_error", "malformed number", sline, scol)
            if peek() in ("e", "E") and peek() != "":
                is_float = True
                advance()
                if peek() in ("+", "-") and peek() != "":
                    advance()
                exp = 0
                while i < n and sql[i] in DIGITS:
                    advance()
                    exp += 1
                if exp == 0:
                    raise RefError("syntax_error", "malformed number: exponent has no digits", sline, scol)
            if i < n and (is_ident_char(sql[i]) or sql[i] == "."):
                raise RefError("syntax_error", "malformed number", sline, scol)
            text = sql[start:i]
            if is_float:
                value = float(text)
                if math.isinf(value):
                    raise RefError("overflow", "number out of range", sline, scol)
                tokens.append(("float", value, start, i, sline, scol))
            else:
                tokens.append(("int", text, start, i, sline, scol))
        elif c == "'" or c == '"':
            quote = c
            advance()
            chars = []
            while True:
                if i >= n:
                    what = "string literal" if quote == "'" else "quoted identifier"
                    raise RefError("syntax_error", "unterminated " + what, sline, scol)
                ch = sql[i]
                advance()
                if ch == quote:
                    if peek() == quote and peek() != "":
                        advance()
                        chars.append(quote)
                    else:
                        break
                else:
                    chars.append(ch)
            value = "".join(chars)
            if quote == "'":
                tokens.append(("str", value, start, i, sline, scol))
            else:
                if value == "":
                    raise RefError("syntax_error", "zero-length quoted identifier", sline, scol)
                tokens.append(("ident", (value, True), start, i, sline, scol))
        else:
            two = sql[i : i + 2]
            if two in ("<=", ">=", "<>", "!="):
                advance(2)
                tokens.append(("op", "<>" if two == "!=" else two, start, i, sline, scol))
            elif c in "+-*/%=(),;.<>":
                advance()
                tokens.append(("op", c, start, i, sline, scol))
            else:
                raise RefError("syntax_error", "unexpected character %r" % c, sline, scol)
