#!/bin/sh
# Builds an optimized Open Review and packs it for this OS into dist/.
#   macOS:   Open Review.app, plus open-review-<version>-macos-<arch>.zip
#   Linux:   open-review-<version>-linux-<arch>.tar.gz
#   Windows: open-review-<version>-windows-<arch>.zip (Git Bash, needs 7z)
# The icons come from app/assets (see make-icons.sh); Windows links its icon into the .exe.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
if [ -x "$root/.build/cargo/bin/cargo" ]; then
  export CARGO_HOME="$root/.build/cargo" RUSTUP_HOME="$root/.build/rustup"
  export PATH="$CARGO_HOME/bin:$PATH"
fi
command -v cargo >/dev/null || { echo "Install Rust using https://rustup.rs and try again." >&2; exit 1; }

# Build from app/ so rustup uses the toolchain pinned in app/rust-toolchain.toml.
(cd "$root/app" && cargo build --locked --release)

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/app/Cargo.toml" | head -n 1)
arch=$(uname -m)
bin="${CARGO_TARGET_DIR:-$root/app/target}/release"
out="$root/dist"
rm -rf "$out"
mkdir -p "$out"

case "$(uname -s)" in
  Darwin)
    app="$out/Open Review.app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$bin/open-review" "$app/Contents/MacOS/Open Review"
    cp "$root/app/assets/icon.icns" "$app/Contents/Resources/Open Review.icns"
    cp "$root/LICENSE" "$root/THIRD_PARTY_NOTICES.txt" "$app/Contents/Resources/"
    cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Open Review</string>
  <key>CFBundleDisplayName</key><string>Open Review</string>
  <key>CFBundleIdentifier</key><string>local.openreview.standalone</string>
  <key>CFBundleExecutable</key><string>Open Review</string>
  <key>CFBundleIconFile</key><string>Open Review</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
</dict>
</plist>
EOF
    # Ad-hoc signature: runs locally; other Macs need right-click → Open (not notarized).
    codesign --force --sign - "$app"
    ditto -c -k --keepParent "$app" "$out/open-review-$version-macos-$arch.zip"
    ;;
  Linux)
    # The icon goes along for desktop entries (~/.local/share/icons, a .desktop file).
    tar -czf "$out/open-review-$version-linux-$arch.tar.gz" \
      -C "$bin" open-review -C "$root/app/assets" icon.png \
      -C "$root" LICENSE THIRD_PARTY_NOTICES.txt
    ;;
  MINGW* | MSYS* | CYGWIN*)
    archive="$out/open-review-$version-windows-$arch.zip"
    (cd "$bin" && 7z a -tzip "$archive" open-review.exe >/dev/null)
    (cd "$root" && 7z a -tzip "$archive" LICENSE THIRD_PARTY_NOTICES.txt >/dev/null)
    ;;
  *)
    echo "Unsupported OS: $(uname -s)" >&2
    exit 1
    ;;
esac
ls -1 "$out"
