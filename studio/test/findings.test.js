import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { amount, buyable, explain, gather, valueOf, valueText, withBoardValue, withDiagramValue } from '../desk/findings.js';
import { createWasmEngine } from '../wasm-engine.js';
import { module, start } from './start.js';

const LED = { id: 'led1', kind: 'led', value: 'red', status: 'simulated', pins: [['A', 'A', 'led1-A'], ['K', 'K', 'GND']] };
const R = { id: 'r1', kind: 'resistor', value: '10', status: 'simulated', pins: [['1', '1', 'led1-A'], ['2', '2', 'GPIO8']] };
const CHIP = { id: 'esp', kind: 'mcu', value: 'ESP32-C3', status: 'chip', pins: [['GPIO8', 'GPIO8', 'GPIO8'], ['GND', 'GND', 'GND'], ['3V3', '3V3', '3V3']] };
const about = parts => ({ parts, states: { esp: { volts: 3.3 }, led1: {}, r1: {} }, volts: { '3V3': 3.3, GND: 0, GPIO8: 0 }, name: id => id, wire: net => net });
const tooMuch = { id: 0, t: 1.15, severity: 'warning', code: 'over-current', detail: 'the LED of led1 carries 29.075211 mA', part: 'led1', net: null, measured: { value: 0.0290752, limit: 0.02, unit: 'A', across: 2.05, source: 'usual for a small LED' } };

test('too small a resistor: the finding names one that can be bought', () => {
  const words = explain(tooMuch, about([LED, R, CHIP]));
  assert.equal(words.title, 'Too much current through led1');
  assert.equal(words.text, '29.1 mA flows, 20 mA is allowed (usual for a small LED).');
  assert.deepEqual(words.fix, { part: 'r1', value: '150' });
  assert.equal(words.advice, 'Make r1 larger: with 150 ohm it is about 8.3 mA.');
});

test('an LED without a resistor gets one advised; nothing is set by itself', () => {
  const words = explain(tooMuch, about([{ ...LED, pins: [['A', 'A', 'GPIO8'], ['K', 'K', 'GND']] }, CHIP]));
  assert.match(words.advice, /^Put a resistor of 150 ohm in series/);
  assert.equal(words.fix, undefined);
});

test('no number is given where another part takes a share of the voltage', () => {
  const second = { ...LED, id: 'led2', pins: [['A', 'A', 'mid'], ['K', 'K', 'GND']] };
  const words = explain(tooMuch, about([{ ...LED, pins: [['A', 'A', 'led1-A'], ['K', 'K', 'mid']] }, second, R, CHIP]));
  assert.equal(words.fix, undefined);
  assert.doesNotMatch(words.advice, /\d/);
});

test('one cause is one finding', () => {
  const second = { ...LED, id: 'led2', pins: [['A', 'A', 'mid'], ['K', 'K', 'GND']] }, first = { ...LED, pins: [['A', 'A', 'led1-A'], ['K', 'K', 'mid']] };
  const shown = new Map(), row = about([first, second, R, CHIP]);
  gather(shown, tooMuch, row);
  gather(shown, { ...tooMuch, part: 'led2', severity: 'error' }, row);
  assert.equal(shown.size, 1);
  const [entry] = shown.values();
  assert.deepEqual([entry.parts, entry.severity, entry.t], [['led1', 'led2'], 'Error', 1.15]);

  const low = (part, net) => ({ severity: 'error', code: 'supply-low', detail: `${net} only reaches 3.1 V, ${part} needs 3.7 V; x`, part, net, measured: { value: 3.1, limit: 3.7, unit: 'V', across: null, source: 'x' } });
  for (const [part, net] of [['U1', 'VCC'], ['U2', 'VCC'], ['U3', 'VBAT']]) gather(shown, low(part, net), row);
  assert.equal(shown.size, 3);
});

test('a finding without words of its own keeps those of the engine', () => {
  const words = explain({ severity: 'error', code: 'coils-mixed', part: 'U3', net: null, detail: 'the two ends of a motor coil are open; TMC2209 datasheet' }, about([]));
  assert.deepEqual([words.title, words.text, words.severity], ['U3', 'The two ends of a motor coil are open. (TMC2209 datasheet)', 'Error']);
});

