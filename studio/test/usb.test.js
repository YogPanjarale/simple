// A XIAO board, which has only the chip's own USB port on its socket: what the page shows.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { createWasmEngine } from '../wasm-engine.js';
import { applySnapshot, createView, serialShown } from '../view.js';

const module = await WebAssembly.compile(fs.readFileSync(new URL('../studio.wasm', import.meta.url)));

/** A diagram with one of the programs of the engine's tests, run for a second. */
async function xiao(program, attrs = {}) {
  const diagram = JSON.stringify({ parts: [{ id: 'esp', type: 'board-xiao-esp32-c3', attrs }], connections: [] });
  const engine = createWasmEngine(module);
  const { parts } = await engine.open({ id: 'own', rom: null, files: [
    { name: 'p/diagram.json', bytes: new TextEncoder().encode(diagram) },
    { name: `p/${program}`, bytes: fs.readFileSync(new URL(`../../engine/crates/esp/fixtures/${program}`, import.meta.url)) },
  ] });
  const usb = new Set(parts.filter(part => part.status === 'chip').map(part => `${part.id} console`));
  const view = createView();
  const run = seconds => {
    for (let t = 0; t < seconds; t += 0.05) { engine.run(0.05); applySnapshot(view, engine.snapshot()); }
    return Object.fromEntries(serialShown(view, usb));
  };
  return { run, send: text => engine.command({ part: 'esp', do: 'send', text }) };
}

const count = (boxes, words) => Object.values(boxes).join('').split(words).length - 1;

test('text that a program prints only over USB appears', async () => {
  const boxes = (await xiao('usbhello-c3.bin')).run(1);
  assert.match(boxes['esp console'], /Hello world!/);
  assert.equal(count(boxes, 'Hello world!'), 1);
});

test('a program that prints on both ports is heard once', async () => {
  const boxes = (await xiao('hello-c3.bin')).run(1);
  assert.match(boxes['monitor console'], /Hello world!/);
  assert.equal(count(boxes, 'Hello world!'), 1);
  assert.equal(count(boxes, 'ESP-ROM:'), 1);
  assert.equal(count(boxes, 'Calling app_main'), 1);
});

test('with the USB port as the monitor, what is typed reaches the program', async () => {
  const board = await xiao('usbecho-c3.bin', { serialInterface: 'USB_SERIAL_JTAG' });
  assert.deepEqual(Object.keys(board.run(1)), ['esp console']);
  board.send('HAL\n');
  assert.match(board.run(0.2)['esp console'], /^HAL$/m);
});
