#!/usr/bin/env bash
# Build from an isolated source snapshot. The original and the search tree are never edited.
set -euo pipefail
cd "$(dirname "$0")"
name=${1:?provide a build name}
src=${SRC:-../engine_orig}
base=$PWD
export RUSTUP_HOME=${RUSTUP_HOME:-/root/.rustup} CARGO_HOME=${CARGO_HOME:-/root/fast_battle/.cargo}
export PATH=/root/.cargo/bin:$PATH CARGO_BUILD_JOBS=8 CARGO_TARGET_DIR="$base/target"
export RUSTFLAGS="-C target-cpu=native ${EXTRA_FLAGS:-}"
mkdir -p bin results
mkdir -p "src/$name"
work="$base/src/$name"
test ! -e "$work/Cargo.toml"
tar -C "$src" -cf - Cargo.toml Cargo.lock LICENSE crates | tar -C "$work" -xf -
install -m644 lossless_bench.rs "$work/crates/tft-engine/examples/lossless_bench.rs"
cd "$work"
if [[ $name != orig ]]; then
    git apply --check "$base/engine.patch"
    git apply "$base/engine.patch"
fi
cargo build --locked --offline --release --features tft-engine/system-alloc --example lossless_bench
install -m755 "$CARGO_TARGET_DIR/release/examples/lossless_bench" "$base/bin/$name"
