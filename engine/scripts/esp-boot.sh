#!/bin/bash
# Second-stage bootloaders that `Esp` puts in front of a bare application,
# taken from ESP-IDF's hello_world with default settings.
# Needs ESP-IDF 5.2.3 in IDF_PATH and idf.py in PATH. usage: esp-boot.sh [build dir]
set -e
here=$(cd "$(dirname "$0")/.." && pwd)
work=${1:-/tmp/esp-boot}
idf=${IDF_PATH:-/opt/esp/idf}
for chip in c3 c6 s3 esp32; do
    target=esp32${chip#esp32}
    mkdir -p "$work/$chip"
    # No paths of the build machine in the image.
    echo CONFIG_APP_REPRODUCIBLE_BUILD=y > "$work/$chip/defaults"
    idf.py -C "$idf/examples/get-started/hello_world" -B "$work/$chip" \
        -DIDF_TARGET=$target -DSDKCONFIG="$work/$chip/sdkconfig" \
        -DSDKCONFIG_DEFAULTS="$work/$chip/defaults" build > "$work-$chip.log"
    cp "$work/$chip/bootloader/bootloader.bin" "$here/crates/esp/src/rom/boot-$chip.bin"
done
