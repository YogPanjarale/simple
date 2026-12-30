#!/bin/bash
# Builds the STM32 examples of the Studio, studio/projects/NAME/main.c, and the test programs of
# the model, crates/stm32/programs/NAME.c. Needs arm-none-eabi-gcc in PATH.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
start=$root/engine/crates/stm32/programs
compile() { # source, output, processor, flash, RAM
    arm-none-eabi-gcc $3 -mthumb -Os -g -Wall -Wextra -ffreestanding -nostdlib -ffile-prefix-map="$root"=. \
        -Wl,--defsym=flash_size=$4 -Wl,--defsym=ram_size=$5 -Wl,--build-id=none -T "$start/link.ld" \
        "$start/start.c" "$1" -lgcc -o "$2"
    arm-none-eabi-size "$2"
}
build() { # name, processor, flash, RAM
    dir=$root/studio/projects/$1
    compile "$dir/main.c" "$dir/$1.elf" "$2" "$3" "$4"
}
build bluepill -mcpu=cortex-m3 64K 20K
build blackpill "-mcpu=cortex-m4 -mfpu=fpv4-sp-d16 -mfloat-abi=hard" 512K 128K
mkdir -p "$start/../fixtures"
for name in buses clock; do
    compile "$start/$name.c" "$start/../fixtures/$name-f103.elf" -mcpu=cortex-m3 64K 20K
done
