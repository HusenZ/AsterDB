//! SQL text processing: tokens, lexer and parser.

pub mod lexer;
pub mod parser;
pub mod token;

pub use lexer::tokenize;
pub use parser::{
    MAX_EXPR_DEPTH, MAX_NESTING, parse_expression, parse_statement, parse_statements,
};
pub use token::{Keyword, Token, TokenKind};
