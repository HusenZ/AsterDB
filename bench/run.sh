#!/usr/bin/env bash
# Runs the Phase 1 benchmark and records the results.
#
#   bench/run.sh [ROWS...]        default: 1000 100000 1000000
#
# Writes bench/out/phase1-<timestamp>.md with the environment, the
# per-query timings (median of several runs, from asterdb-bench) and the
# peak resident memory of each benchmark process.
set -euo pipefail
cd "$(dirname "$0")/.."

ROWS=("$@")
if [ ${#ROWS[@]} -eq 0 ]; then ROWS=(1000 100000 1000000); fi

cargo build --release -q -p asterdb-bench
BIN=target/release/asterdb-bench
mkdir -p bench/out
OUT="bench/out/phase1-$(date +%Y%m%d-%H%M%S).md"

{
  echo "# AsterDB Phase 1 benchmark"
  echo
  echo "- Date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "- Commit: $(git rev-parse --short HEAD 2>/dev/null || echo unknown)$(git diff --quiet 2>/dev/null || echo ' (modified)')"
  if [ "$(uname)" = "Darwin" ]; then
    echo "- CPU: $(sysctl -n machdep.cpu.brand_string), $(sysctl -n hw.ncpu) cores"
    echo "- Memory: $(( $(sysctl -n hw.memsize) / 1073741824 )) GiB"
    echo "- OS: macOS $(sw_vers -productVersion) ($(uname -m))"
  else
    echo "- CPU: $(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | xargs), $(nproc) cores"
    echo "- Memory: $(( $(grep MemTotal /proc/meminfo | awk '{print $2}') / 1048576 )) GiB"
    echo "- OS: $(uname -sr) ($(uname -m))"
  fi
  echo "- Rust: $(rustc --version)"
  echo "- Build: release profile (opt-level 3), single thread"
  echo
} > "$OUT"

echo "## Peak memory per process" >> "$OUT"
echo >> "$OUT"
echo "| Rows | Peak RSS |" >> "$OUT"
echo "|---:|---:|" >> "$OUT"
for n in "${ROWS[@]}"; do
  if [ "$(uname)" = "Darwin" ]; then
    rss=$( { /usr/bin/time -l "$BIN" --rows "$n" --reps 1 >/dev/null; } 2>&1 | awk '/maximum resident set size/ {print $1}')
    echo "| $n | $(awk -v b="$rss" 'BEGIN {printf "%.1f MiB", b/1048576}') |" >> "$OUT"
  else
    rss=$( { /usr/bin/time -v "$BIN" --rows "$n" --reps 1 >/dev/null; } 2>&1 | awk -F: '/Maximum resident set size/ {gsub(/ /,"",$2); print $2}')
    echo "| $n | $(awk -v k="$rss" 'BEGIN {printf "%.1f MiB", k/1024}') |" >> "$OUT"
  fi
done
echo >> "$OUT"
echo "## Timings" >> "$OUT"
echo >> "$OUT"
"$BIN" --rows "$(IFS=,; echo "${ROWS[*]}")" >> "$OUT"

echo "wrote $OUT"
cat "$OUT"
