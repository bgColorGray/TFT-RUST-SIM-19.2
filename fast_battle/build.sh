#!/usr/bin/env bash
# Reproducible build script for the fast numeric battle simulator (Route C) and hybrid funnel server (C+D).
# On EPYC shared server: keep CARGO_BUILD_JOBS=8 and taskset to an allowed CPU range.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")" && pwd)"
JOBS="${CARGO_BUILD_JOBS:-8}"
RUSTFLAGS="${RUSTFLAGS:--C target-cpu=native}"

echo "[1/2] Building Route C fast numeric simulator (sim_fast_cli)..."
(cd "$ROOT/sim_fast" && CARGO_BUILD_JOBS="$JOBS" RUSTFLAGS="$RUSTFLAGS" cargo build --release)
mkdir -p "$ROOT/bin"
cp "$ROOT/sim_fast/target/release/sim_fast_cli" "$ROOT/bin/.sim_fast_cli.tmp"
mv -f "$ROOT/bin/.sim_fast_cli.tmp" "$ROOT/bin/sim_fast_cli"

echo "[2/2] Building hybrid funnel server (hybrid, links pristine EngineFight + sim_fast)..."
(cd "$ROOT/hybrid" && CARGO_BUILD_JOBS="$JOBS" RUSTFLAGS="$RUSTFLAGS" cargo build --release --features system-alloc)
cp "$ROOT/hybrid/target/release/hybrid" "$ROOT/bin/.hybrid.tmp"
mv -f "$ROOT/bin/.hybrid.tmp" "$ROOT/bin/hybrid"

echo "Build complete:"
echo "  $ROOT/bin/sim_fast_cli  (Route C pure numeric simulator, no EngineFight dependency)"
echo "  $ROOT/bin/hybrid        (Route C + exact EngineFight hybrid funnel server / climber)"
