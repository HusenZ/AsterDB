//! SQL parser.
//!
//! A recursive-descent parser for statements and a precedence-climbing
//! parser for expressions, working over the lexer's token vector.
//!
//! Expression precedence, from loosest to tightest binding (this follows
//! PostgreSQL):
//!
//! | Level | Operators | Associativity |
//! |---|---|---|
//! | 1 | `OR` | left |
//! | 2 | `AND` | left |
//! | 3 | `NOT` (prefix) | right |
//! | 4 | `IS [NOT] NULL` (postfix) | left |
//! | 5 | `= <> != < <= > >=` | none: `a < b < c` is an error |
//! | 6 | `+ -` (binary) | left |
//! | 7 | `* / %` | left |
//! | 8 | `+ -` (prefix) | right |
//! | 9 | literals, column references, `( … )` | |
//!
//! A `-` directly before a numeric literal is folded into the literal, so
//! `-9223372036854775808` is the minimum Int64 value rather than an
//! overflowing negation.
//!
//! Syntax that is valid SQL but not supported in Phase 1 (joins, GROUP BY,
//! functions, subqueries, ...) is reported as [`ErrorKind::Unsupported`]
//! rather than as a generic syntax error.

use crate::ast::{
    BinaryOp, Expr, ExprKind, Ident, Literal, OrderByItem, Select, SelectItem, Statement, TableRef,
    UnaryOp,
};
use crate::error::{Error, ErrorKind, Position, Result};
use crate::sql::lexer::tokenize;
use crate::sql::token::{Keyword, Token, TokenKind};

/// Maximum depth of an expression tree. Deeper expressions are rejected so
/// that recursive passes over the tree (binding, evaluation, dropping)
/// cannot overflow the stack. Long left-associative chains such as
/// `a OR b OR …` are parsed iteratively and only this limit applies to them.
pub const MAX_EXPR_DEPTH: u32 = 256;

/// Maximum number of nested parentheses and prefix operators (`NOT`, `-`,
/// `+`). Each level costs several parser stack frames, so this is lower than
/// [`MAX_EXPR_DEPTH`]; it keeps parsing within a 2 MiB thread stack even in
/// unoptimised builds.
pub const MAX_NESTING: u32 = 64;

/// Parses a text that must contain exactly one statement. A trailing `;` is
/// allowed.
pub fn parse_statement(sql: &str) -> Result<Statement> {
    let mut statements = parse_statements(sql)?;
    match statements.len() {
        1 => Ok(statements.remove(0)),
        0 => Err(Error::syntax(Position::START, "empty query")),
        n => Err(Error::syntax(
            Position::START,
            format!("expected one statement, found {n}"),
        )),
    }
}

/// Parses a script of `;`-separated statements. Empty statements are
/// ignored.
pub fn parse_statements(sql: &str) -> Result<Vec<Statement>> {
    let tokens = tokenize(sql)?;
    let mut p = Parser {
        sql,
        tokens,
        pos: 0,
        nesting: 0,
    };
    let mut out = Vec::new();
    loop {
        while p.eat(&TokenKind::Semicolon) {}
        if p.at_eof() {
            return Ok(out);
        }
        out.push(p.statement()?);
        if !p.at_eof() && !p.eat(&TokenKind::Semicolon) {
            return Err(p.unexpected("`;` or end of input"));
        }
    }
}

/// Parses a standalone expression (used by tests and tools).
pub fn parse_expression(sql: &str) -> Result<Expr> {
    let tokens = tokenize(sql)?;
    let mut p = Parser {
        sql,
        tokens,
        pos: 0,
        nesting: 0,
    };
    let (e, _) = p.expr()?;
    if !p.at_eof() {
        return Err(p.unexpected("end of expression"));
    }
    Ok(e)
}

/// An expression together with the depth of its tree.
type Parsed = (Expr, u32);

// Binding powers, loosest first (see the table in the module docs).
const PREC_OR: u8 = 1;
const PREC_AND: u8 = 2;
const PREC_NOT: u8 = 3;
const PREC_IS: u8 = 4;
const PREC_CMP: u8 = 5;
const PREC_ADD: u8 = 6;
const PREC_MUL: u8 = 7;
const PREC_PREFIX: u8 = 8;
const PREC_PRIMARY: u8 = 9;

enum Infix {
    Binary(BinaryOp),
    IsNull,
}

fn infix_op(kind: &TokenKind) -> Option<(Infix, u8)> {
    use BinaryOp::*;
    let (op, prec) = match kind {
        TokenKind::Keyword(Keyword::Or) => (Or, PREC_OR),
        TokenKind::Keyword(Keyword::And) => (And, PREC_AND),
        TokenKind::Keyword(Keyword::Is) => return Some((Infix::IsNull, PREC_IS)),
        TokenKind::Eq => (Eq, PREC_CMP),
        TokenKind::NotEq => (NotEq, PREC_CMP),
        TokenKind::Lt => (Lt, PREC_CMP),
        TokenKind::LtEq => (LtEq, PREC_CMP),
        TokenKind::Gt => (Gt, PREC_CMP),
        TokenKind::GtEq => (GtEq, PREC_CMP),
        TokenKind::Plus => (Add, PREC_ADD),
        TokenKind::Minus => (Subtract, PREC_ADD),
        TokenKind::Star => (Multiply, PREC_MUL),
        TokenKind::Slash => (Divide, PREC_MUL),
        TokenKind::Percent => (Modulo, PREC_MUL),
        _ => return None,
    };
    Some((Infix::Binary(op), prec))
}

