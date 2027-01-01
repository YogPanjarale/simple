// Drawing: parts, breadboards, wires and taking back.
import assert from 'node:assert/strict';
import test from 'node:test';

import { CATALOG, isBoard } from '../desk/catalog.js';
import { createDraft } from '../desk/draft.js';
import { pinText } from '../desk/schematic.js';
import { lookOf } from '../wokwi.js';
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
  // Rotating the breadboard takes them along: all pins stay in their holes.
  for (let turns = 0; turns < 4; turns++) {
    assert.ok(draft.turn(board));
    assert.equal(draft.part(led).rotate, draft.part(board).rotate);
    for (const { from, to } of draft.plugs(led)) {
      const [a, b] = [from, to].map(end => draft.spots().find(spot => spot.end === end).at);
      near(a[0], b[0]);
      near(a[1], b[1]);
    }
  }
  near(draft.part(led).left, left + 100);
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

// These have sockets on top, not pins below, and lie beside a breadboard.
const BESIDE = ['board-arduino-zero', 'wokwi-arduino-uno'];

test('Every board with pins below goes into a breadboard: rotated when it is dropped, or told that it must be', () => {
  const boards = CATALOG.filter(({ type }) => isBoard(type) && !BESIDE.includes(type));
  for (const { type } of boards) for (const shift of [0, 4, 9]) {
    const draft = blank(), board = draft.part(draft.add('wokwi-breadboard-half', { x: 200, y: 120 })), id = draft.add(type, { x: 200 + shift, y: 120 + shift });
    const pins = Object.keys(lookOf(type).pins).length;
    assert.equal(draft.plugs(id).length, pins, type);
    assert.equal(draft.part(id).rotate, 90);
    assert.equal(new Set(draft.plugs(id).map(({ to }) => to)).size, pins);
    assert.ok(!draft.fitsTurned(id));
    draft.turn(id);
    assert.equal(draft.plugs(id).length, 0);
    assert.ok(draft.fitsTurned(id), type);
    draft.turn(id);
    assert.equal(draft.plugs(id).length, pins, type);
    draft.turn(board.id);
    assert.equal(draft.plugs(id).length, pins, type);
  }
});

test('The Arduino Uno and Zero do not plug into a breadboard, in no rotation', () => {
  for (const type of BESIDE) {
    assert.ok(CATALOG.some(part => part.type === type), type);
    const draft = blank();
    draft.add('wokwi-breadboard-half', { x: 200, y: 120 });
    const id = draft.add(type, { x: 200, y: 120 });
    for (let turn = 0; turn < 4; turn += 1, draft.turn(id)) assert.ok(draft.plugs(id).length < Object.keys(lookOf(type).pins).length, type);
  }
});

test('A pin is called by its name, with what it is joined to', () => {
  const draft = blank();
  draft.add('board-esp32-c3-devkitm-1');
  draft.add('wokwi-led');
  draft.add('wokwi-breadboard-half', { x: 900, y: 900 });
  assert.deepEqual(pinText(draft.circuit, 'esp:5'), { name: 'esp.5 (GPIO5)', net: 'Not connected' });
  const bb = draft.circuit.parts.at(-1).id;
  draft.connect('esp:5', `${bb}:3t.a`);
  draft.connect(`${bb}:3t.c`, 'led1:A');
  assert.equal(pinText(draft.circuit, 'esp:5').net, 'Net: led1.A');
  assert.deepEqual(pinText(draft.circuit, `${bb}:3t.e`), { name: `${bb}.3t.e`, net: 'Net: esp.5, led1.A' });
  assert.equal(pinText(draft.circuit, `${bb}:4t.e`).net, 'Not connected');
});

test('A carried part jumps into free holes, and J finds the nearest free ones', () => {
  const draft = blank(), board = draft.add('wokwi-breadboard-half', { x: 155, y: 104 }), led = draft.add('wokwi-led', { x: 500, y: 300 });
  assert.equal(draft.plugs(led).length, 0);
  const { left, top } = draft.part(led), before = JSON.stringify(draft.circuit);
  // Not on a board: nothing holds it.
  assert.deepEqual(draft.carry(led, left + 3.3, top + 1.7), []);
  near(draft.part(led).left, left + 3.3);
  const holes = draft.carry(led, 78 - 20, 54 - 25);
  assert.equal(holes.length, 2);
  for (const at of holes) assert.ok(draft.spots().some(({ end, at: [x, y] }) => end.startsWith(`${board}:`) && Math.hypot(x - at[0], y - at[1]) < 0.6), `${at} is a hole`);
  assert.deepEqual(draft.carry(led, 78 - 20, 54 - 25, false), []);
  draft.undo();
  assert.equal(JSON.stringify(draft.circuit), before, 'one drag is one step');

  assert.ok(draft.plugIn(led));
  assert.equal(draft.plugs(led).length, 2);
  assert.equal(draft.shorted(led), '');
  // A second one does not take the same holes.
  const other = draft.copy(led);
  assert.notEqual(other, led);
  assert.ok(draft.plugIn(other));
  const taken = [led, other].flatMap(id => draft.plugs(id).map(({ to }) => to));
  assert.equal(new Set(taken).size, 4, taken.join());
  assert.equal(blank().plugIn('led1'), false);
});

test('Two pins on one strip are named', () => {
  const draft = blank();
  draft.add('wokwi-breadboard-half', { x: 155, y: 104 });
  const led = draft.add('wokwi-led', { x: 78, y: 54 });
  assert.equal(draft.shorted(led), '');
  draft.turn(led);
  draft.move(led, 0, 0);
  if (draft.plugs(led).length === 2) assert.match(draft.shorted(led), /^(A, C|C, A)$/);
  const turned = draft.part(led).rotate;
  draft.turn(led, 3);
  assert.equal(draft.part(led).rotate, (turned + 270) % 360);
});

test('A wire lies as it was laid, also after the text, and an end goes to another pin', () => {
  const draft = blank();
  for (const type of ['board-esp32-c3-devkitm-1', 'wokwi-led', 'wokwi-resistor']) draft.add(type);
  const at = end => draft.spots().find(spot => spot.end === end).at, [a, b] = [at('esp:5'), at('led1:A')];
  assert.ok(draft.connect('esp:5', 'led1:A', 'blue', [a, [a[0], a[1] + 48], [b[0], a[1] + 48], b]));
  const { path } = draft.circuit.wires[0];
  assert.equal(path[0], 'v48');
  assert.deepEqual(readCircuit(writeCircuit(draft.circuit)).circuit.wires[0].path, path);
  assert.ok(draft.lay(0, [a, [a[0], a[1] + 24], [b[0], a[1] + 24], b]));
  assert.equal(draft.circuit.wires[0].path[0], 'v24');
  assert.equal(draft.rewire(0, 'to', 'esp:5'), false, 'not to its own other end');
  assert.ok(draft.rewire(0, 'to', 'r1:1'));
  const { from, to, color, path: fresh } = draft.circuit.wires[0];
  assert.deepEqual([from, to, color, fresh], ['esp:5', 'r1:1', 'blue', []]);
  draft.undo();
  assert.equal(draft.circuit.wires[0].to, 'led1:A');
});

test('A second board is placed as esp2', () => {
  const draft = blank();
  assert.deepEqual([1, 2, 3].map(() => draft.add('board-esp32-c3-devkitm-1')), ['esp', 'esp2', 'esp3']);
  assert.equal(draft.add('simple-sn65hvd230'), 'can1');
});
