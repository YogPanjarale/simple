import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { hole, holes, knobAngle, knobPlace, litPath, needsRom, pickFiles, plan, readDiagram, route, tomlFirmware, wanted } from '../wokwi.js';
import { bands } from '../looks.js';
import { PROJECTS } from '../projects.js';

const file = (name, content = 'x') => ({ name, bytes: new TextEncoder().encode(content) });
const DIAGRAM = file('p/diagram.json', '{"parts":[{"id":"esp","type":"board-esp32-c3-devkitm-1"}],"connections":[]}');
const pick = (...names) => pickFiles([DIAGRAM, ...names.map(name => (typeof name === 'string' ? file(name) : name))]);

test('the program is found among the files of a project', () => {
  assert.equal(pick('p/app.elf', 'p/app.bin').program.name, 'p/app.bin');
  assert.equal(pick('sketch.ino.bin', 'sketch.ino.merged.bin', 'sketch.ino.bootloader.bin', 'sketch.ino.partitions.bin').program.name, 'sketch.ino.merged.bin');
  assert.equal(pick('blink.uf2', 'blink.elf').program.name, 'blink.uf2');
  assert.equal(pick(file('p/wokwi.toml', '[wokwi]\nversion = 1\nfirmware = "build/two.bin"\n'), 'p/build/one.bin', 'p/build/two.bin').program.name, 'p/build/two.bin');
  // Chosen one by one, files come without their folders.
  assert.equal(pick(file('wokwi.toml', "firmware = '.pio/build/esp32/firmware.bin'"), 'firmware.bin', 'other.bin').program.name, 'firmware.bin');
  const flasher = file('p/build/flasher_args.json', '{"app":{"offset":"0x10000","file":"hello.bin"}}');
  assert.equal(pick(file('p/wokwi.toml', "firmware = 'build/flasher_args.json'"), flasher, 'p/build/hello.bin', 'p/build/bootloader/bootloader.bin', 'p/build/partition_table/partition-table.bin').program.name, 'p/build/hello.bin');
  assert.equal(tomlFirmware('[wokwi]\n# firmware = "no.bin"\nelf = "a.elf"\nfirmware="yes.bin"'), 'yes.bin');
  assert.equal(tomlFirmware('[wokwi]'), null);
});

test('what is missing is said in words', () => {
  assert.match(pick('main.cpp').problem, /main\.cpp is source code.*does not compile.*\.bin, \.elf or \.uf2/);
  assert.match(pick('main.py').problem, /source code/);
  assert.match(pick().problem, /program is missing/);
  assert.match(pick('a.bin', 'b.bin').problem, /more than one program: a, b/);
  assert.match(pick(file('wokwi.toml', 'firmware = "build/app.bin"')).problem, /asks for build\/app\.bin/);
  assert.match(pickFiles([file('a.bin')]).problem, /no diagram\.json/);
  assert.match(pickFiles([file('p.zip')]).problem, /Unpack it/);
  assert.match(pickFiles([file('diagram.json', '{')]).problem, /cannot be read/);
  assert.match(pickFiles([file('diagram.json', '{"a":1}')]).problem, /no parts/);
  // The drawing is there although the program is not.
  assert.equal(pick('main.cpp').diagram.parts.length, 1);
  assert.equal(pick('main.cpp').program, null);
});

test('of a dropped folder only useful files are kept', () => {
  for (const name of ['p/diagram.json', 'p/wokwi.toml', 'p/src/main.cpp', 'p/build/app.bin', 'p/build/flasher_args.json']) assert.ok(wanted(name), name);
  for (const name of ['p/package.json', 'p/readme.md', 'p/build/app.map', 'p/build/x.obj']) assert.ok(!wanted(name), name);
});

test('holes of the breadboards', () => {
  assert.equal(holes('wokwi-breadboard').length, 63 * 10 + 4 * 50);
  assert.equal(holes('wokwi-breadboard-half').length, 30 * 10 + 4 * 25);
  assert.equal(holes('wokwi-breadboard-mini').length, 170);
  for (const type of ['wokwi-breadboard', 'wokwi-breadboard-half', 'wokwi-breadboard-mini']) {
    assert.ok(holes(type).every(h => h && h[0] > 3 && h[1] > 3), type);
    assert.equal(new Set(holes(type).map(h => h.map(n => n.toFixed(2)).join())).size, holes(type).length, 'no two in one place');
  }
  const [x, y] = hole('wokwi-breadboard-half', '1t.a');
  const near = (a, b) => assert.ok(Math.abs(a - b) < 1e-9, `${a} ${b}`);
  near(hole('wokwi-breadboard-half', '4t.a')[0] - x, 3 * 9.6);
  near(hole('wokwi-breadboard-half', '1t.e')[1] - y, 4 * 9.6);
  near(hole('wokwi-breadboard-half', '1b.f')[1] - y, 7 * 9.6);
  for (const wrong of ['1t.f', '1b.a', '31t.a', '0t.a', 'tp.26', 'xx.1', '1t', '1t.ab', '01t.a']) assert.equal(hole('wokwi-breadboard-half', wrong), null, wrong);
  assert.equal(hole('wokwi-breadboard-mini', 'tp.1'), null);
});

