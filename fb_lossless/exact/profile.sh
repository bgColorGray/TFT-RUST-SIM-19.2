#!/usr/bin/env bash
# Run after build.sh orig. Only profraw files from the four timed game processes
# are merged. Build script profiles do not describe combat.
set -euo pipefail
cd "$(dirname "$0")"
export TFT_DATA=${TFT_DATA:-/opt/jcc-sim/data}
mkdir -p pgo/train
EXTRA_FLAGS="-C profile-generate=$PWD/pgo/train" bash build.sh train
for scene in yasuo_vs_jinx ahri_vs_jhin jhin_vs_vayne kayle_vs_jhin; do
    LLVM_PROFILE_FILE="$PWD/pgo/train/${scene}.profraw" SEED_BASE=8022334 \
        LD_PRELOAD=/usr/lib/x86_64-linux-gnu/libjemalloc.so.2 \
        taskset -c 12 bin/train verify "specs/$scene.json" 6 "results/train_$scene.jsonl" reuse
done
"${LLVM_PROFDATA:-llvm-profdata}" merge -o pgo/fights.profdata pgo/train/*_vs_*.profraw
EXTRA_FLAGS="-C profile-use=$PWD/pgo/fights.profdata" bash build.sh exact
