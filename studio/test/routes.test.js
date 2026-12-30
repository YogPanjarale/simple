// Wires that nobody has laid go around the parts; all others stay where they were put.
import assert from 'node:assert/strict';
import test from 'node:test';

import { readCircuit, toDiagram } from '../desk/circuit-text.js';
import { crosses, layWires } from '../routes.js';
import { plan, readDiagram } from '../wokwi.js';

const straight = points => points.every(([x, y], i) => !i || Math.abs(x - points[i - 1][0]) < 0.01 || Math.abs(y - points[i - 1][1]) < 0.01);

test('A wire goes around a part, begins and ends on its pins', () => {
  const [way] = layWires([{ from: [0, 10.4], to: [300, 12.6] }], [[100, -50, 200, 60]]);
  assert.deepEqual([way[0], way.at(-1)], [[0, 10.4], [300, 12.6]]);
  assert.ok(!crosses(way, [[100, -50, 200, 60]]) && straight(way), JSON.stringify(way));
});

test('Two wires with the same way lie side by side', () => {
  const box = [100, -50, 200, 60], [a, b] = layWires([{ from: [0, 10], to: [300, 10] }, { from: [0, 20], to: [300, 20] }], [box]);
  const level = way => Math.max(...way.map(([, y]) => Math.abs(y - 5)));
  assert.notEqual(level(a), level(b));
});

test('A wire that is laid stays', () => {
  const points = [[0, 10], [300, 10]];
  assert.deepEqual(layWires([{ from: [0, 10], to: [300, 10], points }], [[100, -50, 200, 60]])[0], points);
});

test('A circuit written without places has no wire over a part', () => {
  const text = 'circuit Warm\nparts\n  pico Pico\n  r1 resistor 4700\n  r2 resistor 220\n  t1 wokwi-ds18b20\n  led LED red\nwires\n  pico.3V3 - r1.1\n  r1.2 - t1.DQ\n  pico.GP15 - t1.DQ\n  t1.VCC - pico.3V3\n  t1.GND - pico.GND.1\n  pico.GP2 - r2.1\n  r2.2 - led.A\n  led.C - pico.GND.2\n';
  const { circuit, problems } = readCircuit(text);
  assert.deepEqual(problems, []);
  const { wires, parts } = plan(readDiagram(JSON.stringify(toDiagram(circuit))));
  for (const { title, points } of wires) {
    // Out of its own part a wire may lead over the edge.
    const others = parts.filter(({ id }) => !title.split(' to ').some(end => end.startsWith(`${id}:`)));
    assert.ok(straight(points), title);
    assert.ok(!crosses(points, others.map(({ x, y, size: [w, h] }) => [x, y, x + w, y + h])), `${title}: ${JSON.stringify(points)}`);
  }
});
