"""Independent Python reference implementation of AsterDB's Phase 1 SQL subset.

This package re-implements, from the documented semantics, everything the
Rust engine does for a query: lexing, parsing, name resolution, type
checking and evaluation. It shares no code with the engine and never calls
it. It favours obvious code over speed.

Entry point: :class:`Database`.
"""

from .errors import RefError
from .engine import Database, Result

__all__ = ["Database", "RefError", "Result"]
