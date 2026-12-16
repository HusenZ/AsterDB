//! SQL tokens.

use crate::error::Position;
use std::fmt;

/// Reserved words. They cannot be used as unquoted identifiers.
///
/// The list includes keywords of syntax that Phase 1 does not support yet
/// (`GROUP`, `JOIN`, ...). Reserving them now lets the parser report "not
/// supported" instead of misreading them as aliases.
///
/// `NULLS`, `FIRST` and `LAST` are *not* reserved. They are ordinary
/// identifiers that the parser recognises only after an ORDER BY item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Keyword {
    All,
    Alter,
    And,
    As,
    Asc,
    Between,
    By,
    Case,
    Cast,
    Create,
    Cross,
    Delete,
    Desc,
    Distinct,
    Drop,
    Else,
    End,
    Except,
    Exists,
    Explain,
    False,
    Fetch,
    From,
    Full,
    Group,
    Having,
    Ilike,
    In,
    Inner,
    Insert,
    Intersect,
    Into,
    Is,
    Join,
    Left,
    Like,
    Limit,
    Natural,
    Not,
    Null,
    Offset,
    On,
    Or,
    Order,
    Outer,
    Right,
    Select,
    Set,
    Table,
    Then,
    True,
    Union,
    Update,
    Using,
    Values,
    When,
    Where,
    Window,
    With,
}

impl Keyword {
    /// All keywords, for documentation and tests.
    pub const ALL: &'static [Keyword] = &[
        Keyword::All,
        Keyword::Alter,
        Keyword::And,
        Keyword::As,
        Keyword::Asc,
        Keyword::Between,
        Keyword::By,
        Keyword::Case,
        Keyword::Cast,
        Keyword::Create,
        Keyword::Cross,
        Keyword::Delete,
        Keyword::Desc,
        Keyword::Distinct,
        Keyword::Drop,
        Keyword::Else,
        Keyword::End,
        Keyword::Except,
        Keyword::Exists,
        Keyword::Explain,
        Keyword::False,
        Keyword::Fetch,
        Keyword::From,
        Keyword::Full,
        Keyword::Group,
        Keyword::Having,
        Keyword::Ilike,
        Keyword::In,
        Keyword::Inner,
        Keyword::Insert,
        Keyword::Intersect,
        Keyword::Into,
        Keyword::Is,
        Keyword::Join,
        Keyword::Left,
        Keyword::Like,
        Keyword::Limit,
        Keyword::Natural,
        Keyword::Not,
        Keyword::Null,
        Keyword::Offset,
        Keyword::On,
        Keyword::Or,
        Keyword::Order,
        Keyword::Outer,
        Keyword::Right,
        Keyword::Select,
        Keyword::Set,
        Keyword::Table,
        Keyword::Then,
        Keyword::True,
        Keyword::Union,
        Keyword::Update,
        Keyword::Using,
        Keyword::Values,
        Keyword::When,
        Keyword::Where,
        Keyword::Window,
        Keyword::With,
    ];

    /// Upper-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Keyword::All => "ALL",
            Keyword::Alter => "ALTER",
            Keyword::And => "AND",
            Keyword::As => "AS",
            Keyword::Asc => "ASC",
            Keyword::Between => "BETWEEN",
            Keyword::By => "BY",
            Keyword::Case => "CASE",
            Keyword::Cast => "CAST",
            Keyword::Create => "CREATE",
            Keyword::Cross => "CROSS",
            Keyword::Delete => "DELETE",
            Keyword::Desc => "DESC",
            Keyword::Distinct => "DISTINCT",
            Keyword::Drop => "DROP",
            Keyword::Else => "ELSE",
            Keyword::End => "END",
            Keyword::Except => "EXCEPT",
            Keyword::Exists => "EXISTS",
            Keyword::Explain => "EXPLAIN",
            Keyword::False => "FALSE",
            Keyword::Fetch => "FETCH",
            Keyword::From => "FROM",
            Keyword::Full => "FULL",
            Keyword::Group => "GROUP",
            Keyword::Having => "HAVING",
            Keyword::Ilike => "ILIKE",
            Keyword::In => "IN",
            Keyword::Inner => "INNER",
            Keyword::Insert => "INSERT",
            Keyword::Intersect => "INTERSECT",
            Keyword::Into => "INTO",
            Keyword::Is => "IS",
            Keyword::Join => "JOIN",
            Keyword::Left => "LEFT",
            Keyword::Like => "LIKE",
            Keyword::Limit => "LIMIT",
            Keyword::Natural => "NATURAL",
            Keyword::Not => "NOT",
            Keyword::Null => "NULL",
            Keyword::Offset => "OFFSET",
            Keyword::On => "ON",
            Keyword::Or => "OR",
            Keyword::Order => "ORDER",
            Keyword::Outer => "OUTER",
            Keyword::Right => "RIGHT",
            Keyword::Select => "SELECT",
            Keyword::Set => "SET",
            Keyword::Table => "TABLE",
            Keyword::Then => "THEN",
            Keyword::True => "TRUE",
            Keyword::Union => "UNION",
            Keyword::Update => "UPDATE",
            Keyword::Using => "USING",
            Keyword::Values => "VALUES",
            Keyword::When => "WHEN",
            Keyword::Where => "WHERE",
            Keyword::Window => "WINDOW",
            Keyword::With => "WITH",
        }
    }

    /// Case-insensitive keyword lookup of an unquoted word.
    pub fn lookup(word: &str) -> Option<Keyword> {
        Keyword::ALL
            .iter()
            .copied()
            .find(|k| k.as_str().eq_ignore_ascii_case(word))
    }
}

