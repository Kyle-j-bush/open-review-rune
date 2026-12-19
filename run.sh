#!/bin/sh
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
source="$root/.build/opencode"
revision=a448ad5c1c124f63b3395a2099a9f19269282247

if [ -x "$root/.build/cargo/bin/cargo" ]; then
  export CARGO_HOME="$root/.build/cargo" RUSTUP_HOME="$root/.build/rustup"
  export PATH="$CARGO_HOME/bin:$PATH"
fi
command -v cargo >/dev/null || { echo "Install Rust using https://rustup.rs and try again." >&2; exit 1; }

if [ ! -d "$source/.git" ]; then
  mkdir -p "$root/.build"
  git clone --depth 1 --branch v2.6.4 https://github.com/anomalyco/opencode.git "$source"
fi
if [ "$(git -C "$source" rev-parse HEAD)" != "$revision" ]; then
  echo "Expected OpenCode v2.6.4 in $source." >&2
  exit 1
fi
if ! git -C "$source" apply --reverse --check "$root/native/opencode.patch" 2>/dev/null; then
  git -C "$source" apply "$root/native/opencode.patch"
fi
module="$source/packages/desktop/apps/desktop/src/surfaces/review/review_rune.rs"
if ! cmp -s "$root/native/review_rune.rs" "$module"; then
  cp "$root/native/review_rune.rs" "$module"
fi

cd "$source/packages/desktop"
export OPENCODE_RUNE_BUNDLE_I18N=1
build() {
  cargo build --locked --profile dev-fast -p opencode-desktop --no-default-features --features knobs,stories
}
if [ "${1:-}" = --build-only ]; then
  build
  exit
fi
if [ "${1:-}" = --watch ]; then
  shift
  [ "$#" -gt 0 ] || set -- --live
  build
  target/dev-fast/opencode-desktop "$@" &
  app=$!
  trap 'kill "$app" 2>/dev/null' EXIT
  trap 'exit 130' INT TERM HUP
  echo "Watching native/review_rune.rs. Press Ctrl-C to stop."
  while sleep 1; do
    cmp -s "$root/native/review_rune.rs" "$module" && continue
    cp "$root/native/review_rune.rs" "$module"
    echo "Change found, rebuilding..."
    if build; then
      kill "$app" 2>/dev/null && wait "$app" 2>/dev/null || true
      target/dev-fast/opencode-desktop "$@" &
      app=$!
    else
      echo "Build failed. The last working app is still open."
    fi
  done
fi
if [ "$#" -eq 0 ]; then
  set -- --live
fi
exec cargo run --locked --profile dev-fast -p opencode-desktop --no-default-features --features knobs,stories -- "$@"
