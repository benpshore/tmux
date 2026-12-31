set shell := ["bash", "-eu", "-c"]
set positional-arguments

default:
    @just --list

# Start the workspace and set up SSH logins. Add --auto-start for login checks.
tmux *args:
    @exec cargo run --release --quiet --locked -- "$@"

# Check formatting, lint, and run tests on an isolated tmux socket.
test:
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked

# Build the optional GPUI WebAssembly renderer and Axum server.
web-build:
    ./web/ui/build.sh
    ./web/gpui/build.sh
    cargo build --manifest-path web/Cargo.toml --target-dir web/target --locked --release

# Open the loopback server for an existing session.
web: web-build
    @exec ./web/target/release/tmux-starter-web

# Run the web tests and check both Rust crates.
web-test:
    cargo fmt --manifest-path web/Cargo.toml --check
    cargo fmt --manifest-path web/gpui/Cargo.toml --check
    cargo clippy --locked --manifest-path web/Cargo.toml --all-targets -- -D warnings
    cargo test --locked --manifest-path web/Cargo.toml
    cargo clippy --locked --manifest-path web/gpui/Cargo.toml --target wasm32-unknown-unknown --release -- -D warnings
    cargo fmt --manifest-path web/ui/Cargo.toml --check
    cargo test --locked --manifest-path web/ui/Cargo.toml
    cargo clippy --locked --manifest-path web/ui/Cargo.toml --target wasm32-unknown-unknown --release -- -D warnings
