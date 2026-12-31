#!/usr/bin/env bash
# Server benchmark for the 96-core EPYC. CPU 0-15 belongs to the other engine work.
set -euo pipefail
cd "${ROOT:-/root/sim_hc}"
export TFT_DATA="$PWD/src/data" LD_PRELOAD=/usr/lib/x86_64-linux-gnu/libjemalloc.so.2
export MALLOC_CONF=dirty_decay_ms:5000,muzzy_decay_ms:5000,narenas:64,thp:always
bin=${BIN:-bin/duel_v2}
out=${OUT:-results/duel_v2}
mkdir -p "$out"
scenes=(yasuo_vs_jhin yasuo_vs_jinx jhin_vs_vayne kayle_vs_jhin ahri_vs_vayne)
run_case() {
    local scene=$1 seconds=$2 width=$3 cpus=$4
    local dst="$out/${scene}_${seconds}.json"
    if [[ -s $dst ]]; then echo "Existing $dst, skipping"; return; fi
    echo "Starting $scene $seconds s on $width threads"
    timeout "$((seconds+60))" taskset -c "$cpus" "$bin" search "specs/$scene.json" bilateral_coop "$seconds" "$width" 0 "$dst" "$cpus" >"$dst.log" 2>&1
    test -s "$dst"
    tail -1 "$dst.log"
}
case "${1:-}" in
    serve)
        cpus=$(seq -s, 16 2 190)
        exec taskset -c "$cpus" "${BIN:-bin/duel_policy2}" serve "${2:-specs/yasuo_vs_jhin.json}" 88 "$cpus" ;;
    short)
        for scene in "${scenes[@]}"; do run_case "$scene" 10 88 "$(seq -s, 16 2 190)"; done ;;
    long)
        # Disjoint CCD pairs, CPUs 176-191 left free for independent validation.
        jobs=()
        for i in "${!scenes[@]}"; do
            start=$((16+32*i))
            run_case "${scenes[$i]}" 1000 32 "$(seq -s, "$start" "$((start+31))")" &
            jobs+=("$!")
        done
        rc=0
        for pid in "${jobs[@]}"; do wait "$pid" || rc=1; done
        exit "$rc" ;;
    *) echo 'Usage: bash run_bilateral.sh serve [warmup.json]|short|long' >&2; exit 2 ;;
esac
