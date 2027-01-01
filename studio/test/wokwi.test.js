import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { SLIDERS, cardFiles, clockStarts, hole, holes, keypadKeys, knobAngle, knobPlace, litPath, needsRom, pickFiles, plan, readDiagram, route, tomlFirmware, wanted, pixelPlace, scriptFiles, standsAlone } from '../wokwi.js';
import { SHAPES, bands, lcdRows } from '../looks.js';
import { drawBench } from '../bench.js';
import { pinText } from '../desk/schematic.js';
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
    parts: [{ id: 's', type: 'wokwi-not-a-part', left: 0, top: 0 }, { id: 'esp', type: 'board-esp32-c3-devkitm-1', left: 200, top: 0 }, { id: 't', type: 'wokwi-text', attrs: { text: 'Hi\nthere' } }, { id: 'c', type: 'constructor' }],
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
    // Only a circuit without a controller has no program.
    assert.ok(program ? project.files.includes(program.name) : standsAlone(diagram), project.id);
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

const SENSORS = ['wokwi-servo', 'wokwi-hc-sr04', 'wokwi-dht22', 'wokwi-membrane-keypad'];
const lay = parts => plan(readDiagram(JSON.stringify({ parts, connections: [] }))).parts;

/** Just enough of a browser's document to draw into. */
function element(tag) {
  const attributes = new Map(), classes = new Set(), listeners = new Map(), children = [];
  return {
    tag, children, classes, style: {}, textContent: '',
    get lastChild() { return children.at(-1); },
    setAttribute: (name, value) => attributes.set(name, String(value)),
    getAttribute: name => attributes.get(name) ?? null,
    append: child => children.push(child),
    classList: { add: name => classes.add(name), toggle: (name, on) => (on ? classes.add(name) : classes.delete(name)) },
    addEventListener: (name, listener) => listeners.set(name, [...(listeners.get(name) ?? []), listener]),
    fire(name, event = {}) { for (const listener of listeners.get(name) ?? []) listener({ preventDefault() {}, button: 0, ...event }); },
    focus() {},
    setPointerCapture() {},
  };
}
const all = node => [node, ...node.children.flatMap(all)];
const withDocument = run => {
  globalThis.document = { createElementNS: (space, tag) => element(tag) };
  try { run(); } finally { delete globalThis.document; }
};

test('the sensors, the servo and the keypad have their pins', () => {
  const parts = lay(SENSORS.map((type, i) => ({ id: `p${i}`, type })));
  assert.deepEqual(parts.map(p => Object.keys(p.pins).join(' ')), ['GND V+ PWM', 'VCC TRIG ECHO GND', 'VCC SDA NC GND', 'R1 R2 R3 R4 C1 C2 C3 C4']);
  for (const part of parts) {
    for (const [x, y] of Object.values(part.pins)) assert.ok(x >= 0 && x <= part.size[0] && y >= 0 && y <= part.size[1], part.type);
  }
  const [small] = lay([{ id: 'k', type: 'wokwi-membrane-keypad', attrs: { columns: '3' } }]);
  assert.deepEqual(Object.keys(small.pins), ['R1', 'R2', 'R3', 'R4', 'C1', 'C2', 'C3']);
  assert.equal(keypadKeys(undefined).map(k => k.name).join(''), '123A456B789C*0#D');
  assert.equal(keypadKeys('3').map(k => k.name).join(''), '123456789*0#');
});

test('the new parts follow their state', () => withDocument(() => {
  const drawn = (type, state) => {
    const [part] = lay([{ id: 'p', type }]), g = element('g');
    SHAPES[part.shape](part, g)({ state });
    return all(g);
  };
  const horn = drawn('wokwi-servo', { angle: 180, driven: true });
  assert.equal(horn.find(e => e.getAttribute('class') === 'horn').getAttribute('transform'), 'rotate(90 92 59.5)');
  assert.ok(horn.some(e => e.textContent === '180°'));
  assert.ok(drawn('wokwi-hc-sr04', { distance: 42 }).some(e => e.textContent === '42 cm'));
  assert.ok(drawn('wokwi-dht22', { temp: 21.5, humidity: 60 }).some(e => e.textContent === '21.5° 60%'));
  const keys = drawn('wokwi-membrane-keypad', { held: '5' }).filter(e => e.getAttribute('class') === 'pad-key');
  assert.deepEqual(keys.map(k => k.classes.has('down')), keys.map((k, i) => i === 5));
}));

