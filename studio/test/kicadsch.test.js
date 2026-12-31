import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { readDiagram } from '../wokwi.js';
import { netsOf } from '../desk/schematic.js';
import { fileName, kicadSchematic } from '../desk/kicadsch.js';
import { readCircuit } from '../desk/circuit-text.js';
import { CATALOG, isBreadboard, startOf } from '../desk/catalog.js';
import { lookOf } from '../wokwi.js';

/** A small reader of s-expressions, so that no KiCad is needed here. */
function read(text) {
  const tokens = text.match(/"(?:\\.|[^"\\])*"|[()]|[^\s()"]+/g);
  let at = 0;
  const next = () => {
    const token = tokens[at++];
    if (token !== '(') { assert.notEqual(token, ')'); return token.startsWith('"') ? JSON.parse(token) : token; }
    const list = [];
    while (tokens[at] !== ')') { assert.ok(at < tokens.length, 'a list is not closed'); list.push(next()); }
    at++;
    return list;
  };
  const whole = next();
  assert.equal(at, tokens.length);
  return whole;
}
const all = (node, key) => node.filter(child => Array.isArray(child) && child[0] === key);
const one = (node, key) => all(node, key)[0];
const spot = (x, y) => `${(+x).toFixed(3)} ${(+y).toFixed(3)}`;

/** The connections of a file as KiCad makes them: ends that meet, junctions, labels and power symbols. */
function connections(text) {
  const file = read(text), above = new Map();
  assert.equal(file[0], 'kicad_sch');
  const root = key => { if (!above.has(key)) above.set(key, key); while (above.get(key) !== key) key = above.get(key); return key; };
  const join = (a, b) => { above.set(root(a), root(b)); };
  const library = new Map(all(one(file, 'lib_symbols'), 'symbol').map(symbol => [symbol[1], symbol]));
  const wires = all(file, 'wire').map(wire => all(one(wire, 'pts'), 'xy').map(([, x, y]) => [+x, +y]));
  for (const [a, b] of wires) {
    assert.ok(a[0] === b[0] || a[1] === b[1], 'a slanted line');
    join(spot(...a), spot(...b));
  }
  for (const junction of all(file, 'junction')) {
    const [, x, y] = one(junction, 'at');
    for (const [[ax, ay], [bx, by]] of wires) if (+x >= Math.min(ax, bx) && +x <= Math.max(ax, bx) && +y >= Math.min(ay, by) && +y <= Math.max(ay, by)) join(spot(x, y), spot(ax, ay));
  }
  const pins = new Map(), ids = new Set(), held = new Set();
  for (const label of all(file, 'label')) {
    const [, x, y] = one(label, 'at');
    join(spot(x, y), `name ${label[1]}`);
    held.add(spot(x, y));
  }
  for (const symbol of all(file, 'symbol')) {
    const lib = library.get(one(symbol, 'lib_id')[1]);
    assert.ok(lib, `no symbol ${one(symbol, 'lib_id')[1]}`);
    const [, x, y, angle] = one(symbol, 'at'), turn = (+angle * Math.PI) / 180, flip = one(symbol, 'mirror') ? -1 : 1;
    const property = name => all(symbol, 'property').find(entry => entry[1] === name)?.[2];
    const reference = property('Reference'), path = one(one(one(symbol, 'instances'), 'project'), 'path');
    assert.equal(one(path, 'reference')[1], reference);
    assert.ok(/\d$/.test(reference), `${reference} is not numbered`);
    assert.ok(!ids.has(reference), `${reference} twice`);
    ids.add(reference);
    for (const unit of all(lib, 'symbol')) for (const pin of all(unit, 'pin')) {
      const [, px, py] = one(pin, 'at'), down = +py * flip;
      const place = spot(+x + (+px * Math.cos(turn) - down * Math.sin(turn)), +y - (+px * Math.sin(turn) + down * Math.cos(turn)));
      held.add(place);
      if (reference.startsWith('#PWR')) join(place, `name ${property('Value')}`);
      else if (!reference.startsWith('#')) {
        const end = `${reference}.${one(pin, 'number')[1]}`;
        assert.ok(!pins.has(end), `${end} twice`);
        pins.set(end, place);
      }
    }
  }
  for (const [a, b] of wires) for (const end of [a, b]) assert.ok(held.has(spot(...end)) || wires.filter(([c, d]) => [c, d].some(other => spot(...other) === spot(...end))).length > 1 || all(file, 'junction').some(junction => spot(one(junction, 'at')[1], one(junction, 'at')[2]) === spot(...end)), `a line ends at nothing, ${spot(...end)}`);
  for (const cross of all(file, 'no_connect')) {
    const [, x, y] = one(cross, 'at');
    assert.ok([...pins.values()].includes(spot(x, y)), 'a cross on nothing');
    assert.ok(!wires.some(ends => ends.some(end => spot(...end) === spot(x, y))), 'a cross on a line');
  }
  // Every end lies on KiCad's grid of 1.27 mm.
  for (const value of [...wires.flat(2), ...[...pins.values()].flatMap(place => place.split(' ').map(Number))]) assert.ok(Math.abs(value / 1.27 - Math.round(value / 1.27)) < 1e-3, `off the grid: ${value}`);
  const nets = new Map();
  for (const [end, place] of pins) {
    const key = root(place);
    if (!nets.has(key)) nets.set(key, []);
    nets.get(key).push(end);
  }
  return [...nets.values()].filter(net => net.length > 1).map(net => net.sort().join(' ')).sort();
}

