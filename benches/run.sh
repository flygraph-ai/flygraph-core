#!/bin/bash
# Reference baseline: N independent runs pinned to one core, then the cross-run summary.
#   ./run.sh [RUNS=3] [CORE=<last cpu>]
# Env: FGBENCH_SCHEMA (default ../src/schema.sql), FGBENCH_OUT (../tests/results), FGBENCH_DATA (target/bench-data;
# must be on the disk you want the wal_* configurations measured on), FGBENCH_ARGS (extra args for every run).
set -euo pipefail
cd "$(dirname "$0")"
RUNS=${1:-3}
CORE=${2:-$(( $(nproc) - 1 ))}
OUT=${FGBENCH_OUT:-../tests/results}
DATA=${FGBENCH_DATA:-target/bench-data}
SCHEMA=${FGBENCH_SCHEMA:-../src/schema.sql}
cargo build --release --locked --offline 2>/dev/null || cargo build --release
mkdir -p "$OUT"
rm -f "$OUT"/latency.csv "$OUT"/decomposition.csv "$OUT"/environment.csv "$OUT"/summary.csv "$OUT"/guard_cost.csv "$OUT"/storage.csv
for r in $(seq 1 "$RUNS"); do
  taskset -c "$CORE" ./target/release/fgbench --run "$r" --schema "$SCHEMA" --out-dir "$OUT" --data-dir "$DATA" ${FGBENCH_ARGS:-} > /dev/null
done
./target/release/fgbench --summarize --out-dir "$OUT"
