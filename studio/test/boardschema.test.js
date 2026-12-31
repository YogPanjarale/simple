import assert from 'node:assert/strict';
import test from 'node:test';
import { boardModel, kindOfNet } from '../desk/boardschema.js';
import { layout } from '../desk/schematic.js';
import { drawn } from './drawn.js';

const part = (id, value, pins, footprint = '') => ({ id, value, footprint, pads: pins.map(([name, net, fn = '']) => ({ name, net, function: fn })) });
const shapes = model => Object.fromEntries(model.parts.map(({ id, two, three }) => [id, two?.symbol ?? three ?? 'box']));

const SMALL = { parts: [
  part('U1', 'RP2040', [['1', '+3V3', 'IOVDD'], ['1', '+3V3', 'IOVDD'], ['2', '/LED', 'GPIO0'], ['3', '/SDA', 'GPIO1'], ['4', 'unconnected-(U1-Pad4)', 'GPIO2'], ['5', 'GND', 'GND']]),
  part('J1', 'Conn_01x02', [['1', '/SDA', 'Pin_1'], ['2', 'GND', 'Pin_2']]),
  part('R1', '330', [['1', '/LED'], ['2', 'Net-(D1-A)']]),
  part('D1', 'green', [['1', 'GND', 'K'], ['2', 'Net-(D1-A)', 'A']], 'LED_SMD:LED_0603'),
  part('D2', '1N4148', [['1', '+3V3'], ['2', '/SDA']]),
  part('Q1', '2N3906', [['1', '/SDA', 'B'], ['2', 'GND', 'C'], ['3', '+3V3', 'E']]),
  part('L1', '10u', [['1', '+3V3'], ['2', '/LED']]),
  part('SW1', 'SW_Push', [['1', '/SDA'], ['1', '/SDA'], ['2', 'GND'], ['2', 'GND']]),
  part('H1', 'MountingHole', [['', '']]),
  part('BT1', 'Push_Button_W12mm', [['1', '/LED'], ['2', 'GND']]),
] };

test('symbols come from reference, value and pin names; pins and nets from the pads', () => {
  const model = boardModel(SMALL);
  assert.deepEqual(shapes(model), { U1: 'box', J1: 'connector', R1: 'resistor', D1: 'led', D2: 'diode', Q1: 'pnp', L1: 'inductor', SW1: 'button', BT1: 'button' });
  assert.equal(model.parts[0].id, 'U1', 'the part with most pins stands first');
  assert.deepEqual(model.skipped, ['H1']);
  assert.deepEqual(model.parts.find(({ id }) => id === 'D2').two, { symbol: 'diode', a: '2', b: '1' });
  assert.deepEqual(model.parts[0].pins, ['1', '2', '3', '4', '5']);
  assert.equal(model.parts[0].labels['3'], 'GPIO1');
  assert.deepEqual(model.nets.map(({ name, kind, pins }) => [name, kind, pins.length]).sort(), [['+3V3', 'supply', 4], ['/LED', 'signal', 4], ['/SDA', 'signal', 5], ['GND', 'ground', 6], ['Net-(D1-A)', 'signal', 2]]);
  const { items } = drawn(layout(model));
  assert.equal(items.filter(({ kind }) => kind === 'two' || kind === 'block').length, 9);
});

test('the name of a net says whether it is a supply', () => {
  for (const name of ['GND', 'AGND', 'PGND', '/GND', 'VSS', 'GND_ISO']) assert.equal(kindOfNet(name), 'ground', name);
  for (const name of ['+3V3', '+5V', '+BATT', 'VCC', 'VDD_IO', 'VBUS', '3V3', '5V', '1V1', 'VIN']) assert.equal(kindOfNet(name), 'supply', name);
  for (const name of ['SDA', '/LED', 'VSYNC', 'Net-(R1-Pad2)', 'D5']) assert.equal(kindOfNet(name), 'signal', name);
});

test('boards by chance are drawn with exactly their connections, and large ones quickly', () => {
  let seed = 3;
  const chance = n => { seed = (seed * 1103515245 + 12345) % 2147483648; return Math.floor(seed / 65536) % n; };
  const made = (count, nets) => {
    const net = () => (chance(8) ? `N${chance(nets)}` : ['GND', '+3V3', ''][chance(3)]);
    return { parts: Array.from({ length: count }, (_, i) => {
      const ref = ['R', 'C', 'D', 'U', 'J', 'Q'][chance(6)], pins = ref === 'U' ? 4 + chance(40) : ref === 'J' ? 1 + chance(8) : ref === 'Q' ? 3 : 2;
      return part(`${ref}${i}`, 'x', Array.from({ length: pins }, (_, n) => [String(n + 1), net(), ref === 'Q' ? 'BCE'[n] : '']));
    }) };
  };
  for (let round = 0; round < 200; round++) {
    const model = boardModel(made(1 + chance(40), 3 + chance(30)));
    try { drawn(layout(model)); } catch (error) { error.message += `\nround ${round}`; throw error; }
  }
  const model = boardModel(made(600, 500)), from = performance.now();
  layout(model);
  assert.ok(performance.now() - from < 1000, 'a board with 600 parts takes more than a second');
});
