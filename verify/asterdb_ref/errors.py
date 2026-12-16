"""Errors raised by the reference implementation.

Error codes are the same strings the Rust engine reports (``syntax_error``,
``unknown_column``, ...), so the differential tests can compare them.
"""


class RefError(Exception):
    def __init__(self, code, message, line=None, column=None):
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message
        self.line = line
        self.column = column
