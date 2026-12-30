import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { readDiagram } from '../wokwi.js';
import { netsOf, schematic } from '../desk/schematic.js';
import { CATALOG, isBreadboard, startOf } from '../desk/catalog.js';
import { readCircuit } from '../desk/circuit-text.js';
import { lookOf } from '../wokwi.js';

/** Reads the connections back from the drawn lines alone, as a person would, and compares them with the nets. */
function check(diagram) {
  const { items, nets, box } = schematic(diagram), above = new Map();
  const root = key => { while (above.get(key) !== key) key = above.get(key); return key; };
  const join = (a, b) => { for (const key of [a, b]) if (!above.has(key)) above.set(key, key); above.set(root(a), root(b)); };
  const lines = items.filter(({ kind }) => kind === 'wire').flatMap(({ points }) => points.slice(1).map((b, i) => [points[i], b]));
  for (const [a, b] of lines) assert.ok(a[0] === b[0] || a[1] === b[1], 'a slanted line');
  const on = ([x, y], [[ax, ay], [bx, by]]) => x >= Math.min(ax, bx) && x <= Math.max(ax, bx) && y >= Math.min(ay, by) && y <= Math.max(ay, by);
  const spot = ([x, y]) => `at ${x} ${y}`;
  // An end of one line on another one joins them. Lines that only cross are not joined.
  lines.forEach((one, i) => {
    join(spot(one[0]), spot(one[1]));
    lines.forEach((other, j) => { if (i !== j) for (const end of one) if (on(end, other)) join(spot(end), spot(other[0])); });
  });
  const pins = new Map();
  for (const item of items) {
    for (const [end, x, y] of item.pins ?? []) {
      assert.ok(!pins.has(end), `${end} is drawn twice`);
      pins.set(end, spot([x, y]));
      join(spot([x, y]), spot([x, y]));
      for (const line of lines) if (on([x, y], line)) join(spot([x, y]), spot(line[0]));
    }
    if (['name', 'ground', 'supply'].includes(item.kind)) join(spot([item.x, item.y]), `net ${item.net}`);
    if (item.kind === 'dot') assert.ok(lines.filter(line => on([item.x, item.y], line)).length > 1, 'a dot on nothing');
  }
  const seen = new Map();
  for (const { name, pins: members } of nets) {
    const roots = new Set(members.map(({ id, pin }) => { assert.ok(pins.has(`${id}:${pin}`), `${id}:${pin} is missing`); return root(pins.get(`${id}:${pin}`)); }));
    assert.equal(roots.size, 1, `${name} is drawn in ${roots.size} pieces`);
    const [only] = roots;
    assert.ok(!seen.has(only), `${name} and ${seen.get(only)} are joined in the drawing`);
    seen.set(only, name);
  }
  for (const [end, place] of pins) if (!nets.some(({ pins }) => pins.some(({ id, pin }) => `${id}:${pin}` === end))) assert.ok(!seen.has(root(place)), `${end} is joined to ${seen.get(root(place))}`);
  const count = diagram.parts.filter(({ type }) => !isBreadboard(type) && !['wokwi-text', 'wokwi-junction', 'wokwi-gnd', 'wokwi-vcc'].includes(type)).length;
  assert.equal(items.filter(({ kind }) => kind === 'two' || kind === 'block').length, count);
  assert.ok(Object.values(box).every(Number.isFinite));
  // No line and no other small part runs through a small part, and no two legs share a place.
  const bodies = items.filter(({ kind }) => kind === 'two').map(({ id, pins: [[, ax, ay], [, bx, by]] }) => ({ id, line: [[ax, ay], [bx, by]] }));
  const meet = ([[ax, ay], [bx, by]], [[cx, cy], [dx, dy]], inside) => Math.max(Math.min(ax, bx), Math.min(cx, dx) + inside * (cx !== dx)) < Math.min(Math.max(ax, bx), Math.max(cx, dx) - inside * (cx !== dx)) + 0.5 && Math.max(Math.min(ay, by), Math.min(cy, dy) + inside * (cy !== dy)) < Math.min(Math.max(ay, by), Math.max(cy, dy) - inside * (cy !== dy)) + 0.5;
  bodies.forEach(({ id, line: body }, i) => {
    for (const line of lines) assert.ok(!meet(line, body, 1), `a line runs through ${id}`);
    bodies.forEach((other, j) => assert.ok(i === j || !meet(other.line, body, 1), `${other.id} lies on ${id}`));
  });
  const legs = items.filter(({ kind }) => kind === 'block').flatMap(({ pins }) => pins.map(([, x, y]) => `${x} ${y}`));
  assert.equal(new Set(legs).size, legs.length, 'two legs at one place');
  // Boxes do not lie on each other.
  const blocks = items.filter(({ kind }) => kind === 'block');
  blocks.forEach((a, i) => blocks.slice(i + 1).forEach(b => assert.ok(a.x + a.w < b.x || b.x + b.w < a.x || a.y + a.h < b.y || b.y + b.h < a.y, `${a.id} lies on ${b.id}`)));
  return { items, nets };
}

