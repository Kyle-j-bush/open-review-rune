#!/bin/sh
# Builds and opens Open Review, the standalone diff reviewer for OpenCode.
#   sh review.sh                 open it (finds your running OpenCode on its own)
#   sh review.sh --scene demo    open made-up data (also: range, offline)
#   sh review.sh --release       build optimized first (slower build, faster app)
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
if [ -x "$root/.build/cargo/bin/cargo" ]; then
  export CARGO_HOME="$root/.build/cargo" RUSTUP_HOME="$root/.build/rustup"
  export PATH="$CARGO_HOME/bin:$PATH"
fi
command -v cargo >/dev/null || { echo "Install Rust using https://rustup.rs and try again." >&2; exit 1; }

profile=dev
if [ "${1:-}" = --release ]; then
  profile=release
  shift
fi
# Run from app/ so rustup uses the toolchain pinned in app/rust-toolchain.toml.
cd "$root/app"
exec cargo run --locked --profile "$profile" -- "$@"
