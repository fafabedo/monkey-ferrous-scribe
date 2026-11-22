#!/usr/bin/env bash
set -euo pipefail

# Rust crates with native build scripts need a C compiler and linker.
if ! command -v cc &>/dev/null; then
  echo "[install] error: C compiler 'cc' not found. Install the build toolchain (Debian/Ubuntu: sudo apt-get update && sudo apt-get install -y build-essential) and rerun deploy." >&2
  exit 1
fi

# Install Rust toolchain via rustup if not present.
if ! command -v cargo &>/dev/null; then
  echo "[install] Rust not found — installing via rustup..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path
fi

# Source cargo env in case this is a fresh install or a non-login shell.
source "$HOME/.cargo/env" 2>/dev/null || true

echo "[install] rustc $(rustc --version)"
echo "[install] cargo $(cargo --version)"

# Build release binary.
echo "[install] building release..."
cargo build --release

echo "[install] done — binary at target/release/monkey-ferrous-scribe"
