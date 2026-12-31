#!/usr/bin/env bash
# Example invocations of the fast battle simulator (Route C) and hybrid funnel server (C+D).
# Usage:
#   ./run.sh bench <spec.json> [fps] [cpu]
#   ./run.sh serve <input.jsonl> <output.jsonl> [threads] [cpus_csv]
#   ./run.sh stream <input.jsonl> [threads] [cpus_csv]      # streaming JSONL: file or "-" for stdin
#   ./run.sh funnel <spec.json> <budget_sec> [exact|funnel] [cpus_csv]
#   ./run.sh interactive [threads] [cpus_csv]               # persistent JSONL server on stdin/stdout
#   export FB_PRESET=rank                                   # optional: use within-group ranking preset (slower, better fine placement ranking)
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
export FAST_DATA="${FAST_DATA:-$ROOT/data/fast_data.json}"
export TFT_DATA="${TFT_DATA:-/opt/jcc-sim/data}"
export LD_PRELOAD="${LD_PRELOAD:-/usr/lib/x86_64-linux-gnu/libjemalloc.so.2}"
if [[ "${FB_PRESET:-}" == "rank" ]]; then
  export FB_PARAMS="${FB_PARAMS:-{\"FB_TGT_MODE\":3,\"FB_MECH_ITEM\":1,\"FB_MECH_MANA\":4}}"
fi

MODE="${1:-bench}"
case "$MODE" in
  bench)
    SPEC="${2:?spec.json required}"
    FPS="${3:-20}"
    CPU="${CPU:-0}"
    exec taskset -c "$CPU" "$ROOT/bin/sim_fast_cli" bench "$SPEC" 3000 1 "$FPS" "$CPU"
    ;;
  serve)
    IN="${2:?input.jsonl required}"
    OUT="${3:?output.jsonl required}"
    THREADS="${4:-8}"
    CPUS="${5:-${CPUS:-0-15}}"
    exec taskset -c "$CPUS" "$ROOT/bin/sim_fast_cli" serve "$IN" "$OUT" "$THREADS" "$CPUS"
    ;;
  stream)
    IN="${2:-}"
    THREADS="${3:-8}"
    CPUS="${4:-${CPUS:-0-15}}"
    exec taskset -c "$CPUS" "$ROOT/bin/sim_fast_cli" serve "$IN" "-" "$THREADS" "$CPUS"
    ;;
  funnel)
    SPEC="${2:?spec.json required}"
    BUDGET="${3:-1}"
    ALGO="${4:-funnel}"   # exact | funnel
    CPUS="${5:-${CPUS:-0-15}}"
    mkdir -p "$ROOT/results"
    OUT="$ROOT/results/run_funnel_${ALGO}_$(date +%s).jsonl"
    exec taskset -c "$CPUS" "$ROOT/bin/hybrid" funnel_bench "$SPEC" "$BUDGET" 8 "$ALGO" 8 "$CPUS" 32 "$OUT" 1
    ;;
  interactive)
    THREADS="${2:-8}"
    CPUS="${3:-${CPUS:-0-15}}"
    exec taskset -c "$CPUS" "$ROOT/bin/hybrid" serve "$THREADS" "$CPUS"
    ;;
  *)
    echo "unknown mode: $MODE (expected bench|serve|stream|funnel|interactive)" >&2
    exit 2
    ;;
esac