function check(diagram) {
  const { text, pins } = kicadSchematic(diagram, { name: 'test' });
  const ours = netsOf(diagram).map(net => [...new Set(net.pins.map(({ id, pin }) => { const at = pins.get(`${id}:${pin}`); assert.ok(at, `${id}:${pin} is not in the file`); return at.join('.'); }))])
    .filter(net => net.length > 1).map(net => net.sort().join(' ')).sort();
  assert.deepEqual(connections(text), ours);
  assert.equal(kicadSchematic(structuredClone(diagram), { name: 'test' }).text, text, 'the same circuit gives another file');
  return { text, pins };
}

const circuit = text => { const { circuit: made, problems } = readCircuit(text); assert.deepEqual(problems, []); return made; };

test('every example is written with exactly its connections', () => {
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

test('references, values, footprints and pin numbers', () => {
  const { text, pins } = check(circuit('parts\n  esp ESP32-C3\n  r1 resistor 220\n  led1 LED red\n  c capacitor 10u\n  u NE555\n  bb breadboard\nwires\n  led1.A in bb.8t.c\n  r1.2 in bb.8t.d\n  esp.5 - r1.1\n  led1.C - esp.GND\n  u.VCC - esp.5V\n  u.GND - esp.GND\n  c.1 - u.THRES\n  c.2 - esp.GND'));
  assert.deepEqual([pins.get('led1:A'), pins.get('led1:C'), pins.get('u:VCC'), pins.get('u:THRES'), pins.get('c:1'), pins.get('esp:5')], [['led1', '2'], ['led1', '1'], ['u1', '8'], ['u1', '6'], ['c1', '1'], ['esp1', '5']]);
  for (const words of ['(property "Value" "220"', 'R_Axial_DIN0207', 'LED_THT:LED_D5.0mm', 'Package_DIP:DIP-8_W7.62mm', 'C_Disc_D5.0mm', '"simple:PWR_GND"', '"simple:PWR_FLAG"']) assert.ok(text.includes(words), words);
  assert.ok(!text.includes('breadboard'));
  assert.match(text, /\(uuid "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-8[0-9a-f]{3}-[0-9a-f]{12}"\)/);
  assert.equal([...text.matchAll(/\(uuid "([^"]*)"\)/g)].filter(([, id]) => !/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(id)).length, 0);
  assert.equal(fileName('A/B: test'), 'AB test.kicad_sch');
});

test('circuits by chance are written with exactly their connections', () => {
  let seed = 11;
  const chance = n => { seed = (seed * 1103515245 + 12345) % 2147483648; return Math.floor(seed / 65536) % n; };
  const often = ['resistor', 'LED', 'button', 'resistor', 'buzzer', 'speaker'].map(word => CATALOG.find(entry => entry.word === word)), any = CATALOG.filter(({ type }) => type !== 'wokwi-text');
  for (let round = 0; round < 300; round++) {
    const parts = Array.from({ length: 1 + chance(12) }, (_, i) => { const { type } = chance(3) ? often[chance(6)] : any[chance(any.length)]; return { id: `p${i}`, type, attrs: startOf(type) }; });
    const end = () => { const { id, type, attrs } = parts[chance(parts.length)]; if (isBreadboard(type)) return `${id}:${1 + chance(5)}t.${'abcde'[chance(5)]}`; const names = Object.keys(lookOf(type, attrs).pins); return `${id}:${names[chance(names.length)]}`; };
    const wires = Array.from({ length: chance(22) }, () => ({ from: end(), to: end() }));
    try { check({ parts, wires }); } catch (error) { error.message += `\nround ${round}: ${JSON.stringify({ parts: parts.map(({ id, type }) => `${id} ${type}`), wires: wires.map(({ from, to }) => `${from} - ${to}`) })}`; throw error; }
  }
});
