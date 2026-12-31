import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { DRAWN, KEPT, LARGEST, checklist, freeName, hint, lookUp, only, withPreview, withRecent } from '../desk/arrive.js';
import { LIST, known, written } from './known.js';

const file = (name, content = '') => ({ name, bytes: new TextEncoder().encode(content) });
const drawing = file('lamp/diagram.json', JSON.stringify({ parts: [], connections: [] })), app = file('lamp/build/app.bin');
const states = (files, more) => checklist(files, more).map(({ state, what }) => `${state}: ${what}`);

test('a complete folder has nothing missing', () => {
  assert.deepEqual(states([drawing, app, file('lamp/test.json')]), ['found: Circuit', 'found: Firmware', 'extra: Test script']);
  assert.deepEqual(states([file('a.kicad_pcb'), app]), ['found: Circuit', 'found: Firmware']);
});

test('all that is missing is named at once, with the way to get it', () => {
  const [circuit, program] = checklist([file('lamp/main.ino')]);
  assert.match(circuit.detail, /KiCad.*diagram\.json/);
  assert.match(program.detail, /main\.ino is source code.*Compile it/);
  assert.deepEqual(program.ways.map(([name]) => name), ['Arduino IDE', 'PlatformIO', 'ESP-IDF']);
  assert.match(checklist([drawing, file('lamp/wokwi.toml', 'firmware = "build/x.bin"')])[1].detail, /refers to build\/x\.bin/);
  assert.match(checklist([file('lamp.zip')])[0].detail, /archive/);
  assert.match(checklist([file('diagram.json', '{')])[0].detail, /cannot be read/);
  assert.deepEqual(states([drawing, app], { needsRom: true }), ['found: Circuit', 'found: Firmware', 'missing: RP2040 boot ROM']);
  assert.deepEqual(states([drawing, app], { needsRom: true, rom: true })[2], 'found: RP2040 boot ROM');
});

test('of several programs or boards one is chosen; everything else stays', () => {
  const files = [drawing, app, file('lamp/build/app.elf'), file('lamp/old.bin'), file('lamp/bootloader.bin')];
  assert.deepEqual(checklist(files)[1].choose, ['lamp/build/app.bin', 'lamp/old.bin']);
  const one = only(files, 'lamp/build/app.bin');
  assert.deepEqual(one.map(({ name }) => name), ['lamp/diagram.json', 'lamp/build/app.bin', 'lamp/build/app.elf', 'lamp/bootloader.bin']);
  assert.deepEqual(states(one), ['found: Circuit', 'found: Firmware']);
  const boards = [file('x/a.kicad_pcb'), file('x/b.kicad_pcb'), app];
  assert.deepEqual(checklist(boards)[0].choose, ['x/a.kicad_pcb', 'x/b.kicad_pcb']);
  assert.deepEqual(only(boards, 'x/b.kicad_pcb').map(({ name }) => name), ['x/b.kicad_pcb', 'lamp/build/app.bin']);
});

test('the last projects: newest first, each once, large ones not', () => {
  const own = (name, size = 1) => ({ id: 'own', name, given: [{ name: 'a', bytes: new Uint8Array(size) }], wokwi: true });
  let list = [];
  for (const project of [{ id: 'lock', name: 'Code lock' }, own('lamp'), own('fader'), own('lamp'), { id: 'tilt', name: 'Tilt' }]) list = withRecent(list, project, 5);
  assert.deepEqual(list.map(({ name }) => name), ['Tilt', 'lamp', 'fader']);
  assert.equal(list.length, KEPT);
  assert.ok(list[1].given && list[1].wokwi && !list[0].given);
  assert.deepEqual(withRecent(list, own('fader', LARGEST + 1), 6).map(({ name }) => name), ['Tilt', 'lamp']);
});

