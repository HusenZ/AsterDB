# AsterDB — Handoff

## Current state

* AsterDB is at **project setup**. The repository contains the plan
  (`PLAN.md`), the architecture design (`docs/ARCHITECTURE.md`), the README,
  the MIT licence and `.gitignore`.
* **No engine code exists yet.** No Rust workspace, Python verification
  package, tests or benchmarks have been created.
* **Phase 1 (SQL foundation) has not started.** It is waiting for approval.

## Repository

* Public repository: <https://github.com/HusenZ/AsterDB>. The default
  branch is `master`.
* The history starts with the AsterDB initial commit (`git log`).

## Project origin

This repository was previously used for an unrelated earlier project. On
2026-12-16 it was deliberately reset for AsterDB:
* the GitHub repository was renamed;
* the Git history was replaced by a new initial commit;
* the local folder was renamed.

None of the earlier project's code or history is part of AsterDB. A full
local backup of the previous repository is stored outside this project
directory, at `../FlowGuard-backup-2026-12-16/`. See its `MANIFEST.txt`.
Keep that backup; it is not needed to build or develop AsterDB.

## Next step: Phase 1 (after approval)

Phase 1 is defined in `PLAN.md` and `docs/ARCHITECTURE.md`. Suggested
order:

1. Rust workspace skeleton: `crates/sql`, `types`, `catalog`, `plan`,
   `exec` and `asterdb`, with `.cargo/config.toml` set to offline builds and
   the release profile set to `strip = "none"` (see the environment notes in
   `PLAN.md`).
2. Lexer with byte spans, then the recursive-descent parser and the AST,
   with parser error tests.
3. In-memory catalog and tables (rows), plus a CSV loader.
4. Binder with types and three-valued null logic, then the logical plan
   with `EXPLAIN`.
5. Row-at-a-time executor: scan, filter, projection, limit.
6. CLI and REPL.
7. Tests: unit tests, SQL golden tests, and a Python reference evaluator
   for the Phase 1 subset with differential tests.
8. Documentation updates and the phase report.

## Open questions for review

* Phase 1 data input: CSV only, or CSV plus `CREATE TABLE` / `INSERT` for
  test data?
* Phase 1 `DISTINCT`: implement it, or defer it to Phase 5 together with
  hashing?
* Decimal type: include fixed-point decimals in Phase 1/2, or start with
  integers, floats, booleans, strings and dates only?
