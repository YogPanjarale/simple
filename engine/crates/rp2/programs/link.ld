/* A program for the flash of an RP2040: 256 bytes of second stage, then the program. */
MEMORY {
    flash (rx) : ORIGIN = 0x10000000, LENGTH = 2M
    ram (rwx) : ORIGIN = 0x20000000, LENGTH = 256K
}
SECTIONS {
    .boot2 : { KEEP(*(.boot2)) } > flash
    .text : { KEEP(*(.vectors)) *(.text*) *(.rodata*) . = ALIGN(4); } > flash
    data_from = LOADADDR(.data);
    .data : { data_start = .; *(.data*) . = ALIGN(4); data_end = .; } > ram AT > flash
    .bss : { bss_start = .; *(.bss*) *(COMMON) . = ALIGN(4); bss_end = .; } > ram
    stack_top = ORIGIN(ram) + LENGTH(ram);
}
