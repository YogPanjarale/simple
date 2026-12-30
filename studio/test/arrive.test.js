import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { KEPT, LARGEST, checklist, hint, lookUp, only, withRecent } from '../desk/arrive.js';
import { LIST, known, written } from './known.js';

const file = (name, content = '') => ({ name, bytes: new TextEncoder().encode(content) });
const drawing = file('lamp/diagram.json', JSON.stringify({ parts: [], connections: [] })), app = file('lamp/build/app.bin');
const states = (files, more) => checklist(files, more).map(({ state, what }) => `${state}: ${what}`);

test('a complete folder has nothing missing', () => {
  assert.deepEqual(states([drawing, app, file('lamp/test.json')]), ['found: The circuit', 'found: The program', 'extra: A run-through']);
  assert.deepEqual(states([file('a.kicad_pcb'), app]), ['found: The circuit', 'found: The program']);
});

test('all that is missing is named at once, with the way to get it', () => {
  const [circuit, program] = checklist([file('lamp/main.ino')]);
  assert.match(circuit.detail, /KiCad.*diagram\.json/);
  assert.match(program.detail, /main\.ino is the source.*build it/);
  assert.deepEqual(program.ways.map(([name]) => name), ['Arduino IDE', 'PlatformIO', 'ESP-IDF']);
  assert.match(checklist([drawing, file('lamp/wokwi.toml', 'firmware = "build/x.bin"')])[1].detail, /asks for build\/x\.bin/);
  assert.match(checklist([file('lamp.zip')])[0].detail, /packed/);
  assert.match(checklist([file('diagram.json', '{')])[0].detail, /cannot be read/);
  assert.deepEqual(states([drawing, app], { needsRom: true }), ['found: The circuit', 'found: The program', 'missing: The start file of the Pico']);
  assert.deepEqual(states([drawing, app], { needsRom: true, rom: true })[2], 'found: The start file of the Pico');
});

test('of several programs or boards one is chosen; everything else stays', () => {
  const files = [drawing, app, file('lamp/build/app.elf'), file('lamp/old.bin'), file('lamp/bootloader.bin')];
  assert.deepEqual(checklist(files)[1].choose, ['lamp/build/app.bin', 'lamp/old.bin']);
  const one = only(files, 'lamp/build/app.bin');
  assert.deepEqual(one.map(({ name }) => name), ['lamp/diagram.json', 'lamp/build/app.bin', 'lamp/build/app.elf', 'lamp/bootloader.bin']);
  assert.deepEqual(states(one), ['found: The circuit', 'found: The program']);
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

test('a part is found by its name, a variant of it, or what it is', () => {
  const list = known(), first = typed => lookUp(list, typed)[0]?.[0];
  assert.equal(first('bmp280'), 'BMP280');
  assert.equal(first('BMP-280'), 'BMP280');
  assert.equal(first('SSD1306'), 'SSD1306');
  assert.match(first('AMS1117-3.3V'), /^AMS1117/);
  assert.ok(lookUp(list, 'temperature').length > 2);
  assert.deepEqual(['', 'a', 'STM32F103', 'nRF52840', 'zzz'].map(typed => lookUp(list, typed)), [[], [], [], [], []]);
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
