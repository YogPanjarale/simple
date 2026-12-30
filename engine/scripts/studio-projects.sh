#!/bin/bash
# Builds the programs of the Studio's own examples, studio/projects/NAME/main.c.
# Needs ESP-IDF 5.2.3 in IDF_PATH, and idf.py and esptool in PATH. usage: studio-projects.sh [name...]
set -e
projects=$(cd "$(dirname "$0")/../../studio/projects" && pwd)
work=${ESP_WORK:-/tmp/studio-projects}
[ $# -gt 0 ] || set -- lock parking climate dial colour tilt remote scale theremin canbus
for name; do
    chip=esp32c3
    case $name in lock | scale) chip=esp32s3 ;; esac
    dir=$work/$name
    mkdir -p "$dir/main"
    cp "$projects/$name/main.c" "$dir/main/"
    echo 'idf_component_register(SRCS main.c REQUIRES driver esp_timer)' > "$dir/main/CMakeLists.txt"
    printf '%s\n' 'cmake_minimum_required(VERSION 3.16)' 'include($ENV{IDF_PATH}/tools/cmake/project.cmake)' \
        "project($name)" > "$dir/CMakeLists.txt"
    # No paths of the build machine in the image, and a small one.
    printf '%s\n' CONFIG_APP_REPRODUCIBLE_BUILD=y CONFIG_COMPILER_OPTIMIZATION_SIZE=y > "$dir/sdkconfig.defaults"
    rm -f "$dir/sdkconfig"
    idf.py -C "$dir" -B "$dir/build" -DIDF_TARGET=$chip build > "$dir/build.log" 2>&1 < /dev/null || { grep -E 'error|Error' "$dir/build.log" | head -20; exit 1; }
    (cd "$dir/build" && python -m esptool --chip $chip merge_bin -o merged.bin @flash_args > /dev/null)
    cp "$dir/build/merged.bin" "$projects/$name/$name.bin"
    chmod 644 "$projects/$name/$name.bin"
    ls -l "$projects/$name/$name.bin"
done
