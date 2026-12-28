#!/usr/bin/env python3
"""Writes the RP2040's register tables from the vendor's description of the chip.

  python3 scripts/rp2040-registers.py PICO-SDK/src/rp2040/hardware_regs/RP2040.svd

The result, crates/rp2/src/registers.rs, is never edited by hand.
"""
import sys
import xml.etree.ElementTree as ElementTree
from pathlib import Path

# The processor crate has its own registers, and the USB memory is memory.
SKIPPED = {"PPB", "USB_DPRAM", "SPARE_IRQ"}
# RESETS calls these blocks by another name.
RESET_NAMES = {"USB": "USBCTRL"}


def number(text):
    return int(text, 0)


def masks(register):
    """The bits software can read, write, and clear by writing a one."""
    read = write = clear = 0
    for field in register.iter("field"):
        high, low = map(int, field.findtext("bitRange").strip("[]").split(":"))
        bits = (1 << high + 1) - (1 << low)
        access = field.findtext("access")
        if access != "write-only":
            read |= bits
        if field.findtext("modifiedWriteValues") == "oneToClear":
            clear |= bits
        elif access != "read-only":
            write |= bits
    return read, write, clear


def main():
    device = ElementTree.parse(sys.argv[1]).getroot()
    peripherals = {p.findtext("name"): p for p in device.find("peripherals")}
    reset_register = next(r for r in peripherals["RESETS"].iter("register") if r.findtext("name") == "RESET")
    reset_bits = {
        f.findtext("name").upper(): int(f.findtext("bitRange").strip("[]").split(":")[1])
        for f in reset_register.iter("field")
    }
    out = [
        "//! Written by scripts/rp2040-registers.py from RP2040.svd, Copyright (c) 2024 Raspberry Pi Ltd.,",
        "//! SPDX-License-Identifier: BSD-3-Clause. Do not edit.",
        "",
        "use crate::block::{block, Block, Register};",
        "",
    ]
    blocks = []
    interrupts = {}
    for name, peripheral in sorted(peripherals.items(), key=lambda item: number(item[1].findtext("baseAddress"))):
        for interrupt in peripheral.iter("interrupt"):
            interrupts[int(interrupt.findtext("value"))] = interrupt.findtext("name")
        if name in SKIPPED:
            continue
        parent = peripheral.get("derivedFrom")
        bit = reset_bits.get(RESET_NAMES.get(name, name))
        module = (parent or name).lower()
        blocks.append((name, number(peripheral.findtext("baseAddress")), bit, module))
        if parent:
            continue
        out.append(f"block! {{ {module}")
        for register in sorted(peripheral.iter("register"), key=lambda r: number(r.findtext("addressOffset"))):
            read, write, clear = masks(register)
            out.append(
                f"    {number(register.findtext('addressOffset')):#05x} {register.findtext('name')}"
                f" {number(register.findtext('resetValue') or '0'):#x} {read:#x} {write:#x} {clear:#x};"
            )
        out += ["}", ""]
    out.append("/// Every block, by address.")
    out.append(f"pub static BLOCKS: [Block; {len(blocks)}] = [")
    for name, base, bit, module in blocks:
        held = "None" if bit is None else f"Some({bit})"
        out.append(f'    Block {{ name: "{name}", base: {base:#x}, reset: {held}, registers: {module}::REGISTERS }},')
    out += ["];", "", "/// Places of the blocks in `BLOCKS`.", "pub mod id {"]
    out += [f"    pub const {name}: usize = {i};" for i, (name, *_) in enumerate(blocks)]
    out += ["}", "", "/// Interrupt lines of the processors.", "pub mod irq {"]
    out += [f"    pub const {name}: u32 = {n};" for n, name in sorted(interrupts.items()) if n < 26]
    out += ["}", ""]
    target = Path(__file__).parent.parent / "crates/rp2/src/registers.rs"
    target.write_text("\n".join(out), encoding="utf-8", newline="\n")
    print(f"wrote {len(blocks)} blocks")


main()