test('keys are held by pointer and keyboard; sensors get their sliders', () => withDocument(() => {
  const sent = [], svg = element('svg');
  const diagram = readDiagram(JSON.stringify({
    parts: [{ id: 'k', type: 'wokwi-membrane-keypad' }, { id: 'h', type: 'wokwi-dht22', attrs: { temperature: '-5' } }, { id: 's', type: 'wokwi-hc-sr04' }, { id: 'd', type: 'wokwi-ds18b20' }],
    connections: [],
  }));
  const { sliders } = drawBench(svg, diagram, (...command) => sent.push(command));
  const five = all(svg).find(e => e.getAttribute('aria-label') === 'k, key 5');
  assert.equal(five.getAttribute('tabindex'), '0');
  five.fire('pointerdown', { pointerId: 1 });
  five.fire('pointerup');
  five.fire('lostpointercapture');
  five.fire('keydown', { key: 'Enter' });
  five.fire('keydown', { key: 'Enter', repeat: true });
  five.fire('keyup', { key: 'Enter' });
  assert.deepEqual(sent, [['k', 'press', '5'], ['k', 'release', '5'], ['k', 'press', '5'], ['k', 'release', '5']]);
  assert.deepEqual(sliders.map(s => `${s.id} ${s.do} ${s.value}`).sort(), ['h humidity 40', 'h temp -5', 's distance 400']);
  assert.deepEqual(SLIDERS.dht.map(s => [s.min, s.max]), [[-40, 80], [0, 100]]);
  assert.deepEqual([SLIDERS.sonar[0].min, SLIDERS.sonar[0].max], [2, 400]);
}));

test('character displays have their pins and size', () => {
  const [full, wires] = lay([{ id: 'a', type: 'wokwi-lcd1602' }, { id: 'b', type: 'wokwi-lcd2004', attrs: { pins: 'i2c' } }]);
  assert.deepEqual(Object.keys(full.pins), 'VSS VDD V0 RS RW E D0 D1 D2 D3 D4 D5 D6 D7 A K'.split(' '));
  assert.deepEqual(Object.keys(wires.pins), ['GND', 'VCC', 'SDA', 'SCL']);
  assert.deepEqual([full.columns, full.lines, wires.columns, wires.lines], [16, 2, 20, 4]);
  assert.ok(Object.values(full.pins).every(([x]) => x < full.size[0]));
});

test('characters are made of dots, and only changed cells are drawn again', () => withDocument(() => {
  assert.deepEqual(lcdRows(65), [14, 17, 17, 17, 31, 17, 17, 0]);
  assert.deepEqual(lcdRows(0xff), Array(8).fill(31));
  assert.deepEqual(lcdRows(9, [[], [1, 2, 3, 4, 5, 6, 7, 255]]), [1, 2, 3, 4, 5, 6, 7, 31]);
  assert.deepEqual(lcdRows(200), Array(8).fill(0));
  for (let code = 33; code < 127; code++) assert.ok(lcdRows(code).some(Boolean), String(code));

  const [part] = lay([{ id: 'l', type: 'wokwi-lcd1602' }]), g = element('g');
  const update = SHAPES.lcd(part, g);
  let drawnAgain = 0;
  for (const path of all(g).filter(e => e.tag === 'path')) {
    const set = path.setAttribute;
    path.setAttribute = (name, value) => { drawnAgain++; set(name, value); };
  }
  const state = { on: true, light: true, glyphs: [[31]], lines: [`Hi 21${String.fromCharCode(0xdf)}C`.padEnd(16), '\0'.padEnd(16)] };
  update({ state });
  // H i 2 1, degree, C and the program's own character.
  assert.equal(drawnAgain, 7);
  update({ state });
  assert.equal(drawnAgain, 7);
  assert.equal(g.getAttribute('aria-label'), 'l, display: Hi 21\u00b0C / ?');
  update({ state: { ...state, on: false } });
  assert.equal(drawnAgain, 14);
}));

