// Python for a Pico: which files are its program, and MicroPython that this browser keeps. No browser objects.
import { base, programs } from '../wokwi.js';

export const BEGIN = `from machine import Pin
import time

led = Pin(25, Pin.OUT)
while True:
    led.toggle()
    print("on" if led.value() else "off")
    time.sleep(0.5)
`;
const PY = /\.py$/i, WORD = 'MicroPython';

/** The file that the chip starts: main.py, or the only Python file there is. */
export function mainOf(files) {
  const all = files.filter(({ name }) => PY.test(name));
  return all.find(({ name }) => base(name) === 'main.py') ?? (all.length === 1 ? all[0] : null);
}

const known = new WeakMap();
/** A UF2 has 256 bytes of the program in each block of 512, so the word may lie across two. */
export function isMicroPython({ name, bytes }) {
  if (!/\.(uf2|bin|elf)$/i.test(name)) return false;
  if (!known.has(bytes)) {
    let plain = bytes;
    if (bytes[0] === 0x55 && bytes[1] === 0x46 && bytes[2] === 0x32 && bytes[3] === 0x0a) {
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength), pieces = [];
      for (let at = 0; at + 512 <= bytes.length; at += 512) pieces.push(bytes.subarray(at + 32, at + 32 + Math.min(476, view.getUint32(at + 16, true))));
      plain = new Uint8Array(pieces.reduce((sum, piece) => sum + piece.length, 0));
      let end = 0;
      for (const piece of pieces) { plain.set(piece, end); end += piece.length; }
    }
    known.set(bytes, new TextDecoder('latin1').decode(plain).includes(WORD));
  }
  return known.get(bytes);
}

/** The files with the kept MicroPython, if there is Python for a Pico and no program. */
export function withPython(files, kept, pico) {
  return pico && kept && mainOf(files) && !programs(files).length ? [...files, { name: 'micropython.uf2', bytes: kept }] : files;
}
/** The Python files that go to the engine beside this program. */
export const pythonFiles = (files, program) => (program && isMicroPython(program) && mainOf(files) ? files.filter(({ name }) => PY.test(name)) : []);

/** The files with this text as the program. */
export function withMain(files, text) {
  const main = mainOf(files), bytes = new TextEncoder().encode(text);
  return main ? files.map(file => (file === main ? { ...file, bytes } : file)) : [...files, { name: 'main.py', bytes }];
}
