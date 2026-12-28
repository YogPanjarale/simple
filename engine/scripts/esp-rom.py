#!/usr/bin/env python3
"""Flat mask ROM images for crates/esp, from Espressif's published ROM ELF files
(github.com/espressif/esp-rom-elfs, Apache-2.0).

  esp-rom.py [rom directory] [QEMU's esp32c3-rom.bin or esp32-v3-rom.bin to compare with]

The ELF files hold the initial values of RAM variables at their run address
only. In the real ROM they sit behind the code, where the start-up code copies
them from; its own copy table says where.
"""
import os
import struct
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = f"{HERE}/../crates/esp/src/rom"
# name, ELF file, size, copy table: first and last address, bytes per entry
CHIPS = [
    ("c3", "esp32c3_rev3_rom.elf", 0x60000, 0x40059200, 0x40059400, 16),
    ("s3", "esp32s3_rev0_rom.elf", 0x60000, 0x40057354, 0x400575C4, 16),
    ("c6", "esp32c6_rev0_rom.elf", 0x50000, 0x40041EA8, 0x40042064, 12),
    # Silicon revisions 0 and 1, and revision 3.
    ("esp32-rev0", "esp32_rev0_rom.elf", 0x70000, 0x4000D4F8, 0x4000D5C8, 16),
    ("esp32-rev3", "esp32_rev300_rom.elf", 0x70000, 0x4000D4F8, 0x4000D5C8, 16),
]


def sections(d):
    at, = struct.unpack_from("<I", d, 32)
    n, names = struct.unpack_from("<HH", d, 48)
    s = [struct.unpack_from("<10I", d, at + 40 * i) for i in range(n)]
    text = lambda t, o: d[s[t][4] + o:d.index(b"\0", s[t][4] + o)].decode()
    return s, lambda x: text(names, x[0]), text


def main():
    src = sys.argv[1] if len(sys.argv) > 1 else "/opt/esp/roms"
    os.makedirs(OUT, exist_ok=True)
    for chip, name, size, first, last, step in CHIPS:
        d = open(f"{src}/{name}", "rb").read()
        secs, title, text = sections(d)
        rom = bytearray(size)
        data = {}
        for s in secs:
            _, kind, flags, addr, off, n = s[:6]
            if kind != 1 or not flags & 2 and not title(s).startswith((".data", ".rodata", ".bss")) or not n:
                continue
            body = d[off:off + n]
            if chip in ("c3", "s3") and 0x3FF00000 <= addr < 0x3FF20000:
                addr += 0x40040000 - 0x3FF00000  # constants, seen on the data bus
            if chip.startswith("esp32") and 0x3FF90000 <= addr < 0x3FFA0000:
                addr += 0x40060000 - 0x3FF90000
            if 0x40000000 <= addr < 0x40000000 + size:
                rom[addr - 0x40000000:addr - 0x40000000 + n] = body
            else:
                data.update((addr + i, b) for i, b in enumerate(body))
        for a in range(first, last, step):
            start, end, lma = struct.unpack_from("<3I", rom, a - 0x40000000)
            for i in range(end - start):
                rom[lma - 0x40000000 + i] = data[start + i]
        if chip == "c3":
            # The Bluetooth variables have their own copy routine.
            for i in range(12):
                rom[0x5966C + i] = data[0x3FCDF09C + i]
        if chip == "s3":
            # From the address that r_unloaded_area_init finds at 0x40057350.
            for i in range(12):
                rom[0x57D28 + i] = data[0x3FCEF174 + i]
        if chip.startswith("esp32"):
            for i in range(0x3FFAFF10 - 0x3FFAE6E0):
                rom[0xD890 + i] = data[0x3FFAE6E0 + i]
        open(f"{OUT}/{chip}.bin", "wb").write(rom)
        syms = {}
        for s in secs:
            if s[1] == 2:
                for i in range(0, s[5], 16):
                    n, v, _, info, _, shn = struct.unpack_from("<IIIBBH", d, s[4] + i)
                    if shn and info & 15 in (0, 2) and 0x40000000 <= v < 0x40000000 + size:
                        t = text(s[6], n)
                        if t and t[0] not in "$." and not t.startswith("__call_"):
                            syms.setdefault(v, t)
        with open(f"{OUT}/{chip}.sym", "w") as f:
            f.writelines(f"{a:x} {n}\n" for a, n in sorted(syms.items()))
        print(chip, len(rom), "bytes,", len(syms), "symbols")
        if len(sys.argv) > 2 and chip == ("esp32-rev3" if "esp32-v3" in sys.argv[2] else "c3"):
            other = open(sys.argv[2], "rb").read()
            diff = [i for i in range(min(len(other), size)) if other[i] != rom[i]]
            print("bytes that differ from the QEMU image:", len(diff), [hex(i) for i in diff[:8]])


main()
