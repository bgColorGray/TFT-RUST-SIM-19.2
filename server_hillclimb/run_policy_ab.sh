#!/usr/bin/env bash
# One controller owns the benchmark CPU set. Each stage can resume completed requests.
set -euo pipefail
cd "${ROOT:-/root/sim_hc}"
export OUT="${OUT:-results/matrix_ab}"
mkdir -p "$OUT"
exec 9>"$OUT/benchmark.lock"
flock -n 9 || exit 1
bench() {
    python3 -u compare_strategies.py "$@" --out "$OUT"
}
date
bench search --budget 10s
date
bench search --budget 10k --cpus "$(seq -s, 64 191)"
date
bench validate --cpus "$(seq -s, 64 191)"
date
echo "PAIRED STUDY COMPLETE"