const MODULES = ['analog-joystick', 'ky-040', 'photoresistor-sensor', 'ntc-temperature-sensor', 'pir-motion-sensor', 'relay-module', '74hc595', 'dip-switch-8', 'microsd-card', 'tilt-switch', 'slide-potentiometer', 'led-bar-graph', 'rgb-led', '7segment', 'led-ring', 'gas-sensor', 'flame-sensor', 'small-sound-sensor', 'big-sound-sensor', 'heart-beat-sensor', 'tm1637-7segment', 'ks2e-m-dc5', 'gate-not', 'gate-and-2', 'gate-or-2', 'gate-nand-2', 'gate-nor-2', 'gate-xor-2', 'gate-xnor-2', 'mux-2', 'flip-flop-d', 'flip-flop-dr', 'flip-flop-dsr', 'clock-generator'].map(name => `wokwi-${name}`);

test('modules: every pin has a place on its part, and all can be drawn without a state', () => withDocument(() => {
  for (const attrs of [{}, { digits: '4', pixels: '60' }]) {
    for (const part of lay(MODULES.map((type, i) => ({ id: `p${i}`, type, attrs })))) {
      assert.notEqual(part.shape, 'unknown', part.type);
      for (const [name, [x, y]] of Object.entries(part.pins)) assert.ok(x >= 0 && x <= part.size[0] && y >= 0 && y <= part.size[1], `${part.type} ${name}`);
      SHAPES[part.shape](part, element('g'))({ state: {}, piece: () => ({}) });
    }
  }
  const pins = digits => Object.keys(lay([{ id: 'n', type: 'wokwi-7segment', attrs: { digits } }])[0].pins).sort().join(' ');
  const segments = 'A B C CLN', rest = 'DP E F G';
  assert.equal(pins('1'), 'A B C COM COM.1 COM.2 D DP E F G');
  for (const n of [2, 3, 4]) assert.equal(pins(String(n)), `${segments} D ${Array.from({ length: n }, (_, i) => `DIG${i + 1}`).join(' ')} ${rest}`);
}));

test('segments, pixels and colours light up by the piece they belong to', () => withDocument(() => {
  const colours = (type, attrs, pieces) => {
    const [part] = lay([{ id: 'p', type, attrs }]), g = element('g');
    const update = SHAPES[part.shape](part, g), read = () => all(g).map(e => e.getAttribute('fill'));
    update({ state: {}, piece: () => ({}) });
    const dark = read();
    update({ state: {}, piece: name => pieces[name] ?? {} });
    return read().filter((fill, i) => fill !== dark[i]).length;
  };
  const lit = { kind: 'led', color: 'green', amps: 0.01, light: 0.5 };
  assert.equal(colours('wokwi-7segment', { digits: '4' }, { '2A': lit, '4DP': lit }), 2);
  assert.equal(colours('wokwi-led-bar-graph', {}, { 1: lit, 10: lit }), 2);
  assert.equal(colours('wokwi-led-ring', { pixels: '8' }, { 3: { kind: 'rgb', rgb: [0, 0, 90] } }), 1);
  assert.equal(colours('wokwi-rgb-led', {}, { B: { ...lit, color: 'blue' } }), 2, 'the body and its glow');
}));

