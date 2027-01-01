#!/bin/bash
# Builds the examples of the Studio for chips with a Cortex-M, studio/projects/NAME/main.c, and
# the test programs of the models, crates/CRATE/programs/NAME.c. Needs arm-none-eabi-gcc in PATH.
# With names as arguments it builds only those.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
start=$root/engine/crates/arm/programs
wanted=" $* "
# Where the compiler has its own headers: not to be named in the programs.
headers=$(cd "$(arm-none-eabi-gcc -print-file-name=include)" && pwd)
# On Windows the compiler writes them in small letters and with backslashes.
! command -v cygpath > /dev/null || headers=$(cygpath -wl "$headers" | tr A-Z a-z)
compile() { # name, source, output, processor, place and size of the flash, size of the RAM, linker script
    [ "$wanted" = "  " ] || [[ "$wanted" == *" $1 "* ]] || return 0
    mkdir -p "$(dirname "$3")"
    arm-none-eabi-gcc $4 -mthumb -Os -g -Wall -Wextra -ffreestanding -nostdlib -ffile-prefix-map="$root"=. \
        -ffile-prefix-map="$headers"=include \
        -Wl,--defsym=flash_start=$5 -Wl,--defsym=flash_size=$6 -Wl,--defsym=ram_size=$7 -Wl,--build-id=none \
        -T "${8:-$start/link.ld}" "$start/start.c" "$2" -lgcc -o "$3"
    arm-none-eabi-size "$3"
}
build() { # name, then as above from the processor on
    dir=$root/studio/projects/$1
    compile "$1" "$dir/main.c" "$dir/$1.elf" "${@:2}"
}
test_program() { # crate, name, chip, then as above
    dir=$root/engine/crates/$1
    compile "$2-$3" "$dir/programs/$2.c" "$dir/fixtures/$2-$3.elf" "${@:4}"
}
build bluepill -mcpu=cortex-m3 0x08000000 64K 20K
build blackpill "-mcpu=cortex-m4 -mfpu=fpv4-sp-d16 -mfloat-abi=hard" 0x08000000 512K 128K
build xiaolight -mcpu=cortex-m0plus 0 256K 32K
build zero -mcpu=cortex-m0plus 0 256K 32K
cubesat=$root/studio/projects/cubesat
compile cubesat "$cubesat/source/main.c" "$cubesat/obc.elf" -mcpu=cortex-m0plus 0 256K 32K
compile cubesat-first "$cubesat/source/main.c" "$cubesat/obc-first.elf" "-mcpu=cortex-m0plus -DFIRST" 0 256K 32K
compile fc2 "$root/studio/projects/fc2/source/main.c" "$root/studio/projects/fc2/fc2.elf" -mcpu=cortex-m0plus 0 256K 32K
safety=$root/studio/projects/safety
compile safety "$safety/source/main.c" "$safety/safety.elf" -mcpu=cortex-m3 0x08000000 64K 20K
compile safety "$safety/source/main.c" "$safety/safety-b.elf" -mcpu=cortex-m3 0x08000000 64K 20K
compile safety-hang "$safety/source/main.c" "$safety/safety-hang.elf" "-mcpu=cortex-m3 -DHANG" 0x08000000 64K 20K
for name in buses can clock screen usb; do
    test_program stm32 $name f103 -mcpu=cortex-m3 0x08000000 64K 20K
done
for name in serial timers memory screen usb; do
    test_program samd $name d21 -mcpu=cortex-m0plus 0 256K 32K
done
crate=$root/engine/crates/rp2
compile youmouse "$root/studio/projects/youmouse/source/main.c" "$root/studio/projects/youmouse/youmouse.elf" -mcpu=cortex-m0plus 0x10000000 2M 256K \
    "$root/engine/crates/rp2/programs/link.ld"
compile screen-rp2 "$crate/programs/screen.c" "$crate/fixtures/screen.elf" -mcpu=cortex-m0plus 0x10000000 2M 256K \
    "$crate/programs/link.ld"
