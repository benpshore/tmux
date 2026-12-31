#!/bin/sh
set -eu
cd "$(dirname "$0")"
target=wasm32-unknown-unknown
out=../static/gpui

# Avoid embedding local paths in panic locations in the downloadable binary.
sep=$(printf '\037')
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/home/user${sep}--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo${sep}--remap-path-prefix=$(pwd -P)=/transcript"
cargo build --locked --target "$target" --release --target-dir target
mkdir -p "$out"
wasm-bindgen --target web --no-typescript --remove-name-section \
    --out-dir "$out" "target/$target/release/transcript.wasm"
gzip -n -9 -c "$out/transcript_bg.wasm" > "$out/transcript_bg.wasm.gz"
cp index.html fonts/OFL.txt "$out/"
printf '%s\n' 'import init from "./transcript.js";' 'init();' > "$out/boot.js"