test('hands on the modules', () => withDocument(() => {
  globalThis.requestAnimationFrame = run => run();
  try {
    const sent = [], svg = element('svg');
    const diagram = readDiagram(JSON.stringify({ connections: [], parts: [
      { id: 'joy', type: 'wokwi-analog-joystick' }, { id: 'knob', type: 'wokwi-ky-040' }, { id: 'pir', type: 'wokwi-pir-motion-sensor' },
      { id: 'dip', type: 'wokwi-dip-switch-8' }, { id: 'eye', type: 'wokwi-photoresistor-sensor', attrs: { lux: '20' } },
    ] }));
    const { updates, sliders } = drawBench(svg, diagram, (...command) => sent.push(command.filter(word => word !== undefined).join(' ')));
    const took = () => sent.splice(0);
    const find = label => all(svg).find(e => e.getAttribute('aria-label')?.startsWith(label));
    const tap = label => { find(label).fire('pointerdown', { pointerId: 1, clientX: 0, clientY: 0 }); find(label).fire('pointerup', { type: 'pointerup' }); return took(); };
    assert.deepEqual(tap('knob, key right'), ['knob turn 1']);
    assert.deepEqual(tap('knob, key left'), ['knob turn -1']);
    assert.deepEqual(tap('knob, key knob'), ['knob press', 'knob release']);
    assert.deepEqual(tap('pir, key move'), ['pir move']);
    assert.deepEqual(tap('dip, key 3'), ['dip:3 set true']);
    updates.get('dip')({ state: {}, piece: () => ({ closed: true }) });
    assert.deepEqual(tap('dip, key 3'), ['dip:3 set false']);

    // Up and to the left is the end at the supply; let go, it springs back.
    const stick = find('joy');
    stick.fire('pointerdown', { pointerId: 1, clientX: 100, clientY: 100 });
    stick.fire('pointermove', { clientX: 0, clientY: 100 });
    assert.deepEqual(took(), ['joy:x turn 1', 'joy:y turn 0.5']);
    stick.fire('pointerup', { type: 'pointerup' });
    assert.deepEqual(took(), ['joy:x turn 0.5', 'joy:y turn 0.5']);
    stick.fire('keydown', { key: 'ArrowUp' });
    stick.fire('keyup', { key: 'ArrowUp' });
    stick.fire('keydown', { key: 'Enter' });
    assert.deepEqual(took(), ['joy:x turn 0.5', 'joy:y turn 1', 'joy:x turn 0.5', 'joy:y turn 0.5', 'joy:button press']);
    assert.deepEqual(sliders.map(s => `${s.id} ${s.do} ${s.value}`), ['eye lux 20']);
  } finally { delete globalThis.requestAnimationFrame; }
}));

test('a memory card takes the folder sdcard, or else the files of the project', () => {
  const card = file('p/diagram.json', '{"parts":[{"id":"sd","type":"wokwi-microsd-card"}],"connections":[]}');
  const sent = files => {
    const { diagram, drawing, program, problem } = pickFiles(files);
    assert.equal(problem, null);
    return cardFiles(files, diagram, drawing, program).map(f => f.name);
  };
  const own = [card, file('p/app.bin'), file('p/sketch.ino'), file('p/wokwi.toml', ''), file('p/build/notes.txt')];
  assert.deepEqual(sent(own), ['p/sketch.ino']);
  // A file of the card is data, also when its name ends like a program.
  assert.deepEqual(sent([...own, file('p/sdcard/a.bin'), file('p/sdcard/d/b.csv')]), ['p/sdcard/a.bin', 'p/sdcard/d/b.csv']);
  const { diagram, drawing, program } = pickFiles([DIAGRAM, file('p/app.bin'), file('p/x.txt')]);
  assert.deepEqual(cardFiles([DIAGRAM, file('p/x.txt')], diagram, drawing, program), [], 'no card, no files');
  for (const name of ['p/sdcard/photo.jpg', 'p/config.txt']) assert.ok(wanted(name), name);
});

test('slide potentiometer, tilt switch and card are drawn with their pins', () => withDocument(() => {
  const [slide, long, tilt, card] = lay([
    { id: 's', type: 'wokwi-slide-potentiometer' }, { id: 'l', type: 'wokwi-slide-potentiometer', attrs: { travelLength: '100' } },
    { id: 't', type: 'wokwi-tilt-switch' }, { id: 'c', type: 'wokwi-microsd-card' },
  ]);
  assert.ok(long.size[0] > slide.size[0] + 200);
  assert.deepEqual(Object.keys(slide.pins), ['VCC', 'SIG', 'GND']);
  assert.deepEqual(Object.keys(card.pins), ['CD', 'DO', 'GND', 'SCK', 'VCC', 'DI', 'CS']);
  for (const part of [slide, long, tilt, card]) {
    for (const [x, y] of Object.values(part.pins)) assert.ok(x >= 0 && x <= part.size[0] && y >= 0 && y <= part.size[1], part.type);
    SHAPES[part.shape](part, element('g'))?.({ state: {} });
  }
  const g = element('g'), update = SHAPES.tilt(tilt, g);
  update({ state: { closed: false } });
  assert.equal(g.getAttribute('aria-pressed'), 'true');

  const sent = [], svg = element('svg');
  drawBench(svg, readDiagram('{"parts":[{"id":"t","type":"wokwi-tilt-switch"}],"connections":[]}'), (...command) => sent.push(command));
  const control = all(svg).find(e => e.getAttribute('aria-label') === 't, tilt switch');
  control.fire('click');
  control.setAttribute('aria-pressed', 'true');
  control.fire('click');
  assert.deepEqual(sent, [['t', 'set', '23'], ['t', 'set', '12']]);
}));

