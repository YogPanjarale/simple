#!/bin/sh
# Fetch the RP2040's boot ROM (revision B2) from Raspberry Pi. It is not in this
# repo: its floating point code, by Mark Owen, is licensed for use on an RP2040
# only, or under the GPLv2. See THIRD_PARTY.md.
#
#   scripts/rp2040-rom.sh [file you already have]
set -e
out="$(dirname "$0")/../crates/rp2/rom/rp2040-b2.elf"
url=https://github.com/raspberrypi/pico-bootrom-rp2040/releases/download/b2/b2.elf
sum=3a3c4c617d83bc9b910a6fa7bfdffa11ce26ff89370271d861507be821cc49aa
mkdir -p "$(dirname "$out")"
tmp="$out.part"
trap 'rm -f "$tmp"' EXIT
if [ -n "$1" ]; then cp "$1" "$tmp"; else curl -fsSL --retry 3 -o "$tmp" "$url"; fi
if command -v sha256sum >/dev/null; then got=$(sha256sum "$tmp"); else got=$(shasum -a 256 "$tmp"); fi
[ "${got%% *}" = "$sum" ] || { echo "this is not the boot ROM of revision B2: ${got%% *}" >&2; exit 1; }
mv "$tmp" "$out"
echo "wrote crates/rp2/rom/rp2040-b2.elf"