struct Parser<'a> {
    sql: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    /// Number of open recursive constructs (parentheses and prefix
    /// operators). Bounded by [`MAX_NESTING`] *before* recursing, so
    /// adversarial input such as 100,000 `(` fails cleanly.
    nesting: u32,
}

/// What a phrase that is valid SQL but unsupported should be reported as.
fn unsupported_clause(k: Keyword) -> Option<&'static str> {
    Some(match k {
        Keyword::Group => "GROUP BY is not supported yet (planned for Phase 5)",
        Keyword::Having => "HAVING is not supported yet (planned for Phase 5)",
        Keyword::Window => "window functions are not supported",
        Keyword::Union | Keyword::Intersect | Keyword::Except => {
            "set operations (UNION, INTERSECT, EXCEPT) are not supported yet"
        }
        Keyword::Join
        | Keyword::Inner
        | Keyword::Left
        | Keyword::Right
        | Keyword::Full
        | Keyword::Cross
        | Keyword::Natural => "joins are not supported yet (planned for Phase 4)",
        Keyword::Fetch => "FETCH is not supported; use LIMIT",
        _ => return None,
    })
}

impl<'a> Parser<'a> {
    // ---- token helpers -------------------------------------------------

    fn peek(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.tokens[self.pos].kind
    }