test('the picture of an own project stays when the project is opened again', () => {
  const own = name => ({ id: 'own', name, given: [{ name: 'a.bin', bytes: new Uint8Array(1) }] }), preview = new Uint8Array([1, 2]);
  let list = withPreview(withRecent(withRecent([], own('lamp'), 1), own('fader'), 2), 'lamp', preview);
  assert.deepEqual(list.map(old => old.preview), [undefined, preview]);
  list = withRecent(list, own('lamp'), 3);
  assert.deepEqual(list.map(({ name, preview }) => [name, preview]), [['lamp', preview], ['fader', undefined]]);
});

test('drawings stay: neither other projects nor their own number push them out soon', () => {
  const drawn = (name, size = 1) => ({ id: 'own', name, given: [{ name: `${name}.simple`, bytes: new Uint8Array(1) }, { name: 'app.bin', bytes: new Uint8Array(size) }] });
  let list = [];
  for (let i = 1; i <= 5; i++) list = withRecent(list, drawn(`d${i}`), i);
  for (const id of ['a', 'b', 'c', 'd']) list = withRecent(list, { id, name: id }, 9);
  assert.deepEqual(list.map(({ name }) => name), ['d', 'c', 'b', 'd5', 'd4', 'd3', 'd2', 'd1']);
  // One with a large program keeps its circuit.
  assert.deepEqual(withRecent(list, drawn('d3', LARGEST + 1), 10)[0].given.map(({ name }) => name), ['d3.simple']);
  for (let i = 0; i < DRAWN + 5; i++) list = withRecent(list, drawn(`more ${i}`), 11);
  assert.equal(list.length, DRAWN + KEPT);
  assert.deepEqual([freeName(list, 'New'), freeName(list, 'more 9'), freeName([{ id: 'own', name: 'A' }, { id: 'own', name: 'A 2' }], 'A')], ['New', 'more 9 2', 'A 3']);
});

test('a circuit file counts as the circuit, and its mistakes are listed', () => {
  assert.deepEqual(states([file('lamp.simple', 'circuit Lamp\nparts\n  a LED'), app]), ['found: Circuit', 'found: Firmware']);
  assert.match(checklist([file('lamp.simple', 'parts\n  a LEDD')])[0].detail, /Line 2: "LEDD" is not in the library/);
});

test('a part is found by its name, a variant of it, or what it is', () => {
  const list = known(), first = typed => lookUp(list, typed)[0]?.[0];
  assert.equal(first('bmp280'), 'BMP280');
  assert.equal(first('BMP-280'), 'BMP280');
  assert.equal(first('SSD1306'), 'SSD1306');
  assert.match(first('AMS1117-3.3V'), /^AMS1117/);
  assert.ok(lookUp(list, 'temperature').length > 2);
  assert.deepEqual(['', 'a', 'MSP430G2553', 'nRF52840', 'zzz'].map(typed => lookUp(list, typed)), [[], [], [], [], []]);
});

test('the list of known parts on the page is that of the engine', () => {
  assert.equal(fs.readFileSync(LIST, 'utf8').replaceAll('\r\n', '\n'), written(known()), 'run: node test/known.js');
});

test('hints come one at a time and stay away when they are used', () => {
  const now = { findings: 1, looked: false, seconds: 10, own: false, running: true };
  assert.equal(hint(now, new Set())[0], 'finding');
  assert.equal(hint({ ...now, looked: true }, new Set()), null);
  assert.equal(hint({ ...now, findings: 0 }, new Set())[0], 'own');
  assert.equal(hint({ ...now, findings: 0 }, new Set(['own'])), null);
  assert.equal(hint({ ...now, findings: 0, own: true }, new Set()), null);
});

test('a circuit with a supply and no controller board needs no firmware', () => {
  const supplied = file('a/diagram.json', JSON.stringify({ parts: [{ id: 'v', type: 'wokwi-vcc' }], connections: [] }));
  assert.deepEqual(states([supplied]), ['found: Circuit']);
});
