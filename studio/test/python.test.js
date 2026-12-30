// Python for a Pico: which file is the program, what is still missing, and what goes to the engine.
import assert from 'node:assert/strict';
import test from 'node:test';

import { checklist } from '../desk/arrive.js';
import { explain } from '../desk/findings.js';
import { isMicroPython, mainOf, pythonFiles, withMain, withPython } from '../desk/python.js';

const file = (name, content = '') => ({ name, bytes: new TextEncoder().encode(content) });
/** The word lies across two blocks, as it may. */
function uf2(word) {
  const all = new Uint8Array(1024), text = new TextEncoder().encode(word), view = new DataView(all.buffer);
  for (const at of [0, 512]) { all.set([0x55, 0x46, 0x32, 0x0a], at); view.setUint32(at + 16, 256, true); }
  all.set(text.subarray(0, 5), 32 + 251);
  all.set(text.subarray(5), 512 + 32);
  return { name: 'p.uf2', bytes: all };
}

test('MicroPython is known by what is in the file', () => {
  assert.equal(isMicroPython(uf2('MicroPython')), true);
  assert.equal(isMicroPython(uf2('CircuitThing')), false);
  assert.equal(isMicroPython(file('a.py', 'MicroPython')), false);
});

test('main.py is the program, or the only Python file', () => {
  assert.equal(mainOf([file('a/other.py'), file('a/main.py')]).name, 'a/main.py');
  assert.equal(mainOf([file('blink.py')]).name, 'blink.py');
  assert.equal(mainOf([file('a.py'), file('b.py')]), null);
  assert.deepEqual(withMain([file('blink.py', 'old')], 'new').map(({ name, bytes }) => [name, new TextDecoder().decode(bytes)]), [['blink.py', 'new']]);
  assert.equal(withMain([], 'new')[0].name, 'main.py');
});

test('Kept MicroPython is added only where it is needed', () => {
  const kept = uf2('MicroPython').bytes, main = file('main.py');
  assert.equal(withPython([main], kept, true).length, 2);
  for (const [files, bytes, pico] of [[[main], kept, false], [[main], null, true], [[main, file('own.uf2')], kept, true], [[], kept, true]]) assert.equal(withPython(files, bytes, pico), files);
  assert.deepEqual(pythonFiles([main, file('x.txt')], uf2('MicroPython')), [main]);
  // Python beside a compiled program is a tool of the person's computer.
  assert.deepEqual(pythonFiles([main], file('app.bin')), []);
});

test('The checklist asks for MicroPython once, and offers to write Python', () => {
  const pico = file('lamp.simple', 'circuit Lamp\nparts\n  pico Pico'), more = { needsRom: true, rom: true };
  const states = (files, more) => checklist(files, more).map(({ state, what }) => `${state}: ${what}`);
  assert.deepEqual(states([pico, file('main.py')], more), ['found: The circuit', 'found: The program', 'missing: MicroPython', 'found: The start file of the Pico']);
  assert.ok(!states([pico, file('main.py')], { ...more, python: uf2('MicroPython').bytes }).some(line => line.startsWith('missing')));
  assert.equal(checklist([pico], more)[1].write, true);
  assert.equal(checklist([file('a.simple', 'parts\n  esp ESP32-C3')])[1].write, false);
});

test('An error that ended the program is told with its line', () => {
  const about = { parts: [], states: {}, volts: {}, name: id => id, wire: net => net };
  const told = message => explain({ code: 'python', severity: 'error', part: 'pico', net: null, measured: null, message, detail: message, t: 1 }, about).text;
  assert.equal(told('the Python program stopped in line 2 of main.py: ZeroDivisionError: divide by zero'), 'Line 2: ZeroDivisionError: divide by zero.');
  assert.equal(told('the Python program stopped in line 7 of parts/lamp.py: OSError: 5'), 'Line 7 of parts/lamp.py: OSError: 5.');
  assert.equal(told('the Python program stopped: MemoryError'), 'The Python program stopped: MemoryError.');
});