    fn peek_nth_kind(&self, n: usize) -> &TokenKind {
        let i = (self.pos + n).min(self.tokens.len() - 1);
        &self.tokens[i].kind
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek_kind(), TokenKind::Eof)
    }

    fn advance(&mut self) -> Token {
        let t = self.tokens[self.pos].clone();
        if !matches!(t.kind, TokenKind::Eof) {
            self.pos += 1;
        }
        t
    }

    /// Byte offset one past the end of the previous token.
    fn prev_end(&self) -> usize {
        self.tokens[self.pos.saturating_sub(1)].end
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.peek_kind() == kind {
            self.advance();
            true
        } else {
            false
        }
    }

    fn is_keyword(&self, k: Keyword) -> bool {
        matches!(self.peek_kind(), TokenKind::Keyword(x) if *x == k)
    }

    fn eat_keyword(&mut self, k: Keyword) -> bool {
        if self.is_keyword(k) {
            self.advance();
            true
        } else {
            false
        }
    }

    /// Consumes an unquoted identifier spelled `word` (used for the
    /// non-reserved words NULLS, FIRST and LAST).
    fn eat_word(&mut self, word: &str) -> bool {
        if matches!(self.peek_kind(), TokenKind::Identifier { value, quoted: false } if value == word)
        {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind, what: &str) -> Result<Token> {
        if self.peek_kind() == kind {
            Ok(self.advance())
        } else {
            Err(self.unexpected(what))
        }
    }

    fn expect_keyword(&mut self, k: Keyword) -> Result<()> {
        if self.eat_keyword(k) {
            Ok(())
        } else {
            Err(self.unexpected(&format!("`{k}`")))
        }
    }

    fn unexpected(&self, expected: &str) -> Error {
        let t = self.peek();
        if let TokenKind::Keyword(k) = t.kind
            && let Some(msg) = unsupported_clause(k)
        {
            return Error::at(ErrorKind::Unsupported, t.position, msg);
        }
        Error::syntax(
            t.position,
            format!("expected {expected}, found {}", t.kind.describe()),
        )
    }

    fn identifier(&mut self, what: &str) -> Result<Ident> {
        let t = self.peek().clone();
        match t.kind {
            TokenKind::Identifier { value, quoted } => {
                self.advance();
                Ok(Ident {
                    value,
                    quoted,
                    position: t.position,
                })
            }
            TokenKind::Keyword(k) if unsupported_clause(k).is_none() => Err(Error::syntax(
                t.position,
                format!(
                    "expected {what}, found keyword `{k}` (keywords must be double-quoted to be used as names)"
                ),
            )),
            _ => Err(self.unexpected(what)),
        }
    }

    // ---- statements ----------------------------------------------------

    fn statement(&mut self) -> Result<Statement> {
        let t = self.peek().clone();
        match &t.kind {
            TokenKind::Keyword(Keyword::Select) => Ok(Statement::Select(Box::new(self.select()?))),
            TokenKind::Keyword(Keyword::Explain) => {
                self.advance();
                if self.is_keyword(Keyword::Select) {
                    Ok(Statement::Explain(Box::new(self.select()?)))
                } else if self.is_keyword(Keyword::Explain) {
                    Err(Error::at(
                        ErrorKind::Unsupported,
                        self.peek().position,
                        "EXPLAIN can only be applied to a SELECT statement",
                    ))
                } else {
                    Err(self.unexpected("`SELECT` after EXPLAIN"))
                }
            }
            TokenKind::Keyword(Keyword::With) => Err(Error::at(
                ErrorKind::Unsupported,
                t.position,
                "WITH (common table expressions) is not supported yet",
            )),
            TokenKind::Keyword(
                k @ (Keyword::Insert
                | Keyword::Update
                | Keyword::Delete
                | Keyword::Create
                | Keyword::Drop
                | Keyword::Alter
                | Keyword::Values
                | Keyword::Table),
            ) => Err(Error::at(
                ErrorKind::Unsupported,
                t.position,
                format!(
                    "`{k}` statements are not supported; Phase 1 supports SELECT and EXPLAIN (tables are registered through the API or the CLI)"
                ),
            )),
            TokenKind::LParen => Err(Error::at(
                ErrorKind::Unsupported,
                t.position,
                "parenthesised queries are not supported",
            )),
            _ => Err(self.unexpected("a statement (`SELECT` or `EXPLAIN`)")),
        }
    }

    fn select(&mut self) -> Result<Select> {
        self.expect_keyword(Keyword::Select)?;
        if self.is_keyword(Keyword::Distinct) {
            return Err(Error::at(
                ErrorKind::Unsupported,
                self.peek().position,
                "SELECT DISTINCT is not supported yet (planned for Phase 5)",
            ));
        }
        // `SELECT ALL` is the default and means the same as `SELECT`.
        self.eat_keyword(Keyword::All);

        let mut projection = vec![self.select_item()?];
        while self.eat(&TokenKind::Comma) {
            projection.push(self.select_item()?);
        }

        let from = if self.eat_keyword(Keyword::From) {
            Some(self.table_ref()?)
        } else {
            None
        };
        let selection = if self.eat_keyword(Keyword::Where) {
            Some(self.expr()?.0)
        } else {
            None
        };
        let mut order_by = Vec::new();
        if self.is_keyword(Keyword::Order) {
            self.advance();
            self.expect_keyword(Keyword::By)?;
            order_by.push(self.order_by_item()?);
            while self.eat(&TokenKind::Comma) {
                order_by.push(self.order_by_item()?);
            }
        }
        // LIMIT and OFFSET may appear in either order, each at most once.
        let mut limit: Option<Option<u64>> = None;
        let mut offset: Option<u64> = None;
        loop {
            if self.is_keyword(Keyword::Limit) {
                let pos = self.advance().position;
                if limit.is_some() {
                    return Err(Error::syntax(pos, "LIMIT is specified more than once"));
                }
                limit = Some(if self.eat_keyword(Keyword::All) {
                    None
                } else {
                    Some(self.count("LIMIT")?)
                });
            } else if self.is_keyword(Keyword::Offset) {
                let pos = self.advance().position;
                if offset.is_some() {
                    return Err(Error::syntax(pos, "OFFSET is specified more than once"));
                }
                offset = Some(self.count("OFFSET")?);
            } else {
                break;
            }
        }
        if !self.at_eof() && !matches!(self.peek_kind(), TokenKind::Semicolon) {
            return Err(self.unexpected("end of statement"));
        }
        Ok(Select {
            projection,
            from,
            selection,
            order_by,
            limit: limit.flatten(),
            offset,
        })
    }

    /// A LIMIT or OFFSET count: a non-negative integer literal.
    fn count(&mut self, clause: &str) -> Result<u64> {
        let t = self.peek().clone();
        match &t.kind {
            TokenKind::Integer(digits) => {
                self.advance();
                digits
                    .parse::<u64>()
                    .ok()
                    .filter(|v| *v <= i64::MAX as u64)
                    .ok_or_else(|| {
                        Error::at(
                            ErrorKind::Overflow,
                            t.position,
                            format!("{clause} count `{digits}` is too large"),
                        )
                    })
            }
            TokenKind::Minus => Err(Error::syntax(
                t.position,
                format!("{clause} count must not be negative"),
            )),
            _ => Err(Error::syntax(
                t.position,
                format!(
                    "{clause} must be followed by a non-negative integer literal, found {}",
                    t.kind.describe()
                ),
            )),
        }
    }

    fn select_item(&mut self) -> Result<SelectItem> {
        let t = self.peek().clone();
        if t.kind == TokenKind::Star {
            self.advance();
            return Ok(SelectItem::Wildcard(t.position));
        }
        // `qualifier.*`
        if matches!(t.kind, TokenKind::Identifier { .. })
            && *self.peek_nth_kind(1) == TokenKind::Dot
            && *self.peek_nth_kind(2) == TokenKind::Star
        {
            let q = self.identifier("a table name")?;
            self.advance();
            self.advance();
            return Ok(SelectItem::QualifiedWildcard(q));
        }
        let start = self.peek().position.offset;
        let (expr, _) = self.expr()?;
        let source = self.sql[start..self.prev_end()].to_string();
        let alias = if self.eat_keyword(Keyword::As) {
            Some(self.identifier("an alias after AS")?)
        } else if matches!(self.peek_kind(), TokenKind::Identifier { .. }) {
            Some(self.identifier("an alias")?)
        } else {
            None
        };
        Ok(SelectItem::Expr {
            expr,
            alias,
            source,
        })
    }

    fn table_ref(&mut self) -> Result<TableRef> {
        let t = self.peek().clone();
        match t.kind {
            TokenKind::LParen => {
                return Err(Error::at(
                    ErrorKind::Unsupported,
                    t.position,
                    "subqueries in FROM are not supported yet",
                ));
            }
            TokenKind::Keyword(Keyword::Values) => {
                return Err(Error::at(
                    ErrorKind::Unsupported,
                    t.position,
                    "VALUES lists are not supported yet",
                ));
            }
            _ => {}
        }
        let name = self.identifier("a table name")?;
        if *self.peek_kind() == TokenKind::Dot {
            return Err(Error::at(
                ErrorKind::Unsupported,
                self.peek().position,
                "schema-qualified table names are not supported",
            ));
        }
        if *self.peek_kind() == TokenKind::LParen {
            return Err(Error::at(
                ErrorKind::Unsupported,
                self.peek().position,
                "table functions are not supported",
            ));
        }
        let alias = if self.eat_keyword(Keyword::As) {
            Some(self.identifier("an alias after AS")?)
        } else if matches!(self.peek_kind(), TokenKind::Identifier { .. }) {
            Some(self.identifier("an alias")?)
        } else {
            None
        };
        if *self.peek_kind() == TokenKind::Comma {
            return Err(Error::at(
                ErrorKind::Unsupported,
                self.peek().position,
                "multiple tables in FROM are not supported yet (joins are planned for Phase 4)",
            ));
        }
        Ok(TableRef { name, alias })
    }

    fn order_by_item(&mut self) -> Result<OrderByItem> {
        let (expr, _) = self.expr()?;
        let descending = if self.eat_keyword(Keyword::Desc) {
            true
        } else {
            self.eat_keyword(Keyword::Asc);
            false
        };
        let nulls_first = if self.eat_word("nulls") {
            if self.eat_word("first") {
                Some(true)
            } else if self.eat_word("last") {
                Some(false)
            } else {
                return Err(self.unexpected("`FIRST` or `LAST` after NULLS"));
            }
        } else {
            None
        };
        Ok(OrderByItem {
            expr,
            descending,
            nulls_first,
        })
    }

    // ---- expressions ---------------------------------------------------

    fn expr(&mut self) -> Result<Parsed> {
        self.expr_bp(PREC_OR)
    }

    /// Runs `f` one nesting level deeper, failing if the limit is reached.
    fn nested<T>(
        &mut self,
        position: Position,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if self.nesting >= MAX_NESTING {
            return Err(Error::at(
                ErrorKind::Unsupported,
                position,
                format!(
                    "expression is nested too deeply (the limit is {MAX_NESTING} nested parentheses or prefix operators)"
                ),
            ));
        }
        self.nesting += 1;
        let r = f(self);
        self.nesting -= 1;
        r
    }

    fn too_deep(position: Position) -> Error {
        Error::at(
            ErrorKind::Unsupported,
            position,
            format!("expression is nested too deeply (the limit is {MAX_EXPR_DEPTH} levels)"),
        )
    }

    fn node(kind: ExprKind, position: Position, depth: u32) -> Result<Parsed> {
        if depth > MAX_EXPR_DEPTH {
            return Err(Self::too_deep(position));
        }
        Ok((Expr { kind, position }, depth))
    }

    fn binary(op: BinaryOp, position: Position, left: Parsed, right: Parsed) -> Result<Parsed> {
        let depth = 1 + left.1.max(right.1);
        Self::node(
            ExprKind::Binary {
                op,
                left: Box::new(left.0),
                right: Box::new(right.0),
            },
            position,
            depth,
        )
    }

    /// `BETWEEN`, `IN`, `LIKE` and `NOT IN/LIKE/BETWEEN` after an operand.
    fn reject_unsupported_predicate(&self) -> Result<()> {
        let t = self.peek();
        let k = match t.kind {
            TokenKind::Keyword(Keyword::Not) => match self.peek_nth_kind(1) {
                TokenKind::Keyword(k) => *k,
                _ => return Ok(()),
            },
            TokenKind::Keyword(k) => k,
            _ => return Ok(()),
        };
        if matches!(
            k,
            Keyword::Between | Keyword::In | Keyword::Like | Keyword::Ilike
        ) {
            return Err(Error::at(
                ErrorKind::Unsupported,
                t.position,
                format!("`{k}` is not supported yet"),
            ));
        }
        Ok(())
    }

    /// Parses an expression whose infix operators all bind at least as
    /// tightly as `min` (precedence climbing). Returns the expression and
    /// the binding power of its outermost operator.
    fn expr_bp(&mut self, min: u8) -> Result<Parsed> {
        let (mut left, mut left_prec) = self.prefix(min)?;
        loop {
            self.reject_unsupported_predicate()?;
            let t = self.peek().clone();
            let Some((op, prec)) = infix_op(&t.kind) else {
                break;
            };
            if prec < min {
                break;
            }
            // The left operand must bind more tightly than a comparison
            // (comparisons do not chain) and at least as tightly as any other
            // operator (left associativity).
            if prec == PREC_CMP && left_prec == PREC_CMP {
                return Err(Error::syntax(
                    t.position,
                    "comparison operators cannot be chained; use parentheses, e.g. `(a < b) = c`",
                ));
            }
            if left_prec < prec {
                break;
            }
            self.advance();
            match op {
                Infix::IsNull => {
                    let negated = self.eat_keyword(Keyword::Not);
                    if !self.eat_keyword(Keyword::Null) {
                        let n = self.peek();
                        return Err(match n.kind {
                            TokenKind::Keyword(
                                Keyword::True | Keyword::False | Keyword::Distinct,
                            ) => Error::at(
                                ErrorKind::Unsupported,
                                n.position,
                                "only IS NULL and IS NOT NULL are supported",
                            ),
                            _ => self.unexpected("`NULL` after IS"),
                        });
                    }
                    let depth = left.1 + 1;
                    left = Self::node(
                        ExprKind::IsNull {
                            operand: Box::new(left.0),
                            negated,
                        },
                        t.position,
                        depth,
                    )?;
                }
                Infix::Binary(op) => {
                    let right = self.expr_bp(prec + 1)?;
                    left = Self::binary(op, t.position, left, right)?;
                }
            }
            left_prec = prec;
        }
        Ok(left)
    }

    /// Parses a prefix operator application or a primary expression.
    /// `NOT` is accepted only where an operand of loosest-binding
    /// operators is expected (`a = NOT b` is an error, as in PostgreSQL).
    fn prefix(&mut self, min: u8) -> Result<(Parsed, u8)> {
        let t = self.peek().clone();
        let op = match t.kind {
            TokenKind::Keyword(Keyword::Not) if min <= PREC_NOT => UnaryOp::Not,
            TokenKind::Plus => UnaryOp::Plus,
            TokenKind::Minus => UnaryOp::Minus,
            _ => return Ok((self.primary()?, PREC_PRIMARY)),
        };
        self.advance();
        if op == UnaryOp::Minus {
            // Fold `-<number>` into a negative literal.
            match self.peek_kind().clone() {
                TokenKind::Integer(digits) => {
                    let lit_pos = self.advance().position;
                    let value = parse_integer(&format!("-{digits}"), lit_pos)?;
                    let e = Self::node(ExprKind::Literal(Literal::Integer(value)), t.position, 1)?;
                    return Ok((e, PREC_PRIMARY));
                }
                TokenKind::Float(v) => {
                    self.advance();
                    let e = Self::node(ExprKind::Literal(Literal::Float(-v)), t.position, 1)?;
                    return Ok((e, PREC_PRIMARY));
                }
                _ => {}
            }
        }
        let (operand_min, prec) = if op == UnaryOp::Not {
            (PREC_NOT, PREC_NOT)
        } else {
            (PREC_PREFIX, PREC_PREFIX)
        };
        let operand = self.nested(t.position, |p| p.expr_bp(operand_min))?;
        let e = Self::node(
            ExprKind::Unary {
                op,
                operand: Box::new(operand.0),
            },
            t.position,
            operand.1 + 1,
        )?;
        Ok((e, prec))
    }

    fn primary(&mut self) -> Result<Parsed> {
        let t = self.peek().clone();
        let leaf = |kind| Self::node(kind, t.position, 1);
        match t.kind {
            TokenKind::Integer(ref digits) => {
                self.advance();
                let v = parse_integer(digits, t.position)?;
                leaf(ExprKind::Literal(Literal::Integer(v)))
            }
            TokenKind::Float(v) => {
                self.advance();
                leaf(ExprKind::Literal(Literal::Float(v)))
            }
            TokenKind::String(ref s) => {
                self.advance();
                leaf(ExprKind::Literal(Literal::String(s.clone())))
            }
            TokenKind::Keyword(Keyword::True) => {
                self.advance();
                leaf(ExprKind::Literal(Literal::Boolean(true)))
            }
            TokenKind::Keyword(Keyword::False) => {
                self.advance();
                leaf(ExprKind::Literal(Literal::Boolean(false)))
            }
            TokenKind::Keyword(Keyword::Null) => {
                self.advance();
                leaf(ExprKind::Literal(Literal::Null))
            }
            TokenKind::LParen => {
                self.advance();
                if self.is_keyword(Keyword::Select) {
                    return Err(Error::at(
                        ErrorKind::Unsupported,
                        self.peek().position,
                        "subqueries are not supported yet",
                    ));
                }
                let inner = self.nested(t.position, |p| p.expr())?;
                if *self.peek_kind() == TokenKind::Comma {
                    return Err(Error::at(
                        ErrorKind::Unsupported,
                        self.peek().position,
                        "row values are not supported",
                    ));
                }
                self.expect(&TokenKind::RParen, "`)`")?;
                Ok(inner)
            }
            TokenKind::Identifier { .. } => {
                let first = self.identifier("a column name")?;
                if *self.peek_kind() == TokenKind::LParen {
                    return Err(Error::at(
                        ErrorKind::Unsupported,
                        first.position,
                        format!(
                            "function calls are not supported yet (`{}(…)`)",
                            first.value
                        ),
                    ));
                }
                if self.eat(&TokenKind::Dot) {
                    if *self.peek_kind() == TokenKind::Star {
                        return Err(Error::syntax(
                            self.peek().position,
                            "`*` is only allowed as a whole SELECT item",
                        ));
                    }
                    let name = self.identifier("a column name after `.`")?;
                    if *self.peek_kind() == TokenKind::Dot {
                        return Err(Error::at(
                            ErrorKind::Unsupported,
                            self.peek().position,
                            "column references with more than one qualifier are not supported",
                        ));
                    }
                    return leaf(ExprKind::Column {
                        qualifier: Some(first),
                        name,
                    });
                }
                leaf(ExprKind::Column {
                    qualifier: None,
                    name: first,
                })
            }
            TokenKind::Keyword(
                k @ (Keyword::Case | Keyword::Cast | Keyword::Exists | Keyword::Distinct),
            ) => Err(Error::at(
                ErrorKind::Unsupported,
                t.position,
                format!("`{k}` expressions are not supported yet"),
            )),
            TokenKind::Star => Err(Error::syntax(
                t.position,
                "`*` is only allowed as a whole SELECT item",
            )),
            _ => Err(self.unexpected("an expression")),
        }
    }
}

