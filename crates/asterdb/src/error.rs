//! Structured errors.
//!
//! Every failure in AsterDB is an [`Error`] value: lexing, parsing,
//! planning, data loading and execution alike. The engine never panics on
//! bad input. Each error has:
//!
//! * a machine-readable [`ErrorKind`], whose [`ErrorKind::code`] is a stable
//!   string used by the CLI's JSON output and by the differential tests;
//! * a human-readable message;
//! * an optional [`Position`] in the SQL text, for errors that come from a
//!   specific token.

use std::fmt;

/// A location in SQL source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    /// Byte offset from the start of the text.
    pub offset: usize,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column, counted in Unicode scalar values (characters).
    pub column: u32,
}

impl Position {
    /// The position of the first character of a text.
    pub const START: Position = Position {
        offset: 0,
        line: 1,
        column: 1,
    };
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}

/// The category of an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// Malformed SQL: invalid tokens or grammar violations.
    Syntax,
    /// Valid SQL that AsterDB does not support yet (e.g. `GROUP BY`).
    Unsupported,
    /// A referenced table does not exist.
    UnknownTable,
    /// A referenced column does not exist.
    UnknownColumn,
    /// An unqualified column name or ORDER BY name matches more than one
    /// column.
    AmbiguousColumn,
    /// A table with the same name is already registered.
    DuplicateTable,
    /// A schema contains the same column name twice.
    DuplicateColumn,
    /// An expression combines incompatible types, or a clause has the wrong
    /// type (e.g. a non-boolean WHERE predicate).
    Type,
    /// Table data does not match its schema, or an input file is malformed.
    InvalidData,
    /// Division or remainder by zero at execution time.
    DivisionByZero,
    /// An arithmetic result does not fit its type (Int64 overflow, or a
    /// Float64 result that is not finite).
    Overflow,
    /// An I/O failure (reading a data file).
    Io,
    /// A broken internal invariant: a bug in AsterDB, never a user error.
    Internal,
}

impl ErrorKind {
    /// Stable identifier of the error kind.
    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::Syntax => "syntax_error",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::UnknownTable => "unknown_table",
            ErrorKind::UnknownColumn => "unknown_column",
            ErrorKind::AmbiguousColumn => "ambiguous_column",
            ErrorKind::DuplicateTable => "duplicate_table",
            ErrorKind::DuplicateColumn => "duplicate_column",
            ErrorKind::Type => "type_error",
            ErrorKind::InvalidData => "invalid_data",
            ErrorKind::DivisionByZero => "division_by_zero",
            ErrorKind::Overflow => "overflow",
            ErrorKind::Io => "io_error",
            ErrorKind::Internal => "internal_error",
        }
    }

    fn label(self) -> &'static str {
        match self {
            ErrorKind::Syntax => "syntax error",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::UnknownTable => "unknown table",
            ErrorKind::UnknownColumn => "unknown column",
            ErrorKind::AmbiguousColumn => "ambiguous column",
            ErrorKind::DuplicateTable => "duplicate table",
            ErrorKind::DuplicateColumn => "duplicate column",
            ErrorKind::Type => "type error",
            ErrorKind::InvalidData => "invalid data",
            ErrorKind::DivisionByZero => "division by zero",
            ErrorKind::Overflow => "overflow",
            ErrorKind::Io => "I/O error",
            ErrorKind::Internal => "internal error",
        }
    }
}

/// An AsterDB error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: String,
    pub position: Option<Position>,
}

/// Result type used throughout AsterDB.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Error {
        Error {
            kind,
            message: message.into(),
            position: None,
        }
    }

    pub fn at(kind: ErrorKind, position: Position, message: impl Into<String>) -> Error {
        Error {
            kind,
            message: message.into(),
            position: Some(position),
        }
    }

    pub fn syntax(position: Position, message: impl Into<String>) -> Error {
        Error::at(ErrorKind::Syntax, position, message)
    }

    pub fn code(&self) -> &'static str {
        self.kind.code()
    }

    /// Renders the error with the offending line of `source` and a caret
    /// under the error position, e.g.
    ///
    /// ```text
    /// syntax error at line 1, column 8: expected an expression, found `FROM`
    ///   SELECT FROM t
    ///          ^
    /// ```
    pub fn render(&self, source: &str) -> String {
        let mut out = self.to_string();
        if let Some(pos) = self.position
            && let Some(line) = source.lines().nth(pos.line as usize - 1)
        {
            let caret_pad: String = line
                .chars()
                .take(pos.column as usize - 1)
                .map(|c| if c == '\t' { '\t' } else { ' ' })
                .collect();
            out.push_str(&format!("\n  {line}\n  {caret_pad}^"));
        }
        out
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.position {
            Some(p) => write!(f, "{} at {}: {}", self.kind.label(), p, self.message),
            None => write!(f, "{}: {}", self.kind.label(), self.message),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::new(ErrorKind::Io, e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_codes() {
        let e = Error::syntax(
            Position {
                offset: 7,
                line: 1,
                column: 8,
            },
            "expected an expression, found `FROM`",
        );
        assert_eq!(
            e.to_string(),
            "syntax error at line 1, column 8: expected an expression, found `FROM`"
        );
        assert_eq!(e.code(), "syntax_error");
        let e = Error::new(ErrorKind::DivisionByZero, "division by zero");
        assert_eq!(e.to_string(), "division by zero: division by zero");
        assert_eq!(e.code(), "division_by_zero");
    }

    #[test]
    fn render_points_at_the_column() {
        let sql = "SELECT a\nFROM t WHERE @";
        let e = Error::syntax(
            Position {
                offset: 22,
                line: 2,
                column: 14,
            },
            "unexpected character `@`",
        );
        let r = e.render(sql);
        assert!(r.ends_with("  FROM t WHERE @\n               ^"), "{r}");
    }
}
