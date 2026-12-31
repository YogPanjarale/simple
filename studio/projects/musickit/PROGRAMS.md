# Programs of the touch music kit

| File | Built from |
|---|---|
| `musickit-fixed.bin` | `source/main.cpp` with `source/fixes.diff` (the knob the right way round) |
| `musickit.bin` | `source/main.cpp` as first written (the variant "Knob reversed") |

Each is an image of the whole flash of an ESP32 (4 MB, DIO): bootloader at 0x1000, partition table at
0x8000, `boot_app0.bin` of the Arduino core at 0xe000, the program at 0x10000. The program is that of
the Touch Music Kit, MIT, `licences/Touch-Music-Kit-MIT.txt`.

## Build

```
sh source/build.sh
```

PlatformIO, `source/platformio.ini`, with `SOURCE_DATE_EPOCH=1767225600`; `source/paths.py` keeps the
folders of the build machine out of the program.

## What is inside

| Part | Version | Licence, text in `licences/` | Source |
|---|---|---|---|
| Arduino core for the ESP32 (arduino-esp32), with its Wire and SPI libraries | 3.2.0 | LGPL-2.1-or-later, `LGPL-2.1.txt` | https://github.com/espressif/arduino-esp32/releases/tag/3.2.0 |
| ESP-IDF, prebuilt for that core, with the second-stage bootloader | release/v5.4, commit `2f7dcd862a` | Apache-2.0, `Apache-2.0.txt` | https://github.com/espressif/esp-idf/commit/2f7dcd862a |
| the build of those libraries (esp32-arduino-lib-builder) | master `bb76cb1` | LGPL-2.1-or-later by its package | https://github.com/espressif/esp32-arduino-lib-builder/commit/bb76cb1 |
| FreeRTOS kernel, the version that ESP-IDF holds | of ESP-IDF 5.4 | MIT, `FreeRTOS-MIT.txt` | https://github.com/espressif/esp-idf/tree/2f7dcd862a/components/freertos |
| Mbed TLS (its crypto library), part of ESP-IDF | of ESP-IDF 5.4 | Apache-2.0 (offered as Apache-2.0 or GPL-2.0-or-later), `Apache-2.0.txt` | https://github.com/espressif/mbedtls |
| ESP Diagnostics, a component of ESP Insights | 1.2.1 | Apache-2.0, `Apache-2.0.txt` | https://github.com/espressif/esp-insights |
| Espressif coexistence library (`libcoexist.a`), closed: binary only | of ESP-IDF 5.4 | Apache-2.0, `Apache-2.0.txt` | https://github.com/espressif/esp-coex-lib |
| Adafruit BusIO | 1.17.4, commit `3b8364267c3ee6e16bad91bc2101aefbd5b5915f` | MIT, `Adafruit_BusIO-MIT.txt` | https://github.com/adafruit/Adafruit_BusIO/tree/3b8364267c3ee6e16bad91bc2101aefbd5b5915f |
| Adafruit GFX Library | 2.0.1, commit `2f0b8dfb1ac8f1d8efefe6eca3d9b04dd8df4cf3` | BSD 2-clause, `Adafruit_GFX-BSD.txt` | https://github.com/adafruit/Adafruit-GFX-Library/tree/2f0b8dfb1ac8f1d8efefe6eca3d9b04dd8df4cf3 |
| Adafruit SSD1306 | 2.5.18, commit `67dee7c809a9b1442362f1ba331cf4105e222526` | BSD 3-clause, `Adafruit_SSD1306-BSD.txt` | https://github.com/adafruit/Adafruit_SSD1306/tree/67dee7c809a9b1442362f1ba331cf4105e222526 |
| Adafruit NeoPixel | 1.16.0, commit `3a8bb927cfe1106f7c66856b18a5fbd7fedffa45` | LGPL-3.0, `LGPL-3.0.txt` with `GPL-3.0.txt` | https://github.com/adafruit/Adafruit_NeoPixel/tree/3a8bb927cfe1106f7c66856b18a5fbd7fedffa45 |
| Xtensa HAL (`libxt_hal.a`), binary with its header | of ESP-IDF 5.4 | MIT, `Xtensa-HAL-MIT.txt` | https://github.com/espressif/esp-idf/tree/2f7dcd862a/components/xtensa |
| newlib (C library of the compiler) | 4.3.0 | BSD and similar, `newlib.txt` | https://github.com/espressif/newlib-esp32 |
| libgcc and libstdc++ (of the compiler) | GCC 14.2.0, xtensa-esp-elf (14.2.0+20241119) | GPL-3.0 with the GCC Runtime Library Exception 3.1, `GPL-3.0.txt` and `GCC-runtime-exception-3.1.txt` | https://github.com/espressif/crosstool-NG/releases/tag/esp-14.2.0_20241119 |

Of Espressif's closed radio libraries only the coexistence library leaves code in the programs, by the
linker maps of these builds; there is no source for it.

## Complete source

`source/` holds the program, the settings and the script that builds it; the links in the table lead
to everything else. PlatformIO fetches the platform (pioarduino/platform-espressif32 54.03.20), the
core, the prebuilt libraries and the compiler by itself. The LGPL libraries can be replaced by
changed ones and the program linked again with the same script.

The licence texts are copies of those that came with the parts, or, for GPL, LGPL and Apache, of
those of a Debian system (`/usr/share/common-licenses`).