fn parse_integer(text: &str, position: Position) -> Result<i64> {
    text.parse::<i64>().map_err(|_| {
        Error::at(
            ErrorKind::Overflow,
            position,
            format!("integer literal `{text}` is out of range for Int64"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn select(sql: &str) -> Select {
        match parse_statement(sql).unwrap() {
            Statement::Select(s) => *s,
            other => panic!("not a select: {other:?}"),
        }
    }

    fn expr(sql: &str) -> String {
        parse_expression(sql).unwrap().to_string()
    }

    fn err(sql: &str) -> Error {
        parse_statement(sql).unwrap_err()
    }

    #[test]
    fn select_variations() {
        assert_eq!(select("SELECT 1").to_string(), "SELECT 1");
        assert_eq!(select("select * from t;").to_string(), "SELECT * FROM t");
        assert_eq!(
            select("SELECT a, b AS bee, c cee, t.*, * FROM t").to_string(),
            "SELECT a, b AS bee, c AS cee, t.*, * FROM t"
        );
        assert_eq!(
            select("SELECT x.a FROM tbl AS x WHERE x.a > 1").to_string(),
            "SELECT x.a FROM tbl AS x WHERE (x.a > 1)"
        );
        assert_eq!(
            select("SELECT a FROM tbl x").to_string(),
            "SELECT a FROM tbl AS x"
        );
        assert_eq!(
            select(r#"SELECT "Weird Col" AS "Out""Name" FROM "My Table""#).to_string(),
            r#"SELECT "Weird Col" AS "Out""Name" FROM "My Table""#
        );
        assert_eq!(select("SELECT ALL a FROM t").to_string(), "SELECT a FROM t");
    }

    #[test]
    fn source_text_of_select_items() {
        let s = select("SELECT a+1, (b), -2 *  c AS x FROM t");
        let sources: Vec<&str> = s
            .projection
            .iter()
            .map(|i| match i {
                SelectItem::Expr { source, .. } => source.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(sources, vec!["a+1", "(b)", "-2 *  c"]);
    }

    #[test]
    fn precedence() {
        assert_eq!(expr("1 + 2 * 3"), "(1 + (2 * 3))");
        assert_eq!(expr("1 - 2 - 3"), "((1 - 2) - 3)");
        assert_eq!(expr("8 / 4 / 2 % 3"), "(((8 / 4) / 2) % 3)");
        assert_eq!(expr("(1 + 2) * 3"), "((1 + 2) * 3)");
        assert_eq!(expr("a OR b AND c"), "(a OR (b AND c))");
        assert_eq!(expr("a AND b OR c AND d"), "((a AND b) OR (c AND d))");
        assert_eq!(expr("NOT a AND b"), "((NOT a) AND b)");
        assert_eq!(expr("NOT a = b"), "(NOT (a = b))");
        assert_eq!(expr("NOT NOT a"), "(NOT (NOT a))");
        assert_eq!(expr("a + 1 < b * 2"), "((a + 1) < (b * 2))");
        assert_eq!(expr("a = b IS NULL"), "((a = b) IS NULL)");
        assert_eq!(expr("NOT a IS NOT NULL"), "(NOT (a IS NOT NULL))");
        assert_eq!(expr("a IS NULL IS NOT NULL"), "((a IS NULL) IS NOT NULL)");
        assert_eq!(expr("-a * b"), "((- a) * b)");
        assert_eq!(expr("- - a"), "(- (- a))");
        assert_eq!(expr("+a"), "(+ a)");
        assert_eq!(expr("a - -1"), "(a - -1)");
        assert_eq!(expr("a <> b OR a != c"), "((a <> b) OR (a <> c))");
        assert_eq!(expr("t.a >= 1.5e3"), "(t.a >= 1500.0)");
        assert_eq!(expr("((((a))))"), "a");
    }

    #[test]
    fn literals() {
        assert_eq!(
            parse_expression("-9223372036854775808").unwrap().kind,
            ExprKind::Literal(Literal::Integer(i64::MIN))
        );
        assert_eq!(
            parse_expression("- 2.5").unwrap().kind,
            ExprKind::Literal(Literal::Float(-2.5))
        );
        assert_eq!(expr("'it''s'"), "'it''s'");
        assert_eq!(expr("TRUE AND false OR NULL"), "((TRUE AND FALSE) OR NULL)");
        let e = parse_expression("9223372036854775808").unwrap_err();
        assert_eq!(e.kind, ErrorKind::Overflow);
        // The fold applies only directly before the literal.
        let e = parse_expression("-(9223372036854775808)").unwrap_err();
        assert_eq!(e.kind, ErrorKind::Overflow);
    }

    #[test]
    fn order_by_limit_offset() {
        let s = select(
            "SELECT a FROM t ORDER BY a DESC, b ASC NULLS FIRST, c NULLS LAST, 1 LIMIT 10 OFFSET 5",
        );
        assert_eq!(s.order_by.len(), 4);
        assert!(s.order_by[0].descending);
        assert_eq!(s.order_by[0].nulls_first, None);
        assert_eq!(s.order_by[1].nulls_first, Some(true));
        assert_eq!(s.order_by[2].nulls_first, Some(false));
        assert_eq!((s.limit, s.offset), (Some(10), Some(5)));
        let s = select("SELECT a FROM t OFFSET 3 LIMIT 2");
        assert_eq!((s.limit, s.offset), (Some(2), Some(3)));
        let s = select("SELECT a FROM t LIMIT ALL OFFSET 0");
        assert_eq!((s.limit, s.offset), (None, Some(0)));
        assert_eq!(
            select("SELECT a FROM t ORDER BY a DESC NULLS LAST LIMIT 0").to_string(),
            "SELECT a FROM t ORDER BY a DESC NULLS LAST LIMIT 0"
        );
    }

    #[test]
    fn explain_and_scripts() {
        assert!(matches!(
            parse_statement("EXPLAIN SELECT 1").unwrap(),
            Statement::Explain(_)
        ));
        assert_eq!(parse_statements(";;SELECT 1; ;SELECT 2;").unwrap().len(), 2);
        assert_eq!(parse_statements("  -- only a comment").unwrap().len(), 0);
        assert_eq!(
            err("SELECT 1; SELECT 2").message,
            "expected one statement, found 2"
        );
        assert_eq!(err("").message, "empty query");
    }

    fn assert_syntax(sql: &str, message: &str, column: u32) {
        let e = err(sql);
        assert_eq!(e.kind, ErrorKind::Syntax, "{sql}: {e}");
        assert_eq!(e.message, message, "{sql}");
        assert_eq!(e.position.unwrap().column, column, "{sql}");
    }

    #[test]
    fn invalid_sql_errors() {
        assert_syntax("SELECT", "expected an expression, found end of input", 7);
        assert_syntax(
            "SELECT FROM t",
            "expected an expression, found keyword `FROM`",
            8,
        );
        assert_syntax(
            "SELECT a,",
            "expected an expression, found end of input",
            10,
        );
        assert_syntax(
            "SELECT a FROM",
            "expected a table name, found end of input",
            14,
        );
        assert_syntax(
            "SELECT a b c FROM t",
            "expected end of statement, found identifier `c`",
            12,
        );
        assert_syntax("SELECT (1 + 2", "expected `)`, found end of input", 14);
        assert_syntax(
            "SELECT 1 +",
            "expected an expression, found end of input",
            11,
        );
        assert_syntax(
            "SELECT a < b < c",
            "comparison operators cannot be chained; use parentheses, e.g. `(a < b) = c`",
            14,
        );
        assert_syntax(
            "SELECT a IS b",
            "expected `NULL` after IS, found identifier `b`",
            13,
        );
        assert_syntax(
            "SELECT a FROM t WHERE",
            "expected an expression, found end of input",
            22,
        );
        assert_syntax(
            "SELECT a FROM t ORDER a",
            "expected `BY`, found identifier `a`",
            23,
        );
        assert_syntax(
            "SELECT a FROM t LIMIT -1",
            "LIMIT count must not be negative",
            23,
        );
        assert_syntax(
            "SELECT a FROM t LIMIT 1.5",
            "LIMIT must be followed by a non-negative integer literal, found number `1.5`",
            23,
        );
        assert_syntax(
            "SELECT a FROM t LIMIT 1 LIMIT 2",
            "LIMIT is specified more than once",
            25,
        );
        assert_syntax(
            "SELECT a FROM t ORDER BY a NULLS",
            "expected `FIRST` or `LAST` after NULLS, found end of input",
            33,
        );
        assert_syntax(
            "SELECT a AS FROM t",
            "expected an alias after AS, found keyword `FROM` (keywords must be double-quoted to be used as names)",
            13,
        );
        assert_syntax(
            "SELECT t.* + 1 FROM t",
            "expected end of statement, found `+`",
            12,
        );
        assert_syntax(
            "SELECT 1 + * FROM t",
            "`*` is only allowed as a whole SELECT item",
            12,
        );
        assert_syntax(
            "SELECT a FROM t WHERE a = NOT b",
            "expected an expression, found keyword `NOT`",
            27,
        );
        assert_syntax(
            "SELECT 1 SELECT 2",
            "expected end of statement, found keyword `SELECT`",
            10,
        );
        assert_syntax(
            "FROM t",
            "expected a statement (`SELECT` or `EXPLAIN`), found keyword `FROM`",
            1,
        );
        assert_syntax(
            "SELECT a FROM t WHERE a = 'x",
            "unterminated string literal",
            27,
        );
    }

    #[test]
    fn unsupported_syntax_is_reported_as_such() {
        for (sql, needle) in [
            ("SELECT DISTINCT a FROM t", "DISTINCT"),
            ("SELECT a FROM t GROUP BY a", "GROUP BY"),
            ("SELECT a FROM t HAVING a > 1", "HAVING"),
            ("SELECT a FROM t JOIN u ON a = b", "joins"),
            ("SELECT a FROM t LEFT JOIN u ON a = b", "joins"),
            ("SELECT a FROM t, u", "multiple tables"),
            ("SELECT a FROM (SELECT 1)", "subqueries in FROM"),
            ("SELECT count(*) FROM t", "function calls"),
            ("SELECT a FROM t WHERE a IN (1, 2)", "`IN`"),
            ("SELECT a FROM t WHERE a NOT LIKE 'x'", "`LIKE`"),
            ("SELECT a FROM t WHERE a BETWEEN 1 AND 2", "`BETWEEN`"),
            ("SELECT CASE WHEN a THEN 1 END FROM t", "`CASE`"),
            ("SELECT CAST(a AS int) FROM t", "`CAST`"),
            ("SELECT a FROM t UNION SELECT b FROM u", "set operations"),
            ("SELECT (SELECT 1)", "subqueries"),
            ("SELECT a IS TRUE FROM t", "IS NULL and IS NOT NULL"),
            ("INSERT INTO t VALUES (1)", "`INSERT` statements"),
            ("CREATE TABLE t (a int)", "`CREATE` statements"),
            ("WITH x AS (SELECT 1) SELECT * FROM x", "WITH"),
            ("EXPLAIN EXPLAIN SELECT 1", "EXPLAIN can only"),
            ("SELECT a FROM s.t", "schema-qualified"),
            ("SELECT a.b.c FROM t", "more than one qualifier"),
            ("SELECT (1, 2)", "row values"),
        ] {
            let e = err(sql);
            assert_eq!(e.kind, ErrorKind::Unsupported, "{sql}: {e}");
            assert!(e.message.contains(needle), "{sql}: {}", e.message);
            assert!(e.position.is_some(), "{sql}");
        }
    }

    #[test]
    fn deep_nesting_is_rejected_without_overflowing_the_stack() {
        let ok = format!("SELECT {}1{}", "(".repeat(64), ")".repeat(64));
        assert!(parse_statement(&ok).is_ok());
        let too_many = format!("SELECT {}1{}", "(".repeat(65), ")".repeat(65));
        assert_eq!(
            parse_statement(&too_many)
                .unwrap_err()
                .position
                .unwrap()
                .column,
            8 + 64
        );
        let chain = format!("SELECT 1{}", " + 1".repeat(255));
        assert!(parse_statement(&chain).is_ok());
        for sql in [
            format!("SELECT {}1{}", "(".repeat(100_000), ")".repeat(100_000)),
            format!("SELECT {}1", "- ".repeat(100_000)),
            format!("SELECT {}1", "NOT -(".repeat(30_000)),
            format!("SELECT {}TRUE", "NOT ".repeat(100_000)),
            format!("SELECT 1{}", " + 1".repeat(100_000)),
            format!(
                "SELECT a FROM t WHERE {}",
                vec!["a = 1"; 50_000].join(" OR ")
            ),
        ] {
            let e = parse_statement(&sql).unwrap_err();
            assert_eq!(e.kind, ErrorKind::Unsupported, "{}", &sql[..40]);
            assert!(e.message.contains("nested too deeply"), "{}", e.message);
        }
        // A long but shallow select list is fine.
        let wide = format!("SELECT {}", vec!["1"; 10_000].join(", "));
        assert_eq!(select(&wide).projection.len(), 10_000);
    }

    #[test]
    fn printing_is_a_fixpoint() {
        for sql in [
            "SELECT a + b * c - d / e % f AS x FROM t WHERE NOT a IS NULL AND b <> 3 OR c ORDER BY 1 DESC",
            "SELECT -a, - -1, +2.5e-3, 'x''y', NULL, TRUE FROM \"T T\" AS \"select\" LIMIT 3",
            "SELECT * FROM t WHERE (a OR b) AND NOT (c = d IS NOT NULL) ORDER BY a NULLS FIRST OFFSET 1",
            "EXPLAIN SELECT t.a FROM t ORDER BY a DESC NULLS LAST",
        ] {
            let once = parse_statement(sql).unwrap().to_string();
            let twice = parse_statement(&once).unwrap().to_string();
            assert_eq!(once, twice, "{sql}");
        }
    }
}
