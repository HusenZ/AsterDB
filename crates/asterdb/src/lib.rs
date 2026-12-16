//! AsterDB: an analytical SQL query engine built from scratch.
//!
//! Phase 1 pipeline (see `docs/ARCHITECTURE.md`):
//!
//! ```text
//! SQL text → sql::lexer → sql::parser → ast → logical::binder → LogicalPlan
//!          → execution (pull-based operators) → QueryResult
//! ```
//!
//! Start with [`Engine`].

pub mod ast;
pub mod catalog;
pub mod engine;
pub mod error;
pub mod execution;
pub mod expressions;
pub mod logical;
pub mod sql;
pub mod storage;
pub mod types;

pub use catalog::Catalog;
pub use engine::{Engine, QueryMetrics, QueryResult, ResultKind};
pub use error::{Error, ErrorKind, Position, Result};
pub use logical::LogicalPlan;
pub use storage::{RecordBatch, Row, Table};
pub use types::{DataType, Field, Schema, Value};
