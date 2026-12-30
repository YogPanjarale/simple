// Unknown parts: named once for each kind, and treated as a known one.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';

import { looseEnds, replacements, unknownParts, withKnown, withType } from '../desk/missing.js';
import { readCircuit } from '../desk/circuit-text.js';
import { readDiagram } from '../wokwi.js';
import { createWasmEngine } from '../wasm-engine.js';
import { module, start } from './start.js';

const enc = value => new TextEncoder().encode(typeof value === 'string' ? value : JSON.stringify(value));

test('An unknown part of a diagram can be a known one with the same pins, and then it works', async () => {
  let diagram;
  const strange = type => files => files.map(file => {
    if (!file.name.endsWith('diagram.json')) return file;
    const text = JSON.parse(new TextDecoder().decode(file.bytes));
    text.parts = text.parts.map(part => (part.id === 'led1' ? { ...part, type } : part));
    diagram = readDiagram(JSON.stringify(text));
    return { ...file, bytes: enc(text) };
  });
  const board = await start('wokwi-fade', strange('chip-mylamp')), [group, ...others] = unknownParts(board.describe, diagram);
  assert.deepEqual([group.what, group.ids, others], ['chip-mylamp', ['led1'], []]);
  assert.ok(group.choices.some(({ type }) => type === 'wokwi-led'));
  assert.ok(!group.choices.some(({ type }) => type === 'wokwi-resistor' || type.startsWith('board-esp')));
  const again = await start('wokwi-fade', files => withType(strange('chip-mylamp')(files), ['led1'], 'wokwi-led'));
  assert.deepEqual(unknownParts(again.describe, diagram), []);
  let most = 0;
  for (let i = 0; i < 20; i++) most = Math.max(most, again.run(0.1).led1.amps);
  assert.ok(most > 0.003, `${most} A`);
  assert.deepEqual(replacements(['A', 'nothing has this']), []);
});

test('On a board the value decides: a known name makes an unknown part work', async () => {
  // The name goes everywhere: a symbol or a footprint would give the part away.
  const board = fs.readFileSync(new URL('./fixtures/weather.kicad_pcb', import.meta.url), 'utf8').replaceAll('BME280', 'QQ77');
  const files = [{ name: 'weather.kicad_pcb', bytes: enc(board) }], open = files => createWasmEngine(module).open({ id: 'own', files, rom: null });
  const before = await open(files), groups = unknownParts(before, null);
  assert.deepEqual(groups, [{ what: 'QQ77', ids: ['U2'], choices: null }]);
  const after = await open(withKnown(files, before.pcb?.settings, ['U2'], 'BME280'));
  assert.deepEqual(unknownParts(after, null), []);
  assert.equal(after.parts.find(({ id }) => id === 'U2').status, 'simulated');
});

test('Ends in the air are named', () => {
  const { circuit } = readCircuit('parts\n  esp ESP32-C3\n  a LED\n  b LED\n  r resistor 1k\n  bb breadboard\nwires\n  esp.5 - a.A\n  r.1 - esp.6\n  r.2 - a.C');
  assert.deepEqual(looseEnds(circuit), ['b']);
  circuit.wires.pop();
  assert.deepEqual(looseEnds(circuit), ['a.C', 'b', 'r.2']);
});
