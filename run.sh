#!/usr/bin/env bash
# Checks + end-to-end example. Needs Rust (rustup.rs), a C compiler and network for crates.
set -euo pipefail
cargo fmt
cargo clippy --all-targets
cargo test
cargo run --release -- generate --config examples/config.json -o output --db workforce.db --replace --export both
cargo run --release -- validate --file output/roster_2026_12.json
