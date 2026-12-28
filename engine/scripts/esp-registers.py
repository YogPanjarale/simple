#!/usr/bin/env python3
"""Register facts for crates/esp, taken from the ESP-IDF headers.

Writes
  crates/esp/src/regs/<chip>.txt  every register: offset, reset value, writable
                                  bits, name; grouped by block
  crates/esp/src/regs/mod.rs      constants for the names the crate mentions

Names keep their header spelling. `X_REG` is the offset inside its block, a
field `X` is a (shift, width) pair, `X_IDX` a GPIO matrix signal and `ETS_X` an
interrupt source. A bare name must mean the same on C3 and C6; where they
differ the source says `c3::X` or `c6::X`. Names of the ESP32 and
the ESP32-S3 are always `esp32::X` and `s3::X`.

usage: esp-registers.py [path to ESP-IDF]
"""
import os, re, subprocess, sys

IDF = sys.argv[1] if len(sys.argv) > 1 else "/opt/esp/idf"
CRATE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../crates/esp/src")
CHIPS = {"c3": "esp32c3", "c6": "esp32c6", "esp32": "esp32", "s3": "esp32s3"}
SKIP = {"slc_reg.h", "host_reg.h", "hinf_reg.h", "rtc_i2c_reg.h"}


def clean(e):
    e = re.sub(r"/\*.*?\*/", "", e)
    return re.sub(r"\b(0[xX][0-9a-fA-F]+|\d+)[uUlL]+\b", r"\1", e).strip()


