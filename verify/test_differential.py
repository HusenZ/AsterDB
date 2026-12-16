"""Differential tests: the Rust engine (via its CLI) against the reference.

Requires a built `asterdb` binary (target/release or target/debug, or the
ASTERDB_BIN environment variable). Run:

    cargo build --release
    python3 -m unittest discover -s verify
"""

import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import differential  # noqa: E402
from asterdb_ref import engine  # noqa: E402

SEEDS = range(1, 6)
QUERIES = 600
MUTATIONS = 150


class DifferentialTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = differential.find_binary()

    def test_engine_agrees_with_reference(self):
        for seed in SEEDS:
            stats, mismatches = differential.run_seed(seed, QUERIES, MUTATIONS, self.binary)
            with self.subTest(seed=seed):
                self.assertEqual(
                    mismatches,
                    [],
                    "seed %d: %d of %d queries disagree" % (seed, len(mismatches), stats["queries"]),
                )
                # The generated workload must exercise both successes and a
                # variety of errors, or the comparison proves little.
                self.assertGreater(stats["ok"], QUERIES // 3)
                self.assertGreater(stats["rows"], 1000)
                errors = [k for k in stats if k.startswith("error:")]
                self.assertGreaterEqual(len(errors), 6, errors)


class HarnessSensitivityTests(unittest.TestCase):
    """Injects known faults into the reference and checks that the
    differential harness reports them, so that agreement is meaningful."""

    @classmethod
    def setUpClass(cls):
        cls.binary = differential.find_binary()

    def mismatches_with(self, name, replacement):
        original = getattr(engine, name)
        setattr(engine, name, replacement)
        try:
            return sum(
                differential.run_seed(seed, 400, 0, self.binary)[0]["mismatch"] for seed in (1, 2, 3)
            )
        finally:
            setattr(engine, name, original)

    def test_detects_wrong_integer_division(self):
        self.assertGreater(self.mismatches_with("int_div", lambda a, b: a // b), 0)

    def test_detects_wrong_remainder_sign(self):
        self.assertGreater(self.mismatches_with("int_rem", lambda a, b: a % b), 0)

    def test_detects_missing_overflow_check(self):
        self.assertGreater(self.mismatches_with("check_int", lambda v: v), 0)

    def test_detects_wrong_null_ordering(self):
        original = engine.compare_keys

        def flipped(keys, x, y):
            return original([(b, d, not nf) for b, d, nf in keys], x, y)

        self.assertGreater(self.mismatches_with("compare_keys", flipped), 0)

    def test_detects_unstable_sorting(self):
        original = engine.compare_keys

        def unstable(keys, x, y):
            c = original(keys, x, y)
            return c if c != 0 else -1

        self.assertGreater(self.mismatches_with("compare_keys", unstable), 0)

    def test_detects_eager_or(self):
        original = engine.evaluate

        def eager(b, row):
            if b[0] == "bin" and b[1] == "OR":
                lv, rv = eager(b[2], row), eager(b[3], row)
                if lv is True or rv is True:
                    return True
                return False if lv is False and rv is False else None
            return original(b, row)

        self.assertGreater(self.mismatches_with("evaluate", eager), 0)

    def test_detects_eager_and(self):
        original = engine.evaluate

        def eager(b, row):
            if b[0] == "bin" and b[1] == "AND":
                lv, rv = eager(b[2], row), eager(b[3], row)
                if lv is False or rv is False:
                    return False
                return True if lv is True and rv is True else None
            return original(b, row)

        self.assertGreater(self.mismatches_with("evaluate", eager), 0)


if __name__ == "__main__":
    unittest.main()
