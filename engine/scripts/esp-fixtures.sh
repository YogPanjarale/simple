#!/bin/bash
# Builds the programs in crates/esp/fixtures from unmodified examples of ESP-IDF 5.2.3, and the
# adjacent coremark, which needs the sources of EEMBC's CoreMark beside its main.c.
# Needs ESP-IDF in IDF_PATH, and idf.py and esptool in PATH. usage: esp-fixtures.sh c3|c6 [name...]
set -e
here=$(cd "$(dirname "$0")/../crates/esp/fixtures" && pwd)
chip=$1; shift
work=${ESP_WORK:-/tmp/esp-fixtures}

# name | project | settings on top of its defaults
list='
hello|get-started/hello_world|
gpio|peripherals/gpio/generic_gpio|
uart|peripherals/uart/uart_echo|CONFIG_EXAMPLE_UART_PORT_NUM=1 CONFIG_EXAMPLE_UART_RXD=5 CONFIG_EXAMPLE_UART_TXD=4
gptimer|peripherals/timer_group/gptimer|
nvs|storage/nvs_rw_value|
stats|system/freertos/real_time_stats|
deepsleep|system/deep_sleep|
lightsleep|system/light_sleep|
wdt|system/task_watchdog|
coremark|@coremark|CONFIG_COMPILER_OPTIMIZATION_PERF=y CONFIG_ESP_MAIN_TASK_STACK_SIZE=8192 CONFIG_ESP_TASK_WDT_EN=n
'
echo "$list" | while IFS='|' read -r name project set; do
    [ -z "$name" ] && continue
    if [ $# -gt 0 ] && [[ " $* " != *" $name "* ]]; then continue; fi
    case $project in
        @*) dir=$here/${project#@} ;;
        *) dir=$IDF_PATH/examples/$project ;;
    esac
    build=$work/$name-$chip
    mkdir -p "$build"
    rm -f "$build/sdkconfig"
    {
        for file in "$dir/sdkconfig.defaults" "$dir/sdkconfig.defaults.esp32$chip"; do
            [ ! -f "$file" ] || cat "$file"
        done
        # No paths of the build machine in the image.
        printf '%s\n' $set CONFIG_APP_REPRODUCIBLE_BUILD=y
    } > "$build/defaults"
    idf.py -C "$dir" -B "$build" -DIDF_TARGET=esp32$chip -DSDKCONFIG="$build/sdkconfig" \
        -DSDKCONFIG_DEFAULTS="$build/defaults" build > "$build/build.log" 2>&1 < /dev/null
    (cd "$build" && python -m esptool --chip esp32$chip merge_bin -o merged.bin @flash_args > /dev/null)
    cp "$build/merged.bin" "$here/$name-$chip.bin"
done
