// Drawing: parts, breadboards, wires and taking back.
import assert from 'node:assert/strict';
import test from 'node:test';

import { createDraft } from '../desk/draft.js';
import { asDiagram, circuitFile, readCircuit, writeCircuit } from '../desk/circuit-text.js';

const blank = () => createDraft({ name: 'Mine', parts: [], wires: [], tools: [] });
const near = (a, b) => assert.ok(Math.abs(a - b) < 0.6, `${a} is not ${b}`);

test('Parts get names, places and settings', () => {
  const draft = blank();
  assert.deepEqual(['board-esp32-c3-devkitm-1', 'wokwi-led', 'wokwi-led', 'wokwi-resistor', 'board-ssd1306'].map(type => draft.add(type)), ['esp', 'led1', 'led2', 'r1', 'oled1']);
  assert.equal(draft.part('r1').attrs.value, '220');
  assert.equal(new Set(draft.circuit.parts.map(({ left, top }) => `${left} ${top}`)).size, 5);
  draft.set('led1', 'color', 'blue');
  assert.equal(draft.part('led1').attrs.color, 'blue');
  assert.match(draft.rename('led1', 'led2'), /already/);
  assert.match(draft.rename('led1', 'a b'), /letters/);
  draft.connect('esp:5', 'led1:A');
  assert.equal(draft.rename('led1', 'lamp'), '');
  assert.equal(draft.circuit.wires[0].to, 'lamp:A');
});

test('A part that is dropped on a breadboard is plugged in, and goes with the board', () => {
  const draft = blank(), board = draft.add('wokwi-breadboard-half', { x: 155, y: 104 });
  const led = draft.add('wokwi-led', { x: 78, y: 54 });
  assert.equal(draft.plugs(led).length, 2);
  const holes = draft.plugs(led).map(({ to }) => to.split(':')[1]);
  assert.ok(holes.every(name => /^\d+t\.[a-e]$/.test(name)), holes.join());
  // Its pins are exactly in the holes.
  for (const { from, to } of draft.plugs(led)) {
    const [a, b] = [from, to].map(end => draft.spots().find(spot => spot.end === end).at);
    near(a[0], b[0]);
    near(a[1], b[1]);
  }
  const { left } = draft.part(led);
  draft.move(board, 100, 0);
  near(draft.part(led).left, left + 100);
  assert.equal(draft.plugs(led).length, 2);
  assert.equal(draft.turn(board), false);
  draft.move(led, 0, -300);
  assert.equal(draft.plugs(led).length, 0);
});

test('Wires: colours by what they carry, none twice, and gone with their part', () => {
  const draft = blank();
  for (const type of ['board-esp32-c3-devkitm-1', 'wokwi-led']) draft.add(type);
  draft.connect('led1:C', 'esp:GND.1');
  draft.connect('esp:3V3.1', 'led1:A');
  assert.deepEqual(draft.circuit.wires.map(({ color }) => color), ['black', 'red']);
  assert.equal(draft.connect('esp:GND.1', 'led1:C'), false);
  assert.equal(draft.connect('esp:5', 'esp:5'), false);
  const spot = draft.spots().find(({ end }) => end === 'led1:A');
  assert.equal(draft.spotAt({ x: spot.at[0] + 2, y: spot.at[1] }, 6).end, 'led1:A');
  assert.equal(draft.spotAt({ x: -999, y: 0 }, 6), null);
  draft.paint(0, 'blue');
  draft.cut(1);
  assert.deepEqual(draft.circuit.wires.map(({ color }) => color), ['blue']);
  draft.remove('led1');
  assert.deepEqual([draft.circuit.wires.length, draft.circuit.parts.length], [0, 1]);
});

test('Everything can be taken back and done again', () => {
  const draft = blank(), seen = [writeCircuit(draft.circuit)];
  const steps = [() => draft.add('wokwi-breadboard-half', { x: 155, y: 104 }), () => draft.add('wokwi-led', { x: 78, y: 54 }), () => draft.move('led1', 40, 0), () => draft.turn('led1'), () => draft.set('led1', 'color', 'green'), () => draft.connect('led1:A', 'breadboard1:20t.a'), () => draft.remove('breadboard1')];
  for (const step of steps) { assert.notEqual(step(), false); seen.push(writeCircuit(draft.circuit)); }
  for (const text of seen.slice(0, -1).reverse()) { assert.ok(draft.undo()); assert.equal(writeCircuit(draft.circuit), text); }
  assert.equal(draft.undo(), false);
  for (const text of seen.slice(1)) { assert.ok(draft.redo()); assert.equal(writeCircuit(draft.circuit), text); }
  // A row of small moves is one step back.
  draft.undo();
  draft.rest();
  const before = writeCircuit(draft.circuit);
  for (let i = 0; i < 9; i++) draft.move('led1', 3, 0, false);
  draft.undo();
  assert.equal(writeCircuit(draft.circuit), before);
  assert.equal(draft.canRedo(), true);
  draft.add('wokwi-led');
  assert.equal(draft.canRedo(), false);
});

test('A drawn circuit is a file, and that file is the circuit', () => {
  const draft = blank();
  draft.add('board-esp32-c3-devkitm-1');
  draft.add('wokwi-breadboard-half', { x: 400, y: 104 });
  draft.add('wokwi-led', { x: 340, y: 54 });
  draft.connect('esp:5', 'breadboard1:3t.a');
  const file = circuitFile(draft.circuit), { files, circuit, problems } = asDiagram([{ name: 'a/diagram.json' }, { name: 'a/fade.bin' }, file]);
  assert.equal(file.name, 'Mine.simple');
  assert.deepEqual([problems, files.map(({ name }) => name)], [[], ['diagram.json', 'a/fade.bin']]);
  assert.deepEqual(circuit.wires.map(({ from, to }) => [from, to]).sort(), readCircuit(writeCircuit(draft.circuit)).circuit.wires.map(({ from, to }) => [from, to]).sort());
  assert.equal(JSON.parse(new TextDecoder().decode(files[0].bytes)).parts.length, 3);
});
