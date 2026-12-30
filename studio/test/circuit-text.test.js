// Circuits as text: every example survives it, and mistakes are named with their line.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';

import { CATALOG, search, startOf } from '../desk/catalog.js';
import { nearest, readCircuit, toDiagram, writeCircuit } from '../desk/circuit-text.js';
import { PROJECTS } from '../projects.js';
import { lookOf, readDiagram } from '../wokwi.js';
import { start } from './start.js';

const FADING = `circuit Fading LED
parts
  esp   ESP32-C3
  r1    resistor 100 ohm
  led1  LED red
wires
  esp.5 - r1.1 green
  r1.2 - led1.A   # to the long leg
  led1.C - esp.GND
tools
  scope esp.5
`;

test('A short text is a whole circuit', () => {
  const { circuit, problems } = readCircuit(FADING);
  assert.deepEqual(problems, []);
  assert.equal(circuit.name, 'Fading LED');
  assert.deepEqual(circuit.parts.map(({ type, attrs }) => [type, attrs]), [['board-esp32-c3-devkitm-1', {}], ['wokwi-resistor', { value: '100' }], ['wokwi-led', { color: 'red' }]]);
  assert.deepEqual(circuit.wires.map(({ from, to, color }) => [from, to, color]), [['esp:5', 'r1:1', 'green'], ['r1:2', 'led1:A', ''], ['led1:C', 'esp:GND.1', '']]);
  assert.deepEqual(circuit.tools, [{ tool: 'scope', pins: ['esp:5'] }]);
  // Places were made up, and no two parts lie on each other.
  const boxes = circuit.parts.map(part => [part.left, part.top, ...lookOf(part.type, part.attrs).size]);
  for (const [i, [x, y, w, h]] of boxes.entries()) for (const [a, b, c, d] of boxes.slice(i + 1)) assert.ok(x + w <= a || a + c <= x || y + h <= b || b + d <= y);
  const { connections } = toDiagram(circuit);
  assert.deepEqual(connections.at(-1), ['esp:RX', '$serialMonitor:TX', '', []]);
});

test('Every example is the same after it was written and read', () => {
  for (const { id, files, wokwi } of PROJECTS) {
    if (!wokwi) continue;
    const diagram = readDiagram(fs.readFileSync(new URL(`../${files.find(name => name.endsWith('diagram.json'))}`, import.meta.url)));
    const text = writeCircuit({ name: id, ...diagram }), { circuit, problems } = readCircuit(text);
    assert.deepEqual(problems, [], `${id}\n${text}`);
    const plain = parts => parts.map(part => ({ ...part, attrs: Object.fromEntries(Object.entries({ ...part.attrs }).map(([key, value]) => [key, String(value)]).filter(([, value]) => value !== '')) }));
    assert.deepEqual(plain(circuit.parts), plain(diagram.parts), id);
    const ends = ({ from, to, path }) => (path.includes('$bb') ? [from, to].sort() : [from, to, ...path]).join(' ');
    assert.deepEqual(circuit.wires.map(ends), diagram.wires.filter(({ from, to }) => !`${from}${to}`.includes('$')).map(ends), id);
    assert.equal(writeCircuit(circuit), text);
  }
});

test('A written circuit runs: the LED of the text above lights', async () => {
  const { circuit } = readCircuit(FADING);
  const swap = files => files.map(file => (file.name.endsWith('diagram.json') ? { ...file, bytes: new TextEncoder().encode(JSON.stringify(toDiagram(circuit))) } : file));
  const board = await start('wokwi-fade', swap);
  let most = 0;
  for (let i = 0; i < 20; i++) most = Math.max(most, board.run(0.1).led1.amps);
  assert.ok(most > 0.005, `${most} A`);
});

test('Mistakes are named with their line and what may help', () => {
  const said = text => readCircuit(text).problems.map(({ line, text, advice }) => `${line}: ${text} ${advice}`.trim());
  assert.deepEqual(said('parts\n  a LEDD red\n  b resistor 1k\nwires\n  b.3 - a.A\n  c.1 - b.1\n  b.1 b.2'), [
    '2: "LEDD" is not a known part. Did you mean LED?',
    '5: b has no pin 3. Did you mean 1?',
    '6: There is no part called c. Did you mean a?',
    '7: This is not a wire. A wire is written like: esp.5 - led1.A',
  ]);
  assert.deepEqual(said('parts\n  a LED\n  a LED\n  x! LED\n  b\n  k keypad 7\n  s servo big'), [
    '3: There are two parts called a. Give one of them another name.',
    '4: "x!" cannot be a name. Use letters, digits, - and _.',
    '5: What is b? Write its kind after the name: b LED red',
    '6: Columns of k cannot be "7". It can be 4 or 3.',
    '7: servo takes no value such as "big". Settings are written like key=value.',
  ]);
  assert.deepEqual(said('parts\n  bb breadboard\n  l LED\nwires\n  l.A in bb.99t.a\n  l.C in l.A\ntools\n  radio l.A\n  i2c sda=l.X\npicture\n  l here'), [
    '5: bb has no hole 99t.a. A hole is a number, t or b, and a letter, such as 12t.a, or a rail such as tp.3.',
    '6: l is no breadboard. Write "-" for a wire.',
    '8: "radio" is not a tool. There are scope, i2c, spi, serial, onewire, can.',
    '9: l has no pin X. Did you mean A?',
    '11: This is not a place. Write it like: l at 10 20',
  ]);
  assert.equal(nearest('zzzz', ['LED', 'servo']), null);
});

test('Every part of the list has a drawing, a word of its own and settings that work', () => {
  assert.equal(new Set(CATALOG.map(({ word }) => word.toLowerCase())).size, CATALOG.length);
  for (const { type, word } of CATALOG) {
    if (type !== 'wokwi-text') assert.ok(lookOf(type, startOf(type)), type);
    const { circuit, problems } = readCircuit(`parts\n  a ${word}`);
    assert.deepEqual([problems, circuit.parts[0].attrs], [[], startOf(type)], word);
  }
  assert.equal(search('led')[0].word, 'LED');
  assert.ok(search('temp').some(({ word }) => word === 'DS18B20'));
});