test('the motion sensor and the clock: pins, sliders, state and the time of day', () => withDocument(() => {
  const [imu, rtc] = lay([{ id: 'i', type: 'wokwi-mpu6050' }, { id: 'c', type: 'wokwi-ds1307' }]);
  assert.deepEqual(Object.keys(imu.pins), ['INT', 'AD0', 'XCL', 'XDA', 'SDA', 'SCL', 'GND', 'VCC']);
  assert.deepEqual(Object.keys(rtc.pins), ['GND', '5V', 'SDA', 'SCL', 'SQW']);
  const texts = [imu, rtc].map((part, i) => {
    assert.ok(Object.values(part.pins).every(([x, y]) => x >= 0 && x <= part.size[0] && y >= 0 && y <= part.size[1]), part.type);
    const g = element('g'), update = SHAPES[part.shape](part, g);
    update({ state: {} });
    update({ state: [{ asleep: true }, { time: '2024-05-01 12:30:05', running: false }][i] });
    return all(g).map(e => e.textContent);
  });
  assert.ok(texts[0].includes('asleep'));
  assert.ok(texts[1].includes('24-05-01 12:30:05 II'));

  const diagram = readDiagram(JSON.stringify({ connections: [], parts: [
    { id: 'i', type: 'wokwi-mpu6050', attrs: { accelX: '0.5', temperature: '30' } },
    { id: 'now', type: 'wokwi-ds1307' }, { id: 'said', type: 'wokwi-ds1307', attrs: { initTime: 'now' } },
    { id: 'zero', type: 'wokwi-ds1307', attrs: { initTime: '0' } },
  ] }));
  const { sliders } = drawBench(element('svg'), diagram, () => {});
  assert.deepEqual(sliders.map(s => `${s.do} ${s.value}`), ['accelX 0.5', 'accelY 0', 'accelZ 1', 'rotationX 0', 'rotationY 0', 'rotationZ 0', 'temp 30']);
  assert.deepEqual(clockStarts(diagram, new Date(2026, 0, 5, 7, 8, 9)), [['now', '2026-01-05T07:08:09'], ['said', '2026-01-05T07:08:09']]);
}));

test('the display modules: pins, sizes and where each pixel of a chain sits', () => {
  const [tft, four, panel] = lay([{ id: 't', type: 'wokwi-ili9341' }, { id: 'm', type: 'wokwi-max7219-matrix', attrs: { chain: '4' } }, { id: 'p', type: 'wokwi-led-matrix', attrs: { rows: '4', cols: '16', pixelSize: '2020' } }]);
  assert.deepEqual(Object.keys(tft.pins), ['VCC', 'GND', 'CS', 'RST', 'D/C', 'MOSI', 'SCK', 'LED', 'MISO']);
  assert.deepEqual(Object.keys(four.pins), ['VCC', 'GND', 'DIN', 'CS', 'CLK', 'DOUT']);
  assert.deepEqual([four.units, panel.rows, panel.cols], [4, 4, 16]);
  for (const part of [tft, four, panel]) {
    for (const [name, [x, y]] of Object.entries(part.pins)) assert.ok(x >= 0 && x <= part.size[0] && y >= 0 && y <= part.size[1], `${part.type} ${name}`);
  }
  assert.deepEqual([0, 2, 3, 5].map(k => pixelPlace(k, 3, '')), [[0, 0], [2, 0], [0, 1], [2, 1]]);
  assert.deepEqual([0, 2, 3, 5, 6].map(k => pixelPlace(k, 3, 'serpentine')), [[0, 0], [2, 0], [2, 1], [0, 1], [0, 2]]);
});

