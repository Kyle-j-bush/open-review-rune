#!/bin/sh
# Rebuilds the platform icons from icon.svg. Run on macOS after editing the SVG, then commit all four:
#   icon.svg   source (1024 px, Apple's 824 px tile on a transparent margin)
#   icon.icns  macOS app bundle (package.sh copies it into Open Review.app)
#   icon.res   Windows icon resource, linked into open-review.exe by build.rs
#   icon.png   512 px, for Linux desktop entries and the README
# Uses only tools that ship with macOS: qlmanage, sips, iconutil, python3.
set -eu
cd "$(dirname -- "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

qlmanage -t -s 1024 -o "$tmp" icon.svg >/dev/null
src="$tmp/icon.svg.png"
[ -s "$src" ] || { echo "qlmanage could not render icon.svg" >&2; exit 1; }
png() { sips -z "$1" "$1" "$src" --out "$2" >/dev/null; }

mkdir "$tmp/icon.iconset"
for s in 16 32 128 256 512; do
  png "$s" "$tmp/icon.iconset/icon_${s}x${s}.png"
  png $((s * 2)) "$tmp/icon.iconset/icon_${s}x${s}@2x.png"
done
iconutil -c icns -o icon.icns "$tmp/icon.iconset"
png 512 icon.png

for s in 16 24 32 48 64 256; do png "$s" "$tmp/win-$s.png"; done
# A .res file holds one RT_ICON per size (PNG data, Windows Vista and later) and an RT_GROUP_ICON
# (ID 1) that lists them. The MSVC linker accepts it as an input, so no resource compiler is needed.
python3 -I - "$tmp" icon.res <<'PY'
import struct, sys
tmp, out = sys.argv[1], sys.argv[2]
def entry(rtype, name, data, flags, lang=0x0409):
    header = struct.pack("<II", len(data), 32) + struct.pack("<HHHH", 0xFFFF, rtype, 0xFFFF, name)
    header += struct.pack("<IHHII", 0, flags, lang, 0, 0)
    return header + data + b"\0" * (-len(data) % 4)
res = entry(0, 0, b"", 0, lang=0)  # every .res file starts with this empty entry
group = struct.pack("<HHH", 0, 1, 6)
for i, s in enumerate((16, 24, 32, 48, 64, 256), start=1):
    data = open(f"{tmp}/win-{s}.png", "rb").read()
    res += entry(3, i, data, 0x1010)  # RT_ICON
    group += struct.pack("<BBBBHHIH", s % 256, s % 256, 0, 0, 1, 32, len(data), i)
res += entry(14, 1, group, 0x1030)  # RT_GROUP_ICON
open(out, "wb").write(res)
PY
ls -l icon.icns icon.res icon.png