test('the schematic of every example has exactly the connections of its circuit', () => {
  const folder = new URL('../projects/', import.meta.url);
  let count = 0;
  for (const name of fs.readdirSync(folder)) {
    const file = new URL(`${name}/diagram.json`, folder);
    if (!fs.existsSync(file)) continue;
    check(readDiagram(fs.readFileSync(file, 'utf8')));
    count++;
  }
  assert.ok(count > 8, String(count));
});

test('a LED hangs on its pin as a chain, a loudspeaker stands between the pins of its amplifier', () => {
  const read = text => readCircuit(text).circuit;
  const led = check(read('parts\n  esp ESP32-C3\n  r1 resistor 220\n  l1 LED red\nwires\n  esp.5 - r1.1\n  r1.2 - l1.A\n  l1.C - esp.GND'));
  assert.deepEqual(led.nets.map(({ name, kind }) => [name, kind]), [['IO5', 'signal'], ['r1.2', 'signal'], ['GND', 'ground']]);
  assert.ok(!led.items.some(({ kind }) => kind === 'name'), 'no name is needed');
  const amp = check(read('parts\n  amp MAX98357A\n  s speaker\nwires\n  amp.OUT+ - s.1\n  s.2 - amp.OUT-'));
  assert.equal(amp.items.find(({ kind }) => kind === 'two').turn, 90);
  assert.ok(!amp.items.some(({ kind }) => kind === 'name'));
  check(read('parts\n  d A4988\n  b buzzer\n  s speaker\nwires\n  d.2B - b.1\n  d.2A - b.2\n  d.1A - s.1\n  d.1B - s.2'));
});

test('a net that is drawn in two places has its name at both', () => {
  const { circuit } = readCircuit('parts\n  esp ESP32-C3\n  d DS18B20\n  r1 resistor 4700\nwires\n  esp.4 - d.DQ\n  r1.1 - d.DQ\n  r1.2 - esp.3V3\n  d.VCC - esp.3V3\n  d.GND - esp.GND');
  assert.deepEqual(check(circuit).items.filter(({ kind }) => kind === 'name').map(({ net }) => net), ['IO4', 'IO4']);
});

test('breadboards, loops, open ends and two boards', () => {
  const read = text => { const { circuit, problems } = readCircuit(text); assert.deepEqual(problems, []); return circuit; };
  check(read('parts\n  bb breadboard\n  l LED red\n  r resistor 220\nwires\n  l.A in bb.8t.c\n  r.1 in bb.8t.d\n  r.2 in bb.20t.a\n  l.C in bb.7t.c'));
  check(read('parts\n  a resistor 1\n  b resistor 2\n  c resistor 3\nwires\n  a.1 - b.1\n  b.2 - c.1\n  c.2 - a.2'));
  check(read('parts\n  a resistor 1\n  b LED red\nwires\n  a.1 - a.2'));
  check(read('parts\n  one ESP32-C3\n  two ESP32-S3\nwires\n  one.TX - two.RX\n  one.RX - two.TX\n  one.4 - one.5\n  one.GND - two.GND'));
  check({ parts: [], wires: [] });
  // Parts that nobody has drawn yet have the pins that their wires name.
  check({ parts: [{ id: 'x', type: 'chip-own', attrs: {} }, { id: 'r', type: 'wokwi-resistor', attrs: {} }], wires: [{ from: 'x:P1', to: 'r:1' }] });
});

test('a thousand circuits by chance are drawn with exactly their connections', () => {
  let seed = 7;
  const chance = n => { seed = (seed * 1103515245 + 12345) % 2147483648; return Math.floor(seed / 65536) % n; };
  const often = ['resistor', 'LED', 'button', 'resistor', 'buzzer', 'speaker'].map(word => CATALOG.find(entry => entry.word === word)), any = CATALOG.filter(({ type }) => type !== 'wokwi-text');
  for (let round = 0; round < 1000; round++) {
    const parts = Array.from({ length: 1 + chance(12) }, (_, i) => { const { type } = chance(3) ? often[chance(6)] : any[chance(any.length)]; return { id: `p${i}`, type, attrs: startOf(type) }; });
    const end = () => { const { id, type, attrs } = parts[chance(parts.length)]; if (isBreadboard(type)) return `${id}:${1 + chance(5)}t.${'abcde'[chance(5)]}`; const pins = Object.keys(lookOf(type, attrs).pins); return `${id}:${pins[chance(pins.length)]}`; };
    const wires = Array.from({ length: chance(20) }, () => ({ from: end(), to: end() }));
    try { check({ parts, wires }); } catch (error) { error.message += `\nround ${round}: ${JSON.stringify({ parts: parts.map(({ id, type }) => `${id} ${type}`), wires: wires.map(({ from, to }) => `${from} - ${to}`) })}`; throw error; }
  }
});

test('grounds that no wire joins stay two nets', () => {
  const nets = netsOf({ parts: [{ id: 'a', type: 'wokwi-gnd', attrs: {} }, { id: 'b', type: 'board-esp32-c3-devkitm-1', attrs: {} }, { id: 'r', type: 'wokwi-resistor', attrs: {} }, { id: 'l', type: 'wokwi-led', attrs: {} }], wires: [{ from: 'a:GND', to: 'r:1' }, { from: 'b:GND.1', to: 'l:C' }] });
  assert.equal(new Set(nets.map(({ name }) => name)).size, 2);
});
