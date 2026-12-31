#!/bin/sh
# Builds marlin.bin, the program of this example, from Marlin's sources. Marlin is not changed:
# config.ini and pins_custom.h beside this script are all that is added. Needs git, PlatformIO
# and a network connection.
# usage: sh build.sh [folder for sources and tools]
set -e
COMMIT=850e3ebec14691c107f285fc6c5bc8ccc38e13a9
HERE=$(cd "$(dirname "$0")" && pwd)
D=${1:-$HOME/marlin}
if [ ! -d "$D/.git" ]; then
  git init -q "$D"
  git -C "$D" remote add origin https://github.com/MarlinFirmware/Marlin.git
fi
if [ "$(git -C "$D" rev-parse HEAD 2>/dev/null)" != $COMMIT ]; then
  git -C "$D" fetch -q --depth 1 origin $COMMIT
  git -C "$D" checkout -q -f $COMMIT
fi
cd "$D"
git checkout -q -f .
cp "$HERE/config.ini" Marlin/config.ini
cp "$HERE/pins_custom.h" Marlin/src/pins/pins_custom.h
SOURCE_DATE_EPOCH=1767225600 "${PIO:-pio}" run -e custom
cp .pio/build/custom/firmware.bin "$HERE/../marlin.bin"
