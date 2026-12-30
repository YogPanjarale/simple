#!/bin/bash
# Builds the programs in crates/esp/fixtures from unmodified examples of ESP-IDF 5.2.3, and the
# adjacent panic, spi and coremark; the last needs EEMBC's sources in the folder COREMARK.
# Needs ESP-IDF in IDF_PATH, and idf.py and esptool in PATH. usage: esp-fixtures.sh c3|c6|s3|esp32 [name...]
set -e
here=$(cd "$(dirname "$0")/../crates/esp/fixtures" && pwd)
chip=$1; shift
target=esp32${chip#esp32}
work=${ESP_WORK:-/tmp/esp-fixtures}

# name | project | settings on top of its defaults
list='
hello|get-started/hello_world|
gpio|peripherals/gpio/generic_gpio|
uart|peripherals/uart/uart_echo|CONFIG_EXAMPLE_UART_PORT_NUM=1 CONFIG_EXAMPLE_UART_RXD=5 CONFIG_EXAMPLE_UART_TXD=4
gptimer|peripherals/timer_group/gptimer|
i2c|peripherals/i2c/i2c_simple|CONFIG_I2C_MASTER_SCL=6 CONFIG_I2C_MASTER_SDA=7
twai|peripherals/twai/twai_self_test|
pcnt|peripherals/pcnt/rotary_encoder|
ledc|peripherals/ledc/ledc_basic|
fade|peripherals/ledc/ledc_fade|
rmt|peripherals/rmt/led_strip|
i2s|peripherals/i2s/i2s_basic/i2s_std|
sine|@sine|
adc|peripherals/adc/oneshot_read|
adcdma|peripherals/adc/continuous_read|
nvs|storage/nvs_rw_value|
stats|system/freertos/real_time_stats|
usbhello|get-started/hello_world|CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y
usbecho|peripherals/usb_serial_jtag/usb_serial_jtag_echo|
deepsleep|system/deep_sleep|
lightsleep|system/light_sleep|
wdt|system/task_watchdog|
capture|peripherals/mcpwm/mcpwm_capture_hc_sr04|
sync|peripherals/mcpwm/mcpwm_sync|
bldc|peripherals/mcpwm/mcpwm_bldc_hall_control|
dac|peripherals/dac/dac_oneshot|
cosine|peripherals/dac/dac_cosine_wave|
panic|@panic|
spi|@spi|
coremark|@coremark|CONFIG_COMPILER_OPTIMIZATION_PERF=y CONFIG_ESP_MAIN_TASK_STACK_SIZE=8192 CONFIG_ESP_TASK_WDT_EN=n
station|wifi/getting_started/station|CONFIG_COMPILER_OPTIMIZATION_SIZE=y CONFIG_COMPILER_OPTIMIZATION_ASSERTIONS_SILENT=y CONFIG_LWIP_IPV6=n CONFIG_ESP_WIFI_ENABLE_WPA3_SAE=n CONFIG_ESP_WIFI_ENABLE_WPA3_OWE_STA=n CONFIG_ESP_WIFI_ENTERPRISE_SUPPORT=n CONFIG_ESP_WIFI_SOFTAP_SUPPORT=n CONFIG_MBEDTLS_CERTIFICATE_BUNDLE=n CONFIG_ESP_WIFI_SSID="workshop" CONFIG_ESP_WIFI_PASSWORD="blackout"
http|protocols/http_request|CONFIG_COMPILER_OPTIMIZATION_SIZE=y CONFIG_COMPILER_OPTIMIZATION_ASSERTIONS_SILENT=y CONFIG_LWIP_IPV6=n CONFIG_ESP_WIFI_ENABLE_WPA3_SAE=n CONFIG_ESP_WIFI_ENABLE_WPA3_OWE_STA=n CONFIG_ESP_WIFI_ENTERPRISE_SUPPORT=n CONFIG_ESP_WIFI_SOFTAP_SUPPORT=n CONFIG_MBEDTLS_CERTIFICATE_BUNDLE=n CONFIG_EXAMPLE_CONNECT_ETHERNET=n CONFIG_EXAMPLE_WIFI_SSID="workshop" CONFIG_EXAMPLE_WIFI_PASSWORD="blackout" CONFIG_EXAMPLE_CONNECT_IPV6=n
'
echo "$list" | while IFS='|' read -r name project set; do
    [ -z "$name" ] && continue
    if [ $# -gt 0 ] && [[ " $* " != *" $name "* ]]; then continue; fi
    # The classic chip has no USB of its own.
    case $name-$chip in usb*-esp32) continue ;; esac
    # The C3 has no pulse counter.
    [ $name-$chip != pcnt-c3 ] || continue
    # Nor MCPWM; the motor example's pins are those of the S3, and only the classic chip has the
    # DACs.
    case $name-$chip in
        capture-c3 | sync-c3) continue ;;
        bldc-s3 | dac-esp32 | cosine-esp32) ;;
        bldc-* | dac-* | cosine-*) continue ;;
    esac
    case $project in
        @*) dir=$here/${project#@} ;;
        *) dir=$IDF_PATH/examples/$project ;;
    esac
    # The example gets its Wi-Fi connection from a component next to the examples.
    extra=
    [ $name != http ] || extra=$IDF_PATH/examples/common_components/protocol_examples_common
    build=$work/$name-$chip
    mkdir -p "$build"
    rm -f "$build/sdkconfig"
    {
        for file in "$dir/sdkconfig.defaults" "$dir/sdkconfig.defaults.$target"; do
            [ ! -f "$file" ] || cat "$file"
        done
        # No paths of the build machine in the image.
        printf '%s\n' $set CONFIG_APP_REPRODUCIBLE_BUILD=y
    } > "$build/defaults"
    idf.py -C "$dir" -B "$build" -DIDF_TARGET=$target -DSDKCONFIG="$build/sdkconfig" \
        -DSDKCONFIG_DEFAULTS="$build/defaults" ${extra:+-DEXTRA_COMPONENT_DIRS="$extra"} build > "$build/build.log" 2>&1 < /dev/null
    if [ $name = panic ]; then
        # The debug data names the compiler's headers by their full path: blank out the home
        # directory, with the same length.
        riscv32-esp-elf-objcopy --remove-section=.debug_frame "$build/panic.elf" "$here/panic-$chip.elf"
        python -c 'import sys; p, h = sys.argv[1], sys.argv[2].encode(); d = open(p, "rb").read(); open(p, "wb").write(d.replace(h + b"/", b"/" + b"_" * (len(h) - 1) + b"/"))' "$here/panic-$chip.elf" "$HOME"
        continue
    fi
    case $name in
        # Function names only; the code is in the image.
        station | http)
            riscv32-esp-elf-objcopy --strip-debug "$build"/*.elf "$build/names"
            riscv32-esp-elf-objcopy --only-keep-debug "$build/names" "$here/$name-$chip.elf"
            chmod 644 "$here/$name-$chip.elf" ;;
    esac
    (cd "$build" && python -m esptool --chip $target merge_bin -o merged.bin @flash_args > /dev/null)
    cp "$build/merged.bin" "$here/$name-$chip.bin"
done
