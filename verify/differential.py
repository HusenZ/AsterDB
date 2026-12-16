#!/usr/bin/env python3
"""Differential testing: the Rust engine against the Python reference.

For each seed:

1. Generate deterministic datasets and write them as CSV files.
2. Load the CSV files into the Python reference (its own CSV reader) and
   check that a full scan returns exactly the generated rows.
3. Generate queries: random valid and invalid SELECTs, and character-level
   mutations of them.
4. Run every query through the Rust CLI (`asterdb --format json --batch`),
   one JSON result per query, and through the Python reference.
5. Compare: both succeed with identical column names, types, nullability,
   row order and values (floats bit-for-bit, including the sign of zero,
   and INT64 never equal to FLOAT64), or both fail with the same error code.

Usage:
    python3 verify/differential.py [--seeds 1-5] [--queries 600]
                                   [--mutations 150] [--bin PATH]

Exits with status 1 if any query disagrees.
"""

import argparse
import json
import math
import os
import subprocess
import sys
import tempfile
import time
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from asterdb_ref import Database, RefError  # noqa: E402
from generate import QueryGenerator, make_datasets, to_csv  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PY_TYPES = {"INT64": int, "FLOAT64": float, "UTF8": str, "BOOLEAN": bool}


def find_binary(explicit=None):
    candidates = [explicit, os.environ.get("ASTERDB_BIN")]
    candidates += [os.path.join(ROOT, "target", p, "asterdb") for p in ("release", "debug")]
    for c in candidates:
        if c and os.path.isfile(c) and os.access(c, os.X_OK):
            return c
    raise SystemExit(
        "asterdb binary not found: run `cargo build --release` first, or pass --bin / set ASTERDB_BIN"
    )


def same_value(a, b):
    if a is None or b is None:
        return a is None and b is None
    if type(a) is not type(b):
        return False
    if type(a) is float:
        return a == b and math.copysign(1.0, a) == math.copysign(1.0, b)
    return a == b


def check_value_types(columns, rows):
    """Each non-NULL value must have its column's type."""
    for row in rows:
        for v, (_, typ, _) in zip(row, columns):
            if v is not None and (typ == "NULL" or type(v) is not PY_TYPES[typ]):
                return "value %r does not match column type %s" % (v, typ)
    return None


def compare(rust, ref):
    """Returns None if the outcomes agree, else a description."""
    if "error" in rust:
        if isinstance(ref, RefError):
            if rust["error"]["code"] == ref.code:
                return None
            return "error codes differ: rust=%s ref=%s" % (rust["error"]["code"], ref.code)
        return "rust failed (%s: %s), reference succeeded" % (
            rust["error"]["code"],
            rust["error"]["message"],
        )
    if isinstance(ref, RefError):
        return "rust succeeded, reference failed (%s: %s)" % (ref.code, ref.message)
    rcols = [(c["name"], c["type"], c["nullable"]) for c in rust["columns"]]
    pcols = [tuple(c) for c in ref.columns]
    if rcols != pcols:
        return "columns differ: rust=%r ref=%r" % (rcols, pcols)
    for side, rows in (("rust", rust["rows"]), ("reference", ref.rows)):
        problem = check_value_types(rcols, rows)
        if problem:
            return side + ": " + problem
    if len(rust["rows"]) != len(ref.rows):
        return "row counts differ: rust=%d ref=%d" % (len(rust["rows"]), len(ref.rows))
    for i, (a, b) in enumerate(zip(rust["rows"], ref.rows)):
        if len(a) != len(b) or not all(same_value(x, y) for x, y in zip(a, b)):
            return "row %d differs: rust=%r ref=%r" % (i, a, b)
    return None


