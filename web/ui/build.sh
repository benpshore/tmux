#!/bin/sh
set -eu
cd "$(dirname "$0")"
out=../static/ui
sep=$(printf '\037')
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$HOME=/home/user${sep}--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo${sep}--remap-path-prefix=$(pwd -P)=/ui"
cargo build --locked --release --target wasm32-unknown-unknown --target-dir target
mkdir -p "$out"
wasm-bindgen --target web --no-typescript --remove-name-section \
    --out-dir "$out" target/wasm32-unknown-unknown/release/tmux_ui.wasm
gzip -n -9 -c "$out/tmux_ui_bg.wasm" > "$out/tmux_ui_bg.wasm.gz"
printf '%s\n' 'import init from "./tmux_ui.js"; init();' > "$out/start.js"