impl fmt::Display for Keyword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The kind and payload of a token.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Keyword(Keyword),
    /// An identifier. Unquoted identifiers are folded to lower case;
    /// quoted identifiers (`"Name"`) keep their exact spelling.
    Identifier {
        value: String,
        quoted: bool,
    },
    /// An integer literal, kept as its digit string so the parser can apply
    /// a sign before range checking (`-9223372036854775808` is valid).
    Integer(String),
    /// A floating-point literal (it has a fractional part or an exponent).
    Float(f64),
    /// A string literal, with `''` escapes already resolved.
    String(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    LParen,
    RParen,
    Comma,
    Semicolon,
    Dot,
    /// End of input. The token stream always ends with exactly one `Eof`.
    Eof,
}

impl TokenKind {
    /// How the token is described in error messages.
    pub fn describe(&self) -> String {
        match self {
            TokenKind::Keyword(k) => format!("keyword `{k}`"),
            TokenKind::Identifier { value, quoted } => {
                if *quoted {
                    format!("identifier `\"{value}\"`")
                } else {
                    format!("identifier `{value}`")
                }
            }
            TokenKind::Integer(s) => format!("integer `{s}`"),
            TokenKind::Float(v) => format!("number `{v:?}`"),
            TokenKind::String(s) => format!("string '{}'", s.replace('\'', "''")),
            TokenKind::Eof => "end of input".to_string(),
            other => format!("`{}`", other.symbol()),
        }
    }

    fn symbol(&self) -> &'static str {
        match self {
            TokenKind::Plus => "+",
            TokenKind::Minus => "-",
            TokenKind::Star => "*",
            TokenKind::Slash => "/",
            TokenKind::Percent => "%",
            TokenKind::Eq => "=",
            TokenKind::NotEq => "<>",
            TokenKind::Lt => "<",
            TokenKind::LtEq => "<=",
            TokenKind::Gt => ">",
            TokenKind::GtEq => ">=",
            TokenKind::LParen => "(",
            TokenKind::RParen => ")",
            TokenKind::Comma => ",",
            TokenKind::Semicolon => ";",
            TokenKind::Dot => ".",
            _ => "",
        }
    }
}

/// A token with its location in the source text.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    /// Position of the first character.
    pub position: Position,
    /// Byte offset one past the last character.
    pub end: usize,
}
