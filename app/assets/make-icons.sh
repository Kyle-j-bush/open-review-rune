#!/bin/sh
# Rebuilds the platform icons from icon.svg. Run on macOS after editing the SVG, then commit all four:
#   icon.svg   source (1024 px, Apple's 824 px tile on a transparent margin)
#   icon.icns  macOS app bundle (package.sh copies it into Open Review.app)
#   icon.res   Windows icon resource, linked into open-review.exe by build.rs
#   icon.png   512 px, for Linux desktop entries and the README
# Uses only tools that ship with macOS: sips, iconutil, python3.
set -eu
cd "$(dirname -- "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

src="$tmp/source.png"
sips -s format png icon.svg --out "$src" >/dev/null
png() { sips -z "$1" "$1" "$src" --out "$2" >/dev/null; }

mkdir "$tmp/icon.iconset"
for s in 16 32 128 256 512; do
  png "$s" "$tmp/icon.iconset/icon_${s}x${s}.png"
  png $((s * 2)) "$tmp/icon.iconset/icon_${s}x${s}@2x.png"
done
png 512 "$tmp/icon.png"

for s in 16 24 32 48 64 256; do png "$s" "$tmp/win-$s.png"; done
# A .res file holds one RT_ICON per size (PNG data, Windows Vista and later) and an RT_GROUP_ICON
# (ID 1) that lists them. The MSVC linker accepts it as an input, so no resource compiler is needed.
python3 -I - "$tmp" <<'PY'
import struct, sys, zlib
from pathlib import Path

tmp = Path(sys.argv[1])
for path in sorted(tmp.rglob("*.png")):
    png = path.read_bytes()
    if png[:16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" or png[24:29] != b"\x08\x06\0\0\0":
        sys.exit(f"{path.name}: expected a non-interlaced 8-bit RGBA PNG")
    chunks = []
    offset = 8
    while offset < len(png):
        size, kind = struct.unpack_from(">I4s", png, offset)
        if kind == b"IDAT":
            chunks.append(png[offset + 8:offset + 8 + size])
        offset += size + 12
    # The first pixel has no neighbors, so PNG row filters leave its bytes unchanged.
    if zlib.decompress(b"".join(chunks))[4] != 0:
        sys.exit(f"{path.name}: top-left pixel is not transparent")

def entry(rtype, name, data, flags, lang=0x0409):
    header = struct.pack("<II", len(data), 32) + struct.pack("<HHHH", 0xFFFF, rtype, 0xFFFF, name)
    header += struct.pack("<IHHII", 0, flags, lang, 0, 0)
    return header + data + b"\0" * (-len(data) % 4)
res = entry(0, 0, b"", 0, lang=0)  # every .res file starts with this empty entry
group = struct.pack("<HHH", 0, 1, 6)
for i, s in enumerate((16, 24, 32, 48, 64, 256), start=1):
    data = (tmp / f"win-{s}.png").read_bytes()
    res += entry(3, i, data, 0x1010)  # RT_ICON
    group += struct.pack("<BBBBHHIH", s % 256, s % 256, 0, 0, 1, 32, len(data), i)
res += entry(14, 1, group, 0x1030)  # RT_GROUP_ICON
(tmp / "icon.res").write_bytes(res)
PY
iconutil -c icns -o "$tmp/icon.icns" "$tmp/icon.iconset"
mv "$tmp/icon.icns" "$tmp/icon.res" "$tmp/icon.png" .
ls -l icon.icns icon.res icon.png