class Chip:
    def __init__(self, target):
        soc = f"{IDF}/components/soc/{target}/include/soc"
        self.macros, self.args, self.enums = {}, {}, {}
        self.attrs = {}  # register -> [(field, access, hi, lo, default)]
        order = []
        files = sorted(f for f in os.listdir(soc) if f.endswith(".h") and not f.endswith("_struct.h") and f not in SKIP and (f != "rtc_io_reg.h" or target in ("esp32", "esp32s3")))
        for f in files:
            text = open(f"{soc}/{f}", errors="replace").read().replace("\\\n", " ")
            reg = None
            for m in re.finditer(
                r"^[ \t]*#define[ \t]+(\w+)(\( ?\w+ ?\))?[ \t]*([^\n]+)$"
                r"|/\*+\s*(\w+)\s*:\s*([\w/ ]+?)\s*;\s*bitpos:\s*\[(\d+)(?::(\d+))?\]\s*;\s*default:\s*([^;]+?)\s*;",
                text, re.M):
                if m[1]:
                    name, arg, body = m[1], m[2], clean(re.sub(r"//.*", "", m[3]))
                    if name in self.macros and "REG_BASE" in name:
                        continue
                    self.macros[name] = body
                    if arg:
                        self.args[name] = arg[1:-1].strip()
                    if name.endswith("_REG") and "BASE" in body:
                        reg = name
                        order.append(name)
                elif m[4]:
                    self.attrs.setdefault(reg, []).append((m[4], m[5], int(m[6]), int(m[7] or m[6]), m[8]))
        # The S3's i2c_reg.h names a base that no header defines.
        if target == "esp32s3":
            self.macros.setdefault("DR_REG_I2C_BASE", "DR_REG_I2C_EXT0_BASE" if "DR_REG_I2C_EXT0_BASE" in self.macros else "DR_REG_I2C_EXT_BASE")
        self.regs = order
        intr = open(f"{soc}/interrupts.h").read()
        n = 0
        for m in re.finditer(r"^\s*(ETS_\w+)\s*(?:=\s*(\w+))?\s*,", intr, re.M):
            if m[2]:
                n = int(m[2], 0) if m[2][0].isdigit() else self.enums[m[2]]
            self.enums[m[1]] = n
            n += 1

    def eval(self, e, depth=0):
        if depth > 12:
            raise ValueError(e)
        e = e.strip()
        def sub(m):
            w = m[0]
            if w in ("BIT",) or re.match(r"0[xX]|\d", w):
                return w
            if w in self.macros:
                body = self.macros[w]
                a = self.args.get(w)
                if a:
                    return "#" + w
                return "(" + str(self.eval(body, depth + 1)) + ")"
            raise ValueError(w)
        # Macros with one argument, instance 0.
        for _ in range(6):
            m = re.search(r"\b(\w+)\s*\(\s*(\w+)\s*\)", e)
            if not m or m[1] not in self.args:
                break
            body = re.sub(rf"\b{self.args[m[1]]}\b", m[2], self.macros[m[1]])
            e = e[: m.start()] + "(" + body + ")" + e[m.end():]
        e = re.sub(r"\b[A-Za-z_]\w*\b|\b0[xX][0-9a-fA-F]+\b|\b\d+\b", sub, e)
        e = e.replace("BIT", "(lambda n:1<<n)")
        # C conditional, as used by the REG_*_BASE(i) helpers.
        while "?" in e:
            q = e.index("?")
            def edge(i, step, inc):
                d = 0
                while True:
                    i += step
                    d += 1 if e[i] == inc else -1 if e[i] in "()" else 0
                    if d < 0:
                        return i
            lo, hi = edge(q, -1, ")"), edge(q, 1, "(")
            yes, no = e[q + 1 : hi].rsplit(":", 1)
            e = e[: lo + 1] + f"({yes}) if ({e[lo + 1:q]}) else ({no})" + e[hi:]
        return eval(e, {}, {})

    def locate(self, reg):
        """(block base macro, base address, register address) for the first
        instance of a register that exists."""
        a = self.args.get(reg)
        for i in "021":
            body = self.macros[reg]
            if a:
                body = re.sub(rf"\b{a}\b", i, body)
            try:
                addr = self.eval(body)
            except Exception:
                return None
            if addr < 0x1000:
                continue
            for _ in range(6):
                names = [n for n in re.findall(r"\bDR_REG_\w+_BASE\b", body) if n not in self.args]
                near = [(addr - self.eval(n), n) for n in names]
                near = [n for n in near if 0 <= n[0] < 0x2000]
                if near:
                    if a and min(near)[0] >= 0x1000:
                        break  # that instance lies beside its block's base
                    return min(near)[1], addr - min(near)[0], addr
                m = re.search(r"\b(\w+_BASE)\s*\(\s*(\w+)\s*\)", body)
                if not m or m[1] not in self.args:
                    break
                body = body[: m.start()] + re.sub(rf"\b{self.args[m[1]]}\b", m[2], self.macros[m[1]]) + body[m.end():]
        return None


def number(s):
    s = s.strip().rstrip("uUlL")
    m = re.match(r"^\d*'([hbd])([0-9a-fA-F_xX]+)$", s)
    if m:
        d = m[2].lower().replace("_", "").removeprefix("0x")
        return int(d, {"h": 16, "b": 2, "d": 10}[m[1]])
    if re.match(r"^~\s*\d*'[hbd]0+$", s):
        return 0xFFFFFFFF
    return int(s, 0)


def table(c):
    blocks = {}
    for reg in c.regs:
        at = c.locate(reg)
        if not at:
            continue
        name, base, addr = at
        reset = rw = 0
        for f, acc, hi, lo, d in c.attrs.get(reg, []):
            mask = ((1 << (hi - lo + 1)) - 1) << lo
            try:
                reset |= (number(d) << lo) & mask
            except ValueError:
                pass
            if re.search(r"\b(R/?W|W/R)\b", acc.replace(" ", "")) and "WTC" not in acc:
                rw |= mask
        b = blocks.setdefault((name[7:-5], base), {})
        b.setdefault(addr - base, (reset & 0xFFFFFFFF, rw & 0xFFFFFFFF, reg[:-4]))
    return blocks


