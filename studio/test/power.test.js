import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { explain } from '../desk/findings.js';
import { PROJECTS } from '../projects.js';
import { createTrace, scale, suppliesOf, withSettings, withSupplyAt, withSupplyIn } from '../desk/power.js';
import { start } from './start.js';

test('The supplies of a board and of a drawing; a regulator is none', () => {
  const parts = { 'supply-5V': { kind: 'source', type: 'laptop' }, 'supply-3V3': { kind: 'source', regulator: true }, BT1: { kind: 'battery' }, V1: { kind: 'source' }, R1: { kind: 'resistor' } };
  assert.deepEqual(suppliesOf(parts, { esp: 'esp', 'esp:supply': 'supply-5V' }).map(({ id, title, type }) => [id, title, type]), [['esp:supply', 'esp', 'laptop'], ['BT1', 'BT1', 'battery'], ['V1', 'V1', '']]);
});

test('Another supply at a connector keeps its pins, one clipped to a net stays there', () => {
  const settings = { parts: { J1: { kind: 'source', v: 5, r: 0.1, pins: { 1: '-', 2: '+' } } }, power: [{ net: 'A', volts: 3 }, { net: 'VBUS', volts: 5, type: 'bench' }] };
  assert.deepEqual(withSupplyAt(settings, 'J1', { type: 'laptop', volts: 5, amps: 0.5 }).parts.J1, { kind: 'source', type: 'laptop', v: 5, limit: 0.5, pins: { 1: '-', 2: '+' } });
  assert.deepEqual(withSupplyAt(settings, 'J1', { type: 'battery', volts: 3.7 }).parts.J1, { kind: 'battery', mah: 2000, soc: 0.8, pins: { 1: '-', 2: '+' } });
  assert.deepEqual(withSupplyAt(settings, 'PS1', { type: 'usb', volts: 5 }).power[1], { net: 'VBUS', volts: 5, type: 'usb', id: 'PS1' });
  const [file] = withSettings([{ name: 'a/project.json', bytes: new TextEncoder().encode('{"board":"b"}') }], old => ({ ...old, power: [] }));
  assert.deepEqual(JSON.parse(new TextDecoder().decode(file.bytes)), { board: 'b', power: [] });
});

test('The curves have round scales and start anew with the board', () => {
  assert.deepEqual([0.182, 5, 5.01, 12, 0.01].map(scale).map(value => Number(value.toPrecision(3))), [0.2, 5, 10, 20, 0.01]);
  const trace = createTrace(3);
  for (const t of [0, 1, 2, 3]) trace.add(t, 5, t / 10);
  assert.deepEqual(trace.points().map(([t]) => t), [1, 2, 3]);
  assert.deepEqual(trace.curve(1, 1), { top: 5, line: [[0, 1], [0.5, 1], [1, 1]] });
  trace.add(0, 5, 0);
  assert.equal(trace.points().length, 1);
});

test('A drawn board runs from a USB port, a battery or a bench supply, and stops when it is unplugged', async () => {
  const change = what => files => files.map(file => (file.name.endsWith('diagram.json') ? { ...file, bytes: new TextEncoder().encode(JSON.stringify(withSupplyIn(JSON.parse(new TextDecoder().decode(file.bytes)), 'esp:supply', what))) } : file));
  const id = JSON.parse(fs.readFileSync(new URL('../projects/dial/diagram.json', import.meta.url))).parts.find(({ type }) => /esp32/.test(type)).id;
  assert.equal(id, 'esp');
  let board = await start('dial'), now = board.run(0.3)['esp:supply'];
  assert.equal(now.type, 'laptop');
  assert.ok(now.amps > 0.005 && now.amps < 0.5, `${now.amps}`);
  board.act('esp:supply', 'off');
  now = board.run(0.1);
  assert.ok(now['esp:supply'].output < 0.1, `${now['esp:supply'].output}`);
  assert.ok(board.last().parts['supply-3V3'].output < 0.5);
  board = await start('dial', change({ type: 'battery', volts: 5 }));
  now = board.run(0.3)['esp:supply'];
  assert.equal(now.kind, 'battery');
  assert.ok(now.output > 3.6 && now.output < 4.2, `${now.output}`);
  board = await start('dial', change({ type: 'bench', volts: 5, amps: 0.01 }));
  assert.equal(board.run(0.3)['esp:supply'].limiting, true);
});

test('Every example has a supply that can be seen', () => {
  for (const { id, files } of PROJECTS) {
    const read = ending => files.filter(name => name.endsWith(ending)).map(name => fs.readFileSync(new URL(`../${name}`, import.meta.url), 'utf8')).join('');
    const drawn = read('diagram.json');
    if (drawn) continue;
    assert.match(read('project.json'), /"type": ?"(bench|laptop|usb|adapter)"|"kind": ?"battery"/, id);
  }
});

test('A supply at its limit is reported with what helps', () => {
  const about = { states: {}, name: id => id, wire: net => net };
  const said = explain({ code: 'supply-limit', severity: 'Warning', part: 'J1', t: 1, detail: 'the load asks for more than the current limit of 0.5 A: the supply no longer holds 5 V' }, about);
  assert.equal(said.title, 'Supply at its current limit: J1');
  assert.match(said.text, /^The load asks for more .* 5 V\.$/);
  assert.match(said.advice, /short circuit/);
});
