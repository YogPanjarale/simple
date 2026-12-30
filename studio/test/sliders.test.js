import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';

import { createWasmEngine } from '../wasm-engine.js';
import { addSlider, controlsOf } from '../sliders.js';

const bytes = name => fs.readFileSync(fileURLToPath(new URL(name, import.meta.url)));
const module = await WebAssembly.compile(bytes('../studio.wasm'));

/** Just enough of a page for a row with a slider. */
function element(tag) {
  const attributes = new Map(), listeners = new Map(), children = [];
  return {
    tag, children, textContent: '',
    append: child => children.push(child),
    setAttribute: (name, value) => attributes.set(name, String(value)),
    getAttribute: name => attributes.get(name) ?? null,
    addEventListener: (name, listener) => listeners.set(name, [...(listeners.get(name) ?? []), listener]),
    fire(name) { for (const listener of listeners.get(name) ?? []) listener({}); },
  };
}

async function withDocument(run) {
  globalThis.document = { createElement: element, activeElement: null };
  globalThis.requestAnimationFrame = frame => frame();
  try { await run(); } finally { delete globalThis.document; delete globalThis.requestAnimationFrame; }
}

/** The rows of the sliders for what the engine shows, by part and command. */
function rows(engine, states) {
  const page = element('div');
  const sliders = new Map(controlsOf(states).map(control => {
    const { row, show } = addSlider(page, control, (part, action, value) => engine.command({ part, do: action, value }));
    const [name, input, output] = row.children;
    return [`${control.id} ${control.do}`, { control, name, input, output, show }];
  }));
  return { page, sliders };
}

test('the sensors of a KiCad board get sliders, and moving one changes the board', () => withDocument(async () => {
  const engine = createWasmEngine(module);
  await engine.open({ id: 'weather', files: [{ name: 'weather.kicad_pcb', bytes: bytes('fixtures/weather.kicad_pcb') }], rom: null });
  engine.run(0.001);
  const before = engine.snapshot().parts;
  const { sliders } = rows(engine, before);
  assert.deepEqual([...sliders.keys()].sort(), ['TH1 temp', 'U2 humidity', 'U2 pressure', 'U2 temperature']);

  const { name, input, output } = sliders.get('U2 temperature');
  assert.equal(name.textContent, 'U2, temperature');
  assert.equal(output.textContent, '25 °C');
  assert.deepEqual([input.type, input.min, input.max, input.step], ['range', -40, 85, 0.1]);
  input.value = '31.5';
  input.fire('input');
  assert.equal(output.textContent, '31.5 °C');
  assert.equal(input.getAttribute('aria-valuetext'), '31.5 °C');
  assert.equal(engine.snapshot().parts.U2.temperature, 31.5);

  // The thermistor is a real resistance: its divider moves with the slider.
  const thermistor = sliders.get('TH1 temp');
  thermistor.input.value = '60';
  thermistor.input.fire('input');
  assert.equal(engine.snapshot().parts.TH1.temp, 60);
  assert.ok(engine.snapshot().parts.TH1.ohm < before.TH1.ohm / 2);
}));

test('a slider follows the board, but not while it is in use', () => withDocument(() => {
  const page = element('div');
  const { row, show } = addSlider(page, { id: 'BT1', do: 'soc', label: 'charge', min: 0, max: 1, step: 0.01, unit: 'of full', value: 1 }, () => {});
  const [, input, output] = row.children;
  show(0.7999999231);
  assert.deepEqual([input.value, output.textContent], [0.7999999231, '0.8 of full']);
  globalThis.document.activeElement = input;
  show(0.5);
  assert.equal(output.textContent, '0.8 of full');
  globalThis.document.activeElement = null;
  input.fire('pointerdown');
  show(0.5);
  assert.equal(output.textContent, '0.8 of full');
  input.fire('pointerup');
  show(0.5);
  assert.equal(output.textContent, '0.5 of full');
}));

test('light is set by its power of ten', () => withDocument(() => {
  const sent = [];
  const { row } = addSlider(element('div'), { id: 'M1', do: 'lux', label: 'light', min: 0.1, max: 100000, step: 0.05, unit: 'lux', value: 500, powers: true }, (...command) => sent.push(command));
  const [, input, output] = row.children;
  assert.deepEqual([input.min, input.max, output.textContent], [-1, 5, '500 lux']);
  input.value = '3';
  input.fire('input');
  assert.deepEqual(sent, [['M1', 'lux', 1000]]);
}));
