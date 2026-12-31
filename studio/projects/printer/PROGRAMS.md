# Program of the 3D printer mainboard

| File | Built from | Licence of the whole |
|---|---|---|
| `marlin.bin` (flash image from 0x10000000, 358 480 bytes) | Marlin with `source/config.ini` and `source/pins_custom.h` | GPL version 3 or later, `licences/GPL-3.0.txt` |

The RP2040 boot ROM is not part of it and not part of this folder: the example asks for it.

## Build

```
sh source/build.sh
```

PlatformIO, environment `custom` (`config.ini`), with `SOURCE_DATE_EPOCH=1767225600`. The build of
this file used the platform platformio/platform-raspberrypi 1.20.0 and the compiler
toolchain-gccarmnoneeabi 1.90201.191206 (GCC 9.2.1). The script takes the newest platform and
libraries that Marlin's files allow, so a later build may differ.

## What is inside

| Part | Version | Licence, text in `licences/` | Source |
|---|---|---|---|
| Marlin | commit `850e3ebec14691c107f285fc6c5bc8ccc38e13a9` | GPL-3.0-or-later, `GPL-3.0.txt` | https://github.com/MarlinFirmware/Marlin/tree/850e3ebec14691c107f285fc6c5bc8ccc38e13a9 |
| Arduino core for Mbed boards (ArduinoCore-mbed), with its Wire and SPI libraries | 4.6.0 | LGPL-2.1-or-later, `LGPL-2.1.txt` | https://github.com/arduino/ArduinoCore-mbed/releases/tag/4.6.0 |
| Mbed OS, prebuilt in that core (`libmbed.a`), with RTX5 and CMSIS | 6.17.0 | Apache-2.0, `Apache-2.0.txt` | https://github.com/ARMmbed/mbed-os/releases/tag/mbed-os-6.17.0 |
| Raspberry Pi Pico SDK, the parts that Mbed OS holds | version not recorded | BSD 3-clause, `pico-sdk-BSD-3-Clause.txt` | https://github.com/raspberrypi/pico-sdk |
| Servo | 1.3.0 | LGPL-2.1-or-later, `LGPL-2.1.txt` | https://github.com/arduino-libraries/Servo/tree/1.3.0 |
| SoftwareSerialM | commit `fa81f341fde35576139badf5e70ddd85070ce585` | GPL-3.0-or-later and LGPL-2.1-or-later, by the heads of its files | https://github.com/pkElectronics/SoftwareSerialM/tree/fa81f341fde35576139badf5e70ddd85070ce585 |
| TMCStepper | 0.8.11 | MIT, `TMCStepper-MIT.txt` | https://github.com/MarlinFirmware/TMCStepper/archive/v0.8.11.zip |
| U8glib-HAL with fonts of U8glib | 0.5.5 | BSD 2-clause and the fonts' own terms, `U8glib-BSD.txt` | https://github.com/MarlinFirmware/U8glib-HAL |
| newlib (C library of the compiler) | 3.1.0 | BSD and similar, `newlib.txt` | https://sourceware.org/newlib/ |
| libgcc and libstdc++ (of the compiler) | GCC 9.2.1 | GPL-3.0 with the GCC Runtime Library Exception 3.1, `GCC-runtime-exception-3.1.txt` | https://gcc.gnu.org/releases.html |

## Complete source

Marlin at the commit above with the two files in `source/`, and the sources at the links in the
table. `source/build.sh` puts Marlin together and builds it; PlatformIO fetches the libraries,
the core and the compiler by itself.

The licence texts are copies of those that came with the parts, or, for GPL, LGPL and Apache, of
those of a Debian system (`/usr/share/common-licenses`).
