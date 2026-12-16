//! AsterDB: an analytical SQL query engine built from scratch.
//!
//! Phase 1 pipeline (see `docs/ARCHITECTURE.md`):
//!
//! ```text
//! SQL text → sql::lexer → sql::parser → ast → logical (binder, plan)
//!          → execution (pull-based operators) → query result
//! ```

pub mod ast;
pub mod error;
pub mod sql;

pub use error::{Error, ErrorKind, Position, Result};
