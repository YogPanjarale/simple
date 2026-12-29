#!/bin/bash
# Builds the program that the diagram tests run on the memory card: tests/fixtures/sd-c3/main.c.
# Needs ESP-IDF 5.2.3 in IDF_PATH, and idf.py and esptool in PATH. usage: sd-card-c3.sh
set -e
source=$(cd "$(dirname "$0")/../crates/diagram/tests/fixtures/sd-c3" && pwd)
dir=${ESP_WORK:-/tmp/sd-card-c3}
mkdir -p "$dir/main"
cp "$source/main.c" "$dir/main/"
echo 'idf_component_register(SRCS main.c REQUIRES driver fatfs sdmmc)' > "$dir/main/CMakeLists.txt"
printf '%s\n' 'cmake_minimum_required(VERSION 3.16)' 'include($ENV{IDF_PATH}/tools/cmake/project.cmake)' \
    'project(sd-c3)' > "$dir/CMakeLists.txt"
# No paths of the build machine in the image, and a small one. Long file names, on the heap.
printf '%s\n' CONFIG_APP_REPRODUCIBLE_BUILD=y CONFIG_COMPILER_OPTIMIZATION_SIZE=y CONFIG_FATFS_LFN_HEAP=y > "$dir/sdkconfig.defaults"
rm -f "$dir/sdkconfig"
idf.py -C "$dir" -B "$dir/build" -DIDF_TARGET=esp32c3 build > "$dir/build.log" 2>&1 < /dev/null || { grep -E 'error|Error' "$dir/build.log" | head -20; exit 1; }
(cd "$dir/build" && python -m esptool --chip esp32c3 merge_bin -o merged.bin @flash_args > /dev/null)
cp "$dir/build/merged.bin" "$source/sd-c3.bin"
chmod 644 "$source/sd-c3.bin"
ls -l "$source/sd-c3.bin"