def main():
    chips = {k: Chip(v) for k, v in CHIPS.items()}
    os.makedirs(f"{CRATE}/regs", exist_ok=True)
    for k, c in chips.items():
        with open(f"{CRATE}/regs/{k}.txt", "w") as f:
            for (name, base), regs in sorted(table(c).items(), key=lambda b: b[0][1]):
                f.write(f"@{name} {base:x}\n")
                for off, (reset, rw, reg) in sorted(regs.items()):
                    f.write(f"{off:x} {reset:x} {rw:x} {reg}\n")

    def value(c, n):
        try:
            if n in c.enums:
                return ("u8", c.enums[n])
            if n.endswith("_REG") and n in c.macros:
                at = c.locate(n)
                return ("u32", at[2] - at[1]) if at else ("u32", c.eval(c.macros[n]))
            if n.endswith("_IDX") and n in c.macros:
                return ("u8", c.eval(c.macros[n]))
            # Some single bits of the ESP32 come without mask and shift.
            if m := re.fullmatch(r"\(?\s*BIT\(\s*(\d+)\s*\)\s*\)?", c.macros.get(n, "")):
                return ("F", (int(m[1]), 1))
            if n + "_S" in c.macros:
                w = c.eval(c.macros[n + "_V"]).bit_length()
                return ("F", (c.eval(c.macros[n + "_S"]), w))
        except Exception as e:
            print(f"cannot evaluate {n}: {e!r}", file=sys.stderr)
        return None

    used = {"both": set(), **{k: set() for k in CHIPS}}
    for root, _, files in os.walk(CRATE):
        for f in files:
            if not f.endswith(".rs") or root.endswith("regs"):
                continue
            # Comments and strings in one pass: a string may contain "//", a comment a quotation mark.
            text = re.sub(r'''//.*|'"'|"(\\[\s\S]|[^"\\])*"''', '""', open(f"{root}/{f}").read())
            # A file that imports one chip's names means them when unqualified.
            own = re.search(r"use crate::regs::(c3|c6|esp32|s3)::\*", text)
            for m in re.finditer(r"(?:(?<!crate::)\b(c3|c6|esp32|s3)::)?\b([A-Z][A-Z0-9]+_[A-Za-z0-9_]*[A-Z0-9])\b", text):
                if m[1] is None and own and not text.endswith("regs::", 0, m.start()):
                    if value(chips[own[1]], m[2]):
                        used[own[1]].add(m[2])
                    continue
                used["both" if m[1] is None else m[1]].add(m[2])
    out = {"both": {}, **{k: {} for k in CHIPS}}
    bad = 0
    for n in sorted(used["both"]):
        a, b = value(chips["c3"], n), value(chips["c6"], n)
        if a and b and a != b:
            print(f"{n}: differs, C3 {a} C6 {b}; write c3:: or c6::", file=sys.stderr)
            bad = 1
        elif a or b:
            out["both"][n] = a or b
    for k in CHIPS:
        for n in sorted(used[k]):
            v = value(chips[k], n)
            if v:
                out[k][n] = v
            else:
                print(f"{k}::{n}: not in the headers", file=sys.stderr)
                bad = 1

    def emit(names, pad):
        s = ""
        for n, (t, v) in names.items():
            s += f"{pad}pub const {n}: Field = Field({v[0]}, {v[1]});\n" if t == "F" else f"{pad}pub const {n}: {t} = {v:#x};\n"
        return s

    with open(f"{CRATE}/regs/mod.rs", "w") as f:
        f.write("//! Generated by scripts/esp-registers.py from the ESP-IDF headers. Do not edit.\n\nuse crate::reg::Field;\n\n")
        f.write(emit(out["both"], ""))
        for k in CHIPS:
            f.write(f"\npub mod {k} {{\n    use super::Field;\n\n{emit(out[k], '    ')}}}\n")
    return bad


sys.exit(main())
