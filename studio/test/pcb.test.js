import test from 'node:test';
import assert from 'node:assert/strict';

import { handling, statesOf, supplyOf, withSupply } from '../pcb.js';
import { pickBoard, wanted } from '../wokwi.js';

const file = (name, text = '') => ({ name, bytes: new TextEncoder().encode(text) });

test('a dropped KiCad folder gives the board, its settings and the programs', () => {
  const files = [file('my/a.kicad_pcb', '(property "Value" "RP2040")'), file('my/project.json', '{}'), file('my/build/app.elf'), file('my/build/bootloader.bin'), file('my/diagram.txt')];
  const board = pickBoard(files);
  assert.deepEqual(board.files.map(f => f.name), ['my/a.kicad_pcb', 'my/project.json', 'my/build/app.elf']);
  assert.equal(board.needsRom, true);
  assert.equal(pickBoard([file('b.kicad_pcb', '(property "Value" "ESP32-C3")')]).needsRom, false);
  assert.equal(pickBoard([file('diagram.json')]), null);
});

test('copies that KiCad saves on its own are not taken', () => {
  assert.ok(wanted('my/a.kicad_pcb'));
  assert.ok(!wanted('my/_autosave-a.kicad_pcb'));
  assert.ok(!wanted('my/a.kicad_sch'));
  assert.equal(pickBoard([file('_autosave-a.kicad_pcb')]), null);
});

test('two boards both reach the engine, which asks for one', () => {
  assert.equal(pickBoard([file('a.kicad_pcb'), file('b.kicad_pcb')]).files.length, 2);
});

test('the states of a module belong to its part', () => {
  const states = { U1: { kind: 'chip' }, 'U1.LED': { kind: 'led' }, U10: { kind: 'chip' } };
  assert.deepEqual(statesOf('U1', states).map(s => s.name), ['U1', 'U1.LED']);
  assert.equal(handling('switch'), 'flip');
  assert.equal(handling('chip'), null);
});

test('power can be put at another net without losing other settings', () => {
  const settings = { board: 'a.kicad_pcb', power: [{ net: 'VBUS', volts: 5 }] };
  assert.deepEqual(supplyOf(settings), { net: 'VBUS', volts: 5 });
  assert.deepEqual(withSupply(settings, '+3V3', 3.3), { board: 'a.kicad_pcb', power: [{ net: '+3V3', volts: 3.3 }] });
  assert.equal(supplyOf(withSupply(settings, '', 0)), null);
  assert.equal(supplyOf(null), null);
});
