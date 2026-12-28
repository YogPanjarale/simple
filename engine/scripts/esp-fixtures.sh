#!/bin/bash
# Builds the programs in crates/esp/fixtures from unmodified examples of ESP-IDF 5.2.3, and the
# adjacent panic, spi and coremark; the last needs EEMBC's sources in the folder COREMARK.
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
i2c|peripherals/i2c/i2c_simple|CONFIG_I2C_MASTER_SCL=6 CONFIG_I2C_MASTER_SDA=7
twai|peripherals/twai/twai_self_test|
ledc|peripherals/ledc/ledc_basic|
fade|peripherals/ledc/ledc_fade|
rmt|peripherals/rmt/led_strip|
adc|peripherals/adc/oneshot_read|
adcdma|peripherals/adc/continuous_read|
nvs|storage/nvs_rw_value|
stats|system/freertos/real_time_stats|
deepsleep|system/deep_sleep|
lightsleep|system/light_sleep|
wdt|system/task_watchdog|
panic|@panic|
spi|@spi|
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
    if [ $name = panic ]; then
        # The debug data names the compiler's headers by their full path: blank out the home
        # directory, with the same length.
        riscv32-esp-elf-objcopy --remove-section=.debug_frame "$build/panic.elf" "$here/panic-$chip.elf"
        python -c 'import sys; p, h = sys.argv[1], sys.argv[2].encode(); d = open(p, "rb").read(); open(p, "wb").write(d.replace(h + b"/", b"/" + b"_" * (len(h) - 1) + b"/"))' "$here/panic-$chip.elf" "$HOME"
        continue
    fi
    (cd "$build" && python -m esptool --chip esp32$chip merge_bin -o merged.bin @flash_args > /dev/null)
    cp "$build/merged.bin" "$here/$name-$chip.bin"
done