def run_seed(seed, n_queries, n_mutations, binary, verbose=False):
    datasets = make_datasets(seed)
    stats = Counter()
    mismatches = []
    with tempfile.TemporaryDirectory(prefix="asterdb-diff-") as tmp:
        ref = Database()
        load_args = []
        for name, (columns, rows) in sorted(datasets.items()):
            path = os.path.join(tmp, name + ".csv")
            text = to_csv(columns, rows)
            with open(path, "w", encoding="utf-8", newline="") as f:
                f.write(text)
            ref.register_csv(name, text)
            load_args += ["--load", "%s=%s" % (name, path)]

        gen = QueryGenerator(seed)
        tables = sorted(datasets)
        queries = ["SELECT * FROM %s" % t for t in tables]
        valid = [gen.query(tables) for _ in range(n_queries)]
        queries += valid
        queries += [gen.mutate(gen.rng.choice(valid)) for _ in range(n_mutations)]

        qpath = os.path.join(tmp, "queries.sql")
        with open(qpath, "w", encoding="utf-8") as f:
            f.write("\n".join(queries) + "\n")
        t0 = time.perf_counter()
        proc = subprocess.run(
            [binary, *load_args, "--format", "json", "--batch", qpath],
            capture_output=True,
            text=True,
            encoding="utf-8",
        )
        rust_time = time.perf_counter() - t0
        lines = proc.stdout.splitlines()
        if len(lines) != len(queries):
            raise SystemExit(
                "seed %d: expected %d results from asterdb, got %d\nstderr: %s"
                % (seed, len(queries), len(lines), proc.stderr[-2000:])
            )

        t0 = time.perf_counter()
        for i, (sql, line) in enumerate(zip(queries, lines)):
            rust = json.loads(line)
            try:
                ref_out = ref.execute(sql)
            except RefError as e:
                ref_out = e
            except RecursionError:
                ref_out = RefError("reference_recursion", "Python recursion limit")
            problem = compare(rust, ref_out)
            # The full scans must also reproduce the generated data exactly.
            if problem is None and i < len(tables):
                columns, rows = datasets[tables[i]]
                expected = [list(r) for r in rows]
                if not (
                    len(ref_out.rows) == len(expected)
                    and all(
                        all(same_value(x, y) for x, y in zip(a, b))
                        for a, b in zip(ref_out.rows, expected)
                    )
                ):
                    problem = "full scan of %s does not reproduce the generated data" % tables[i]
            if problem:
                stats["mismatch"] += 1
                mismatches.append((sql, problem))
            elif "error" in rust:
                stats["error:" + rust["error"]["code"]] += 1
            else:
                stats["ok"] += 1
                stats["rows"] += len(rust["rows"])
        ref_time = time.perf_counter() - t0
    stats["queries"] = len(queries)
    if verbose:
        print(
            "seed %d: %d queries, rust %.2fs, reference %.2fs"
            % (seed, len(queries), rust_time, ref_time)
        )
    return stats, mismatches


def parse_seeds(text):
    seeds = []
    for part in text.split(","):
        if "-" in part:
            a, b = part.split("-")
            seeds.extend(range(int(a), int(b) + 1))
        else:
            seeds.append(int(part))
    return seeds


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--seeds", default="1-5")
    ap.add_argument("--queries", type=int, default=600)
    ap.add_argument("--mutations", type=int, default=150)
    ap.add_argument("--bin")
    args = ap.parse_args(argv)
    binary = find_binary(args.bin)
    total = Counter()
    all_mismatches = []
    for seed in parse_seeds(args.seeds):
        stats, mismatches = run_seed(seed, args.queries, args.mutations, binary, verbose=True)
        total.update(stats)
        all_mismatches += [(seed, q, p) for q, p in mismatches]
    print("binary: %s" % binary)
    print("queries: %d, agreed: %d, mismatches: %d" % (total["queries"], total["queries"] - total["mismatch"], total["mismatch"]))
    print("  both succeeded: %d (%d rows compared)" % (total["ok"], total["rows"]))
    for key in sorted(k for k in total if k.startswith("error:")):
        print("  both failed with %s: %d" % (key[6:], total[key]))
    for seed, q, p in all_mismatches[:25]:
        print("\nMISMATCH (seed %d): %s\n  %s" % (seed, q, p))
    return 1 if all_mismatches else 0


if __name__ == "__main__":
    sys.exit(main())
