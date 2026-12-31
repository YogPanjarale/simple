#!/bin/sh
# Builds musickit.bin (the program as first written) and musickit-fixed.bin (with fixes.diff),
# the programs of this example, as whole-flash images. Needs PlatformIO, git, patch and, the
# first time, a network connection. With the libraries already cloned, LIBRARIES names their folder.
# usage: sh build.sh [work folder]     the programs are left in its folder out/
set -e
NAME=musickit CHIP=esp32 FREQ=40m BOOT=0x1000
HERE=$(cd "$(dirname "$0")" && pwd)
PIO_HOME=${PLATFORMIO_CORE_DIR:-$HOME/.platformio}
PY=$PIO_HOME/penv/bin/python; [ -x "$PY" ] || PY=$PIO_HOME/penv/Scripts/python.exe
PIO=${PIO:-pio}
command -v "$PIO" > /dev/null || { PIO=$PIO_HOME/penv/bin/pio; [ -x "$PIO" ] || PIO=$PIO_HOME/penv/Scripts/pio.exe; }
W=${1:-$HOME/$NAME-build}
mkdir -p "$W/out" "$W/src"
native() { if command -v cygpath > /dev/null; then cygpath -m "$1"; else (cd "$1" && pwd); fi; }
L=${LIBRARIES:-$W/libraries}
mkdir -p "$L"
# owner, repository (and folder), tag
get() { [ -d "$L/$2" ] || git clone -q --depth 1 --branch "$3" "https://github.com/$1/$2" "$L/$2"; }
get adafruit Adafruit_BusIO 1.17.4
get adafruit Adafruit-GFX-Library 2.0.1
get adafruit Adafruit_SSD1306 2.5.18
get adafruit Adafruit_NeoPixel 1.16.0
export LIBRARIES=$(native "$L") SOURCE_DATE_EPOCH=1767225600
cp "$HERE/platformio.ini" "$HERE/paths.py" "$W/"
# name of the program; the sketch is in $W/src
build() {
    PLATFORMIO_SRC_DIR=$(native "$W/src") "$PIO" run -d "$(native "$W")" -e app
    B=$W/.pio/build/app
    "$PY" "$PIO_HOME/packages/tool-esptoolpy/esptool.py" --chip $CHIP merge_bin -o "$(native "$W/out")/$1.bin" \
        --flash_mode dio --flash_freq $FREQ --flash_size 4MB $BOOT "$(native "$B")/bootloader.bin" 0x8000 "$(native "$B")/partitions.bin" \
        0xe000 "$(native "$PIO_HOME/packages/framework-arduinoespressif32/tools/partitions")/boot_app0.bin" 0x10000 "$(native "$B")/firmware.bin"
}
rm -rf "$W/src"; mkdir -p "$W/src"; cp "$HERE/main.cpp" "$W/src/"
build musickit
patch -s "$W/src/main.cpp" "$HERE/fixes.diff"
build musickit-fixed
