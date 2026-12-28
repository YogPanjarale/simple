# Where these files come from

- `coremark-*.elf`: CoreMark of https://github.com/eembc/coremark, built with GCC 13.2.0 `-O3`
  for 400 iterations, with register windows. Copyright EEMBC, Apache License 2.0 with the CoreMark
  terms of use. They came here as finished binaries; the revision of the sources is not recorded.
- `objdump-*.txt`: random words of our own and what `xtensa-esp32-elf-objdump` and
  `xtensa-esp32s3-elf-objdump` of Espressif's toolchain print for them.
