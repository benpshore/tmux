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
