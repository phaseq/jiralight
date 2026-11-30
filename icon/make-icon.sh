#!/bin/sh
# Regenerates AppIcon.icns (macOS) and JiraLight.ico (Windows) from JiraLight.svg.
set -eu
cd "$(dirname "$0")"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
swiftc -O render.swift -o "$work/render"
set_dir="$work/AppIcon.iconset"
mkdir "$set_dir"
for s in 16 32 128 256 512; do
    "$work/render" JiraLight.svg "$set_dir/icon_${s}x${s}.png" "$s"
    "$work/render" JiraLight.svg "$set_dir/icon_${s}x${s}@2x.png" "$((s * 2))"
done
iconutil -c icns "$set_dir" -o AppIcon.icns
for s in 16 24 32 48 64 256; do
    "$work/render" JiraLight.svg "$work/ico_$s.png" "$s"
done
python3 - "$work" <<'PY'
import struct, sys
work = sys.argv[1]
sizes = [16, 24, 32, 48, 64, 256]
blobs = [open(f"{work}/ico_{s}.png", "rb").read() for s in sizes]
out = struct.pack("<HHH", 0, 1, len(sizes))
offset = 6 + 16 * len(sizes)
for s, b in zip(sizes, blobs):
    out += struct.pack("<BBBBHHII", s % 256, s % 256, 0, 0, 1, 32, len(b), offset)
    offset += len(b)
open("JiraLight.ico", "wb").write(out + b"".join(blobs))
PY
printf 'Wrote AppIcon.icns and JiraLight.ico\n'