test('numbers and values as people read and write them', () => {
  assert.deepEqual([0.02, 0.0000123, 1.5].map(amps => amount(amps, 'A')), ['20 mA', '12.3 uA', '1.5 A']);
  assert.deepEqual([125, 150, 4.71, 83, 1000, 9100].map(buyable), [150, 150, 5.6, 100, 1000, 10000]);
  assert.deepEqual(['220', '4.7k', '4k7', '4,7 kohm', '1M', '10 ohm'].map(text => valueOf('resistor', text)), ['220', '4700', '4700', '4700', '1000000', '10']);
  assert.deepEqual(['', '0', '-5', 'abc', '4.7k2', '1e3'].map(text => valueOf('resistor', text)), [null, null, null, null, null, null]);
  assert.deepEqual(['100n', '10 uF', '10', '0n'].map(text => valueOf('capacitor', text)), ['100n', '10u', null, null]);
  assert.deepEqual(['10', '4700', '10k'].map(value => valueText({ kind: 'resistor', value })), ['10 ohm', '4.7 kohm', '10k']);
});

const file = (name, content) => ({ name, bytes: new TextEncoder().encode(JSON.stringify(content)) }), read = ({ bytes }) => JSON.parse(new TextDecoder().decode(bytes));

test('a changed value leaves everything else in the files alone', () => {
  const diagram = { version: 1, parts: [{ id: 'r1', type: 'wokwi-resistor', attrs: { value: '10' } }, { id: 'r2', attrs: {} }], connections: [['a', 'b', 'red', []]] };
  const files = [file('x/diagram.json', diagram), file('test.json', { steps: [] })], changed = withDiagramValue(files, 'r1', '150');
  assert.deepEqual(read(changed[0]), { ...diagram, parts: [{ ...diagram.parts[0], attrs: { value: '150' } }, diagram.parts[1]] });
  assert.equal(changed[1], files[1]);
  assert.deepEqual(read(files[0]), diagram);

  const board = [{ name: 'a.kicad_pcb', bytes: new Uint8Array(1) }, file('test.json', { steps: [] }), file('project.json', { board: 'a.kicad_pcb', parts: { R1: { dnp: '1' }, BT1: 'battery' } })];
  assert.deepEqual(read(withBoardValue(board, undefined, 'R1', '220')[0]).parts, { R1: { dnp: '1', value: '220' }, BT1: 'battery' });
  assert.deepEqual(read(withBoardValue(board, undefined, 'BT1', '3')[0]).parts.BT1, { kind: 'battery', value: '3' });
  const alone = withBoardValue(board.slice(0, 1), { board: 'a.kicad_pcb', power: [] }, 'R2', '1000');
  assert.deepEqual([alone.length, alone[0].name, read(alone[0])], [2, 'project.json', { board: 'a.kicad_pcb', power: [], parts: { R2: { value: '1000' } } }]);
});

test('a KiCad board runs with a value from the page, and its file stays as it was', async () => {
  const bytes = fs.readFileSync(new URL('../../engine/crates/board/fixtures/console/console.kicad_pcb', import.meta.url)), files = [{ name: 'console.kicad_pcb', bytes }];
  const open = given => createWasmEngine(module).open({ id: 'own', files: given, rom: null });
  const before = await open(files), part = before.parts.find(({ kind }) => kind === 'resistor');
  assert.notEqual(part.value, '1234');
  const changed = withBoardValue(files, before.pcb.settings, part.id, '1234'), after = await open(changed);
  assert.equal(after.parts.find(({ id }) => id === part.id).value, '1234');
  assert.deepEqual(after.parts.filter(({ id }) => id !== part.id), before.parts.filter(({ id }) => id !== part.id));
  assert.equal(changed.find(({ name }) => name.endsWith('.kicad_pcb')).bytes, bytes);
});

test('the advice for the example is right: with it the finding is gone', async () => {
  const before = await start('mistake');
  before.run(1.3);
  const [found] = before.findings.filter(({ code }) => code === 'over-current');
  const { describe, last } = before;
  const words = explain(found, { parts: describe.parts, states: last().parts, volts: last().volts, name: id => id, wire: net => net });
  assert.deepEqual(words.fix, { part: 'r1', value: '150' });
  const after = await start('mistake', files => withDiagramValue(files, words.fix.part, words.fix.value));
  const { led1 } = after.run(1.3);
  assert.deepEqual(after.findings.filter(({ severity }) => severity !== 'note'), []);
  assert.ok(led1.amps > 0.006 && led1.amps < 0.009, `${led1.amps} A`);
});
