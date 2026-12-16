//! SQL lexer.
//!
//! Turns SQL text into a vector of [`Token`]s that ends with
//! [`TokenKind::Eof`]. The lexer is a hand-written scanner over characters.
//! It never skips input it does not understand: any character that cannot
//! start a token is a syntax error that points at that character.
//!
//! Lexical rules (see `docs/SQL.md`):
//!
//! * Whitespace: space, tab, line feed, carriage return, vertical tab and
//!   form feed.
//! * Comments: `-- …` to the end of the line, and `/* … */` block comments,
//!   which may nest. An unterminated block comment is an error.
//! * Identifiers: an ASCII letter or `_`, followed by ASCII letters, digits
//!   or `_`. They are folded to lower case and matched case-insensitively
//!   against keywords. Quoted identifiers `"…"` keep their spelling and may
//!   contain any character; `""` inside them stands for one `"`.
//! * Numbers: `123` is an integer. A number with a fraction or exponent is a
//!   float: `1.5`, `.5`, `1.`, `2e10`, `1.5E-3`. A number directly followed
//!   by a letter, digit, `_` or `.` (e.g. `12abc`, `1.2.3`) is malformed.
//! * Strings: `'…'`, where `''` stands for one `'`. Strings may span lines.
//! * Operators and punctuation: `+ - * / % = <> != < <= > >= ( ) , ; .`

use crate::error::{Error, Position, Result};
use crate::sql::token::{Keyword, Token, TokenKind};

/// Tokenises `sql`. Stops at the first error.
pub fn tokenize(sql: &str) -> Result<Vec<Token>> {
    Lexer::new(sql).run()
}

struct Lexer<'a> {
    src: &'a str,
    /// Byte offset of the next character.
    offset: usize,
    line: u32,
    column: u32,
}

