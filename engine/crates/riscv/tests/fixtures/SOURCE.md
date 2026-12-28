# Where these files come from

- `rv32*`: the official tests of https://github.com/riscv-software-src/riscv-tests, 96 programs
  for one core in machine mode without virtual memory ("p" environment), linked to 0x8000_0000.
  Copyright The Regents of the University of California, BSD 3-clause licence.
- `coremark-*.elf`: CoreMark of https://github.com/eembc/coremark, built with GCC 13.2.0 `-O3`
  for 400 iterations. Copyright EEMBC, Apache License 2.0 with the CoreMark terms of use.

They came here as finished binaries. The revision of the sources is not recorded.