test('wires bend as the diagram says', () => {
  assert.deepEqual(route([0, 0], [30, 20], ['v10', 'h30']), [[0, 0], [0, 10], [30, 10], [30, 20]]);
  assert.deepEqual(route([0, 0], [30, 20], ['v10', '*', 'v-5']), [[0, 0], [0, 10], [30, 10], [30, 15], [30, 20]]);
  // After the star the last move is the one at the end of the wire.
  assert.deepEqual(route([0, 0], [30, 20], ['*', 'h-7', 'v-5']), [[0, 0], [23, 0], [23, 15], [30, 15], [30, 20]]);
  assert.deepEqual(route([0, 0], [30, 0], []), [[0, 0], [30, 0]]);
  assert.deepEqual(route([0, 0], [30, 20], []), [[0, 0], [30, 0], [30, 20]]);
  assert.deepEqual(route([0, 0], [5, 0], ['nonsense', 'h5']), [[0, 0], [5, 0]]);
});

test('parts turn around their middle and sit in their holes', () => {
  const button = { id: 'b', type: 'wokwi-pushbutton', left: 100, top: 50, rotate: 90 };
  const drawing = parts => plan(readDiagram(JSON.stringify({ parts, connections: [['b:1.l', 'j:J', 'red', []]] })));
  const turned = drawing([button, { id: 'j', type: 'wokwi-junction', left: 0, top: 0 }]);
  // The left side of 67 by 45 looks up now: 13 from the top becomes 13 from the right.
  assert.deepEqual(turned.wires[0].points[0], [100 + 33.5 + 9.5, 50 + 22.5 - 33.5]);

  const placed = plan(readDiagram(JSON.stringify({
    parts: [{ id: 'bb', type: 'wokwi-breadboard-mini', left: 10, top: 20 }, { id: 'l', type: 'wokwi-led', left: 0, top: 0 }],
    connections: [['l:A', 'bb:4t.b', '', ['$bb']], ['l:C', 'bb:3t.b', '', ['$bb']]],
  })));
  assert.equal(placed.wires.length, 0, 'a plugged pin is no wire');
  const led = placed.parts[0], target = hole('wokwi-breadboard-mini', '4t.b');
  assert.ok(Math.abs(led.x + led.pins.A[0] - 10 - target[0]) < 0.5 && Math.abs(led.y + led.pins.A[1] - 20 - target[1]) < 0.01);
});

test('unknown parts, pins and text still get a place', () => {
  const { parts, wires, box } = plan(readDiagram(JSON.stringify({
    parts: [{ id: 's', type: 'wokwi-servo', left: 0, top: 0 }, { id: 'esp', type: 'board-esp32-c3-devkitm-1', left: 200, top: 0 }, { id: 't', type: 'wokwi-text', attrs: { text: 'Hi\nthere' } }, { id: 'c', type: 'constructor' }],
    connections: [['s:PWM', 'esp:4', 'orange', []], ['s:GND', 'esp:GND.77', 'javascript:x', []], ['esp:TX', '$serialMonitor:RX', '', []], 'nonsense'],
  })));
  assert.deepEqual(parts.map(p => p.shape), ['unknown', 'controller', 'text', 'unknown']);
  assert.deepEqual(wires.map(w => w.color), ['orange', 'green']);
  assert.ok(Object.values(box).every(Number.isFinite));
  assert.ok(plan(readDiagram('{"parts":[],"connections":[]}')).box.w > 0);
});

test('the examples: every wire is drawn, plugged parts meet their holes', () => {
  for (const project of PROJECTS.filter(p => p.wokwi)) {
    const files = project.files.map(name => ({ name, bytes: fs.readFileSync(new URL(`../${name}`, import.meta.url)) }));
    const { diagram, program, problem } = pickFiles(files);
    assert.equal(problem, null, project.id);
    assert.ok(project.files.includes(program.name));
    assert.equal(needsRom(diagram), project.needsRom);
    const before = new Map(diagram.parts.map(p => [p.id, p]));
    const { parts, wires } = plan(diagram);
    assert.ok(parts.every(p => p.shape !== 'unknown'));
    for (const part of parts) assert.ok(Math.hypot(part.x - before.get(part.id).left, part.y - before.get(part.id).top) < 1, part.id);
    const expected = diagram.wires.filter(w => !w.path.includes('$bb') && !`${w.from}${w.to}`.includes('$serialMonitor'));
    assert.equal(wires.length, expected.length);
    // Straight wires only: a slope would mean that a bend misses its hole.
    for (const { points, title } of wires) points.slice(1).forEach((p, i) => assert.ok(Math.min(Math.abs(p[0] - points[i][0]), Math.abs(p[1] - points[i][1])) < 0.6, title));
  }
});

test('small helpers of the drawing', () => {
  const rgb = new Uint8Array(4 * 2 * 3);
  for (const pixel of [1, 2, 4]) rgb[pixel * 3] = 255;
  assert.equal(litPath(rgb, 4, 2), 'M1 0h2v1h-2zM0 1h1v1h-1z');
  assert.equal(knobAngle(0.5), 0);
  for (const at of [0.1, 0.5, 0.9]) {
    const angle = (knobAngle(at) * Math.PI) / 180;
    assert.ok(Math.abs(knobPlace(Math.sin(angle), -Math.cos(angle)) - at) < 1e-9);
  }
  assert.deepEqual(bands('220'), ['#d12f2f', '#d12f2f', '#7a4a21']);
  assert.deepEqual(bands('4.7k'), ['#f1d32b', '#8a4fd3', '#d12f2f']);
  assert.deepEqual(bands('1M'), ['#7a4a21', '#1b1b1b', '#2f9e44']);
  assert.deepEqual(bands('x'), []);
});