fn is_sql_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Lexer {
            src,
            offset: 0,
            line: 1,
            column: 1,
        }
    }

    fn position(&self) -> Position {
        Position {
            offset: self.offset,
            line: self.line,
            column: self.column,
        }
    }

    fn peek(&self) -> Option<char> {
        self.src[self.offset..].chars().next()
    }

    fn peek_nth(&self, n: usize) -> Option<char> {
        self.src[self.offset..].chars().nth(n)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.offset += c.len_utf8();
        if c == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(c)
    }

    fn run(mut self) -> Result<Vec<Token>> {
        let mut tokens = Vec::new();
        loop {
            self.skip_trivia()?;
            let start = self.position();
            let Some(c) = self.peek() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    position: start,
                    end: self.offset,
                });
                return Ok(tokens);
            };
            let kind = if is_ident_start(c) {
                self.word()
            } else if c.is_ascii_digit()
                || (c == '.' && self.peek_nth(1).is_some_and(|d| d.is_ascii_digit()))
            {
                self.number(start)?
            } else if c == '\'' {
                self.string(start)?
            } else if c == '"' {
                self.quoted_identifier(start)?
            } else {
                self.symbol(start, c)?
            };
            tokens.push(Token {
                kind,
                position: start,
                end: self.offset,
            });
        }
    }

    /// Skips whitespace and comments.
    fn skip_trivia(&mut self) -> Result<()> {
        loop {
            match self.peek() {
                Some(c) if is_sql_whitespace(c) => {
                    self.bump();
                }
                Some('-') if self.peek_nth(1) == Some('-') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                Some('/') if self.peek_nth(1) == Some('*') => {
                    let start = self.position();
                    self.bump();
                    self.bump();
                    let mut depth = 1usize;
                    while depth > 0 {
                        match self.bump() {
                            None => {
                                return Err(Error::syntax(start, "unterminated block comment"));
                            }
                            Some('*') if self.peek() == Some('/') => {
                                self.bump();
                                depth -= 1;
                            }
                            Some('/') if self.peek() == Some('*') => {
                                self.bump();
                                depth += 1;
                            }
                            Some(_) => {}
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn word(&mut self) -> TokenKind {
        let begin = self.offset;
        while self.peek().is_some_and(is_ident_continue) {
            self.bump();
        }
        let text = &self.src[begin..self.offset];
        match Keyword::lookup(text) {
            Some(k) => TokenKind::Keyword(k),
            None => TokenKind::Identifier {
                value: text.to_ascii_lowercase(),
                quoted: false,
            },
        }
    }

    fn digits(&mut self) -> usize {
        let mut n = 0;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
            n += 1;
        }
        n
    }

    fn number(&mut self, start: Position) -> Result<TokenKind> {
        let begin = self.offset;
        let int_digits = self.digits();
        let mut is_float = false;
        if self.peek() == Some('.') {
            is_float = true;
            self.bump();
            let frac_digits = self.digits();
            if int_digits == 0 && frac_digits == 0 {
                return Err(Error::syntax(start, "malformed number `.`"));
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            if self.digits() == 0 {
                let text = &self.src[begin..self.offset];
                return Err(Error::syntax(
                    start,
                    format!("malformed number `{text}`: the exponent has no digits"),
                ));
            }
        }
        // `12abc`, `1.2.3` and `1e5x` are malformed, not two tokens.
        if self
            .peek()
            .is_some_and(|c| is_ident_continue(c) || c == '.')
        {
            while self
                .peek()
                .is_some_and(|c| is_ident_continue(c) || c == '.')
            {
                self.bump();
            }
            let text = &self.src[begin..self.offset];
            return Err(Error::syntax(start, format!("malformed number `{text}`")));
        }
        let text = &self.src[begin..self.offset];
        if !is_float {
            return Ok(TokenKind::Integer(text.to_string()));
        }
        let value: f64 = text
            .parse()
            .map_err(|_| Error::syntax(start, format!("malformed number `{text}`")))?;
        if !value.is_finite() {
            return Err(Error::at(
                crate::error::ErrorKind::Overflow,
                start,
                format!("number `{text}` is out of range for Float64"),
            ));
        }
        Ok(TokenKind::Float(value))
    }

    /// Reads a `quote`-delimited token where a doubled quote stands for one.
    fn delimited(&mut self, start: Position, quote: char, what: &str) -> Result<String> {
        self.bump(); // opening quote
        let mut value = String::new();
        loop {
            match self.bump() {
                None => return Err(Error::syntax(start, format!("unterminated {what}"))),
                Some(c) if c == quote => {
                    if self.peek() == Some(quote) {
                        self.bump();
                        value.push(quote);
                    } else {
                        return Ok(value);
                    }
                }
                Some(c) => value.push(c),
            }
        }
    }

    fn string(&mut self, start: Position) -> Result<TokenKind> {
        Ok(TokenKind::String(self.delimited(
            start,
            '\'',
            "string literal",
        )?))
    }

    fn quoted_identifier(&mut self, start: Position) -> Result<TokenKind> {
        let value = self.delimited(start, '"', "quoted identifier")?;
        if value.is_empty() {
            return Err(Error::syntax(start, "zero-length quoted identifier"));
        }
        Ok(TokenKind::Identifier {
            value,
            quoted: true,
        })
    }

    fn symbol(&mut self, start: Position, c: char) -> Result<TokenKind> {
        self.bump();
        let kind = match c {
            '+' => TokenKind::Plus,
            '-' => TokenKind::Minus,
            '*' => TokenKind::Star,
            '/' => TokenKind::Slash,
            '%' => TokenKind::Percent,
            '=' => TokenKind::Eq,
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            ',' => TokenKind::Comma,
            ';' => TokenKind::Semicolon,
            '.' => TokenKind::Dot,
            '<' => match self.peek() {
                Some('=') => {
                    self.bump();
                    TokenKind::LtEq
                }
                Some('>') => {
                    self.bump();
                    TokenKind::NotEq
                }
                _ => TokenKind::Lt,
            },
            '>' => {
                if self.peek() == Some('=') {
                    self.bump();
                    TokenKind::GtEq
                } else {
                    TokenKind::Gt
                }
            }
            '!' if self.peek() == Some('=') => {
                self.bump();
                TokenKind::NotEq
            }
            other => {
                let shown = if other.is_control() {
                    format!("U+{:04X}", other as u32)
                } else {
                    format!("`{other}`")
                };
                return Err(Error::syntax(
                    start,
                    format!("unexpected character {shown}"),
                ));
            }
        };
        Ok(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorKind;

    fn kinds(sql: &str) -> Vec<TokenKind> {
        tokenize(sql).unwrap().into_iter().map(|t| t.kind).collect()
    }

    fn ident(s: &str) -> TokenKind {
        TokenKind::Identifier {
            value: s.into(),
            quoted: false,
        }
    }

    fn err(sql: &str) -> Error {
        tokenize(sql).unwrap_err()
    }

    #[test]
    fn keywords_are_case_insensitive_and_identifiers_fold() {
        assert_eq!(
            kinds("SeLeCt Foo_1, _bar FROM T"),
            vec![
                TokenKind::Keyword(Keyword::Select),
                ident("foo_1"),
                TokenKind::Comma,
                ident("_bar"),
                TokenKind::Keyword(Keyword::From),
                ident("t"),
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn nulls_first_last_are_not_reserved() {
        assert_eq!(
            kinds("nulls first last"),
            vec![
                ident("nulls"),
                ident("first"),
                ident("last"),
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn every_keyword_round_trips() {
        for k in Keyword::ALL {
            assert_eq!(Keyword::lookup(k.as_str()), Some(*k));
            assert_eq!(Keyword::lookup(&k.as_str().to_lowercase()), Some(*k));
        }
        assert_eq!(Keyword::lookup("selectx"), None);
    }

    #[test]
    fn quoted_identifiers_keep_case_and_escape_quotes() {
        assert_eq!(
            kinds(r#""Mixed Case" "a""b" "select""#),
            vec![
                TokenKind::Identifier {
                    value: "Mixed Case".into(),
                    quoted: true
                },
                TokenKind::Identifier {
                    value: "a\"b".into(),
                    quoted: true
                },
                TokenKind::Identifier {
                    value: "select".into(),
                    quoted: true
                },
                TokenKind::Eof
            ]
        );
        assert_eq!(err(r#""""#).message, "zero-length quoted identifier");
        assert_eq!(err(r#"x "abc"#).message, "unterminated quoted identifier");
    }

    #[test]
    fn string_literals_and_escapes() {
        assert_eq!(
            kinds("'it''s' '' 'multi\nline' 'ünï ☃'"),
            vec![
                TokenKind::String("it's".into()),
                TokenKind::String("".into()),
                TokenKind::String("multi\nline".into()),
                TokenKind::String("ünï ☃".into()),
                TokenKind::Eof
            ]
        );
        // Backslashes have no special meaning.
        assert_eq!(
            kinds(r"'a\nb'"),
            vec![TokenKind::String(r"a\nb".into()), TokenKind::Eof]
        );
        let e = err("SELECT 'abc");
        assert_eq!(e.kind, ErrorKind::Syntax);
        assert_eq!(e.message, "unterminated string literal");
        assert_eq!(e.position.unwrap().column, 8);
        // A doubled quote at the very end is an escape, so this is unterminated.
        assert_eq!(err("'abc''").message, "unterminated string literal");
    }

    #[test]
    fn numeric_literals() {
        assert_eq!(
            kinds("0 42 9223372036854775808 1.5 .5 1. 2e10 1.5E-3 7e+2"),
            vec![
                TokenKind::Integer("0".into()),
                TokenKind::Integer("42".into()),
                TokenKind::Integer("9223372036854775808".into()),
                TokenKind::Float(1.5),
                TokenKind::Float(0.5),
                TokenKind::Float(1.0),
                TokenKind::Float(2e10),
                TokenKind::Float(1.5e-3),
                TokenKind::Float(700.0),
                TokenKind::Eof
            ]
        );
        // Minus is a separate token; the parser applies it.
        assert_eq!(
            kinds("-1"),
            vec![
                TokenKind::Minus,
                TokenKind::Integer("1".into()),
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn malformed_numbers_are_rejected() {
        for (sql, msg) in [
            ("12abc", "malformed number `12abc`"),
            ("1.2.3", "malformed number `1.2.3`"),
            ("1e", "malformed number `1e`: the exponent has no digits"),
            ("1e+", "malformed number `1e+`: the exponent has no digits"),
            ("3_000", "malformed number `3_000`"),
        ] {
            let e = err(sql);
            assert_eq!(e.kind, ErrorKind::Syntax, "{sql}");
            assert_eq!(e.message, msg, "{sql}");
            assert_eq!(e.position, Some(Position::START), "{sql}");
        }
        let e = err("1e999");
        assert_eq!(e.kind, ErrorKind::Overflow);
    }

    #[test]
    fn operators_and_punctuation() {
        assert_eq!(
            kinds("+-*/%=<><=>=!=<>(),;."),
            vec![
                TokenKind::Plus,
                TokenKind::Minus,
                TokenKind::Star,
                TokenKind::Slash,
                TokenKind::Percent,
                TokenKind::Eq,
                TokenKind::NotEq,
                TokenKind::LtEq,
                TokenKind::GtEq,
                TokenKind::NotEq,
                TokenKind::NotEq,
                TokenKind::LParen,
                TokenKind::RParen,
                TokenKind::Comma,
                TokenKind::Semicolon,
                TokenKind::Dot,
                TokenKind::Eof
            ]
        );
        assert_eq!(
            kinds("a.b"),
            vec![ident("a"), TokenKind::Dot, ident("b"), TokenKind::Eof]
        );
    }

    #[test]
    fn comments_are_skipped() {
        assert_eq!(
            kinds("SELECT -- line comment\n 1 /* block /* nested */ still */ + 2 --eof"),
            vec![
                TokenKind::Keyword(Keyword::Select),
                TokenKind::Integer("1".into()),
                TokenKind::Plus,
                TokenKind::Integer("2".into()),
                TokenKind::Eof
            ]
        );
        let e = err("SELECT 1 /* open /* nested */");
        assert_eq!(e.message, "unterminated block comment");
        assert_eq!(e.position.unwrap().column, 10);
        // `-` followed by `-` inside a string is not a comment.
        assert_eq!(
            kinds("'--x'"),
            vec![TokenKind::String("--x".into()), TokenKind::Eof]
        );
    }

    #[test]
    fn invalid_characters_are_errors_with_positions() {
        for (sql, col, shown) in [
            ("SELECT @", 8, "`@`"),
            ("a # b", 3, "`#`"),
            ("x ! y", 3, "`!`"),
            ("SELECT ü", 8, "`ü`"),
            ("a || b", 3, "`|`"),
            ("SELECT \u{0}", 8, "U+0000"),
            ("`a`", 1, "`` ` ``"),
        ] {
            let e = err(sql);
            assert_eq!(e.kind, ErrorKind::Syntax, "{sql}");
            if shown != "`` ` ``" {
                assert_eq!(e.message, format!("unexpected character {shown}"), "{sql}");
            }
            assert_eq!(e.position.unwrap().column, col, "{sql}");
        }
    }

    #[test]
    fn positions_track_lines_and_characters() {
        let toks = tokenize("SELECT\n  'é', x\r\n\tFROM").unwrap();
        let pos: Vec<(u32, u32, usize)> = toks
            .iter()
            .map(|t| (t.position.line, t.position.column, t.position.offset))
            .collect();
        // SELECT, 'é', `,`, x, FROM, EOF
        assert_eq!(
            pos,
            vec![
                (1, 1, 0),
                (2, 3, 9),
                (2, 6, 13),
                (2, 8, 15),
                (3, 2, 19),
                (3, 6, 23)
            ]
        );
        assert_eq!(toks[1].end, 13, "end is a byte offset (é is 2 bytes)");
    }

    #[test]
    fn empty_and_whitespace_only_input() {
        assert_eq!(kinds(""), vec![TokenKind::Eof]);
        assert_eq!(kinds(" \t\n\r\x0b\x0c -- c\n/* c */"), vec![TokenKind::Eof]);
    }
}
