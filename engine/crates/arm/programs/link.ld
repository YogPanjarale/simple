/* The place and size of the flash and the size of the RAM come from the command line. */
MEMORY {
    flash (rx) : ORIGIN = flash_start, LENGTH = flash_size
    ram (rwx) : ORIGIN = 0x20000000, LENGTH = ram_size
}
SECTIONS {
    .text : { KEEP(*(.vectors)) *(.text*) *(.rodata*) . = ALIGN(4); } > flash
    data_from = LOADADDR(.data);
    .data : { data_start = .; *(.data*) . = ALIGN(4); data_end = .; } > ram AT > flash
    .bss : { bss_start = .; *(.bss*) *(COMMON) . = ALIGN(4); bss_end = .; } > ram
    stack_top = ORIGIN(ram) + LENGTH(ram);
}
