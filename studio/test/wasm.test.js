import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { createWasmEngine } from '../wasm-engine.js';
import { createHost } from '../host.js';
import { boardModel } from '../desk/boardschema.js';
import { layout } from '../desk/schematic.js';
import { drawn } from './drawn.js';

const studio = path.resolve(fileURLToPath(new URL('..', import.meta.url)));
const module = await WebAssembly.compile(fs.readFileSync(path.join(studio, 'studio.wasm')));
// Neither is part of the project: the ROM belongs to its maker, and the native test writes its result.
const optional = file => (fs.existsSync(file) ? fs.readFileSync(file) : null);
const rom = optional(path.join(studio, '../engine/crates/rp2/rom/rp2040-b2.elf'));
const native = optional(path.join(studio, 'target/native-snapshot.json'));
const needsRom = { skip: rom ? false : 'the RP2040 boot ROM is not there' };

function project(id, withRom = true) {
  const firmware = { 'esp-serial': 'hello-c3.bin', 'led-button': 'hello_gpio_irq.elf', display: 'handheld.elf' }[id];
  const files = ['board.txt', 'project.json', firmware].map(name => ({
    name: `projects/${id}/${name}`,
    bytes: fs.readFileSync(path.join(studio, 'projects', id, name)),
  }));
  return { id, files, rom: withRom && id !== 'esp-serial' ? rom : null };
}

function serial(snapshot) {
  return (snapshot.serial ?? []).map(line => line.text).join('');
}

async function buttonSnapshot() {
  const engine = createWasmEngine(module);
  await engine.open(project('led-button'));
  engine.run(1.2);
  engine.snapshot();
  engine.command({ part: 'SW1', do: 'press' });
  const pressed = engine.snapshot();
  assert.equal(pressed.parts.SW1.closed, true);
  assert.ok(pressed.parts.D1.amps > 0.001);
  engine.run(0.08);
  engine.command({ part: 'SW1', do: 'release' });
  engine.run(0.08);
  return engine.snapshot();
}

test('native and wasm snapshots agree, and the button reaches firmware', {
  skip: rom && native ? false : 'needs the RP2040 boot ROM and the result of the native test',
}, async () => {
  const expected = JSON.parse(native);
  const wasm = await buttonSnapshot();
  assert.equal(serial(expected), 'GPIO 2 EDGE_FALL\r\nGPIO 2 EDGE_RISE\r\n');
  assert.equal(serial(wasm), serial(expected));
  assert.deepEqual(wasm, expected);
});

test('broken input reports an error and the next project opens', async () => {
  const engine = createWasmEngine(module);
  await assert.rejects(engine.open({
    id: 'esp-serial',
    files: [{ name: 'board.txt', bytes: new TextEncoder().encode('this is not a circuit') }],
    rom: null,
  }), /board|circuit|part/i);
  await engine.open(project('esp-serial'));
  engine.run(0.001);
  assert.equal(engine.snapshot().t, 0.001);
  await assert.rejects(createWasmEngine(module).open(project('led-button', false)), /needs the RP2040 boot ROM/);
});

test('ESP32-C3 firmware emits serial text through the wasm handoff', async () => {
  const engine = createWasmEngine(module);
  const describe = await engine.open(project('esp-serial'));
  assert.ok(describe.parts.some(part => part.id === 'U1' && part.status === 'chip'));
  engine.run(1);
  assert.match(serial(engine.snapshot()), /Hello world!\r\n/);
});

test('I2C display pixels survive the wasm handoff', needsRom, async () => {
  const engine = createWasmEngine(module);
  await engine.open(project('display'));
  for (let i = 0; i < 10; i++) engine.run(0.005);
  engine.snapshot();
  const screen = engine.screen('M1');
  assert.equal(screen.width, 128);
  assert.equal(screen.height, 64);
  assert.equal(screen.rgb.length, 128 * 64 * 3);
  let lit = 0;
  for (let i = 0; i < screen.rgb.length; i += 3) if (screen.rgb[i] > 100) lit++;
  assert.equal(lit, 192);
});

test('the worker host drives the real engine and reports measured pace', async () => {
  const posts = [];
  let time = 0, tick = null;
  const handle = createHost({
    makeEngine: () => createWasmEngine(module),
    post: message => posts.push(message),
    now: () => time,
    every: fn => { tick = fn; return 1; },
    cancel: () => { tick = null; },
  });
  await handle({ type: 'open', session: 1, project: project('esp-serial') });
  assert.equal(posts.at(-1).type, 'opened');
  assert.equal(posts.at(-1).demo, false);
  await handle({ type: 'run', session: 1 });
  time += 16;
  tick();
  const snapshot = posts.at(-1);
  assert.equal(snapshot.type, 'snapshot');
  assert.ok(Math.abs(snapshot.snapshot.t - 0.016) < 1e-9);
  assert.deepEqual(snapshot.pace, { real: 0.016, factor: 1 });
  await handle({ type: 'pause', session: 1 });
  assert.equal(tick, null);
});

test('the new samples of a speaker come with their rate, each only once', async () => {
  const text = 'V1 3.3V Symbol=Simulation_SPICE:VDC: 1=A 2=GND\nLS1 8R Symbol=Device:Speaker Sim.Params=w=2: 1=A 2=GND';
  const engine = createWasmEngine(module);
  const encode = words => new TextEncoder().encode(words);
  await engine.open({ id: 'own', files: [{ name: 'board.txt', bytes: encode(text) }, { name: 'project.json', bytes: encode('{}') }], rom: null });
  engine.run(0.01);
  const first = engine.sound('LS1');
  assert.deepEqual([first.rate, first.samples.length], [48000, 480]);
  assert.ok(first.samples.some(sample => Math.abs(sample) > 0.01));
  engine.run(0.005);
  assert.equal(engine.sound('LS1').samples.length, 240);
  assert.equal(engine.sound('V1'), null);
});

test('the schematic of a KiCad board has exactly the connections of its pads, and is laid out quickly', async () => {
  for (const name of ['console/console.kicad_pcb', 'musickit/music-kit.kicad_pcb']) {
    const engine = createWasmEngine(module);
    const described = await engine.open({ id: 'own', files: [{ name: path.basename(name), bytes: fs.readFileSync(path.join(studio, '../engine/crates/board/fixtures', name)) }], rom: null });
    const { pcb } = described.describe ?? described;
    const from = performance.now(), model = boardModel(pcb), plan = layout(model), took = performance.now() - from;
    assert.ok(took < 1000, `${name}: ${took} ms`);
    drawn(plan);
    assert.equal(plan.items.filter(({ kind }) => kind === 'two' || kind === 'block').length + model.skipped.length, pcb.parts.length);
    console.log(`${name}: ${model.parts.length} instances, ${model.nets.length} nets, ${took.toFixed(1)} ms, sheet ${Math.round(plan.box.w)} x ${Math.round(plan.box.h)}, ${model.parts.map(part => `${part.id}:${part.two?.symbol ?? part.three ?? 'box'}`).join(' ')}`);
  }
});