test('the display modules show their state', () => withDocument(() => {
  const made = (type, attrs) => {
    const [part] = lay([{ id: 'p', type, attrs }]), g = element('g');
    const update = SHAPES[part.shape](part, g);
    return { update, fills: () => all(g).filter(e => e.tag === 'circle').map(e => e.getAttribute('fill')), nodes: () => all(g) };
  };
  const matrix = made('wokwi-max7219-matrix', { color: 'green' });
  matrix.update({ state: {} });
  const dark = matrix.fills();
  matrix.update({ state: { picture: ['#.......', ...Array(7).fill('........')], duty: [1 / 32] } });
  const lit = matrix.fills().filter((fill, i) => fill !== dark[i]);
  assert.equal(lit.length, 1);
  assert.match(lit[0], /#23b14d/);

  const panel = made('wokwi-led-matrix', { rows: '2', cols: '2' });
  panel.update({ state: {} });
  const off = panel.fills();
  panel.update({ state: { rgb: [0, 0, 0], leds: [[0, 0, 0], [255, 0, 0], [0, 0, 0], [0, 0, 9]] } });
  assert.equal(panel.fills().filter((fill, i) => fill !== off[i]).length, 2);

  // A colour screen goes to a canvas; without a picture it is left as it is.
  const tft = made('wokwi-ili9341', {});
  tft.update({ state: {} });
  tft.update({ state: {}, screen: { width: 240, height: 320, rgb: new Uint8Array(240 * 320 * 3) } });
  const canvas = tft.nodes().find(e => e.tag === 'canvas');
  assert.deepEqual([canvas.width, canvas.height], [240, 320]);
}));

test('the test script beside the diagram goes to the engine', () => {
  const files = [DIAGRAM, file('p/app.bin'), file('p/test.json', '{"steps":[]}'), file('q/test.json', '{}')];
  const { drawing } = pickFiles(files);
  assert.deepEqual(scriptFiles(files, drawing).map(f => f.name), ['p/test.json']);
  assert.ok(wanted('p/test.json'));
});

test('a stepper motor turns in the drawing and its driver has its pins', () => withDocument(() => {
  const [motor, big, drv] = lay([{ id: 'm', type: 'wokwi-stepper-motor', attrs: { size: '8' } }, { id: 'b', type: 'wokwi-stepper-motor' }, { id: 'd', type: 'wokwi-a4988' }]);
  // NEMA 8 is 0.8 inch wide, the usual 23 is 2.3 inch.
  assert.deepEqual([motor.size[0], big.size[0]].map(Math.round), [77, 221]);
  assert.deepEqual(Object.keys(motor.pins), ['A-', 'A+', 'B+', 'B-']);
  assert.deepEqual(drv.pins.GND, drv.pins['GND.1']);
  for (const pin of 'ENABLE MS1 MS2 MS3 RESET SLEEP STEP DIR GND VDD 1B 1A 2A 2B VMOT'.split(' ')) assert.ok(drv.pins[pin], pin);
  const svg = element('svg');
  const diagram = readDiagram(JSON.stringify({ connections: [], parts: [
    { id: 'm', type: 'wokwi-stepper-motor', attrs: { gearRatio: '2:1', display: 'angle', arrow: 'orange' } }, { id: 'd', type: 'wokwi-a4988' },
  ] }));
  const { updates } = drawBench(svg, diagram, () => {});
  updates.get('m')({ state: { kind: 'motor', steps: 100 } });
  updates.get('d')({ state: { kind: 'driver', on: true } });
  // 400 steps go once around with this gear.
  assert.ok(all(svg).some(e => e.textContent === '90°'));
  assert.ok(all(svg).some(e => e.getAttribute('transform')?.startsWith('rotate(90.00 ')));
}));

test('the keys of the remote are held by name and the scale has its slider', () => withDocument(() => {
  const svg = element('svg'), sent = [];
  const diagram = readDiagram(JSON.stringify({ connections: [], parts: [
    { id: 'ir', type: 'wokwi-ir-receiver' }, { id: 'tv', type: 'wokwi-ir-remote' },
    { id: 'kitchen', type: 'wokwi-hx711', attrs: { type: '5kg' } }, { id: 'floor', type: 'wokwi-hx711' },
  ] }));
  const { updates, sliders } = drawBench(svg, diagram, (...command) => sent.push(command.join(' ')));
  assert.deepEqual(sliders.map(s => `${s.id} ${s.do} ${s.min}-${s.max} ${s.value}`).sort(), ['floor load 0-50 0', 'kitchen load 0-5 0']);
  const keys = all(svg).filter(e => e.getAttribute('aria-label')?.startsWith('tv, key '));
  assert.equal(keys.length, 20);
  const play = keys.find(e => e.getAttribute('aria-label') === 'tv, key Play');
  play.fire('pointerdown', { pointerId: 1, clientX: 0, clientY: 0 });
  play.fire('pointerup', { type: 'pointerup' });
  assert.deepEqual(sent, ['tv press Play', 'tv release Play']);
  updates.get('ir')({ state: { frames: 1, command: 168 } });
  updates.get('kitchen')({ state: { load: 2.5 } });
  assert.ok(all(svg).some(e => e.textContent === '168'));
  assert.ok(all(svg).some(e => e.textContent === '2.5 kg'));
}));

test('a TM1637 lights the segments of its bytes, only while the display is on', () => withDocument(() => {
  const [part] = lay([{ id: 'd', type: 'wokwi-tm1637-7segment' }]), g = element('g');
  const update = SHAPES[part.shape](part, g);
  const lit = state => { update({ state }); return all(g).filter(e => e.getAttribute('fill')?.startsWith('color-mix')).length; };
  // "8", "1", nothing, nothing; bit 7 of the second digit is the colon of two dots.
  assert.equal(lit({ on: true, brightness: 7, segments: [0x7f, 0x86, 0, 0] }), 7 + 2 + 2);
  assert.equal(lit({ on: false, brightness: 7, segments: [0x7f, 0x86, 0, 0] }), 0);
}));

test('more boards: pins on the board, drawn, and the Pico W needs the boot ROM too', () => withDocument(() => {
  const types = ['board-xiao-esp32-c3', 'board-xiao-esp32-s3', 'board-xiao-esp32-c6', 'board-esp32-c3-rust-1', 'board-pi-pico-w', 'board-stm32-bluepill', 'board-xiao-samd21', 'board-stm32-blackpill'];
  for (const part of lay(types.map((type, i) => ({ id: `b${i}`, type })))) {
    assert.equal(part.shape, 'controller', part.type);
    for (const [name, [x, y]] of Object.entries(part.pins)) assert.ok(x >= 0 && x <= part.size[0] && y >= 0 && y <= part.size[1], `${part.type} ${name}`);
    SHAPES.controller(part, element('g'))({ onboard: { kind: 'led', color: 'yellow', light: 1, amps: 0.001 } });
  }
  assert.equal(needsRom({ parts: [{ type: 'board-pi-pico-w' }] }), true);
  assert.equal(needsRom({ parts: [{ type: 'board-xiao-esp32-c3' }] }), false);
}));

test('the Arduino Zero: the Uno outline, every header on its grid, numbers that are Arduino\'s', () => withDocument(() => {
  const [part] = lay([{ id: 'z', type: 'board-arduino-zero' }]), g = element('g');
  assert.deepEqual(part.size, [259.2, 201.6]);
  SHAPES.controller(part, g)({ onboard: { kind: 'led', color: 'yellow', light: 1, amps: 0.001 } });
  assert.equal(all(g).filter(e => e.getAttribute('data-mouth')).length, 2);
  // Ten and eight holes above with 0.16 inch between them; a place for every pin of the map.
  assert.ok(Math.abs(part.pins['7'][0] - part.pins['8'][0] - 0.16 * 96) < 0.01);
  for (const name of [...'0123456789', '10', '11', '12', '13', 'A0', 'A5', 'SDA', 'SCL', '3.3V', '5V', 'VIN', 'IOREF', 'AREF', 'RESET', 'GND.1', 'MISO']) assert.ok(part.pins[name], name);
  const diagram = { parts: [{ id: 'z', type: 'board-arduino-zero', attrs: {} }], wires: [] };
  assert.equal(pinText(diagram, 'z:13').name, 'z.13');
}));

test('the Arduino Uno and Nano: one USB socket each, the Nano with rows 0.6 inch apart', () => withDocument(() => {
  const [uno, nano] = lay([{ id: 'u', type: 'wokwi-arduino-uno' }, { id: 'n', type: 'wokwi-arduino-nano' }]);
  assert.deepEqual(uno.size, [259.2, 201.6]);
  for (const part of [uno, nano]) {
    const g = element('g');
    SHAPES.controller(part, g)({ onboard: { kind: 'led', color: 'yellow', light: 1, amps: 0.001 } });
    assert.equal(all(g).filter(e => e.getAttribute('data-mouth')).length, 1, part.type);
    for (const name of [...'0123456789', '10', '11', '12', '13', 'A0', 'A5', 'AREF', 'RESET', '3.3V', '5V', 'VIN', 'GND.1', 'GND.2']) assert.ok(part.pins[name], `${part.type} ${name}`);
    for (const [name, [x, y]] of Object.entries(part.pins)) assert.ok(x >= 0 && x <= part.size[0] && y >= 0 && y <= part.size[1], `${part.type} ${name}`);
  }
  for (const name of ['IOREF', 'A4.2', 'A5.2']) assert.ok(uno.pins[name], name);
  // Fifteen pins a side, on the grid of a breadboard.
  assert.equal(Object.keys(nano.pins).length, 30);
  assert.ok(Math.abs(nano.pins['1'][0] - nano.pins.VIN[0] - 0.6 * 96) < 0.01);
  assert.ok(Math.abs(nano.pins.VIN[1] - nano.pins['13'][1] - 14 * 9.6) < 0.01);
  assert.ok(nano.pins.A6 && nano.pins.A7);
  for (const type of ['wokwi-arduino-uno', 'wokwi-arduino-nano']) assert.equal(pinText({ parts: [{ id: 'a', type, attrs: {} }], wires: [] }, 'a:13').name, 'a.13');
  assert.equal(pick('blink.hex').program.name, 'blink.hex');
}));

test('the boards of our own list: pins inside the outline, sliders, and what they show', () => withDocument(() => {
  const shows = {
    'simple-tca9548a': [{ channels: 5 }, 'ch 0 2'], 'simple-vl53l0x': [{ awake: true, distance: 351.4 }, '351 mm'],
    'simple-pcm5102': [{ on: true, rate: 44100 }, '44.1 kHz'], 'simple-inmp441': [{ mode: 'normal' }, 'on'],
    'simple-dfplayer': [{ state: 'playing', hz: 440 }, '440 Hz'], 'simple-max98357a': [{ on: true, rate: 16000 }, '16.0 kHz'],
    'simple-speaker': [{ hz: 440.2 }, '440 Hz'], 'simple-mcp2515': [{ mode: 'normal' }, 'normal'],
  };
  for (const part of lay(Object.keys(shows).map((type, i) => ({ id: `p${i}`, type })))) {
    assert.ok(Object.values(part.pins).every(([x, y]) => x >= 0 && x <= part.size[0] && y >= 0 && y <= part.size[1]), part.type);
    const g = element('g'), update = SHAPES[part.shape](part, g), [state, text] = shows[part.type];
    update({ state: {} });
    assert.ok(!all(g).some(e => /undefined|NaN/.test(e.textContent)), part.type);
    update({ state });
    assert.ok(all(g).some(e => e.textContent === text), part.type);
  }
  const diagram = readDiagram(JSON.stringify({ connections: [], parts: [{ id: 'd', type: 'simple-vl53l0x', attrs: { distance: '350' } }, { id: 'm', type: 'simple-inmp441' }] }));
  assert.deepEqual(drawBench(element('svg'), diagram, () => {}).sliders.map(s => `${s.do} ${s.value}`), ['distance 350', 'spl 60', 'hz 1000']);
}));

test('several boards: a program for each by its name, or one for all', () => {
  const drawing = file('diagram.json', JSON.stringify({ connections: [], parts: [{ id: 'esp', type: 'board-esp32-c3-devkitm-1' }, { id: 'esp2', type: 'board-esp32-c3-devkitm-1' }] }));
  const pick = (...names) => pickFiles([drawing, ...names.map(name => file(name, ''))]);
  const chosen = (...names) => pick(...names).programs.map(({ name }) => name).sort();
  assert.deepEqual(chosen('app.bin', 'app.elf'), ['app.bin']);
  assert.deepEqual(chosen('esp.bin', 'esp2.bin', 'esp2.elf'), ['esp.bin', 'esp2.bin']);
  assert.deepEqual(chosen('esp2.merged.bin', 'app.bin'), ['app.bin', 'esp2.merged.bin']);
  assert.match(pick('esp.bin').problem, /esp2 has no program\. Add esp2\.bin, esp2\.elf or esp2\.uf2/);
  assert.match(pick('a.bin', 'b.bin').problem, /more than one program for all boards: a, b/);
});
