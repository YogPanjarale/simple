#!/bin/bash
# Builds the test programs of the ATmega328P model, crates/avr/programs/NAME.c, into
# crates/avr/fixtures. Needs avr-gcc in PATH. With names as arguments it builds only those.
set -e
cd "$(dirname "$0")/.."
wanted=" $* "
for source in crates/avr/programs/*.c; do
    name=$(basename "$source" .c)
    [ "$wanted" = "  " ] || [[ "$wanted" == *" $name "* ]] || continue
    elf=crates/avr/fixtures/$name.elf
    avr-gcc -mmcu=atmega328p -Os -Wall -Wextra -ffunction-sections -Wl,--gc-sections "$source" -o "$elf"
    # No debug information, so that no path of this machine is in it.
    avr-strip --strip-debug "$elf"
    avr-size "$elf"
done
