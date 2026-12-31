import test from 'node:test';
import assert from 'node:assert/strict';

import { createSession, titleOf } from '../desk/session.js';
import { called, doing, lights, sentence, suggestion } from '../desk/words.js';
import { corners } from '../desk/pointing.js';
import { display } from '../desk/power.js';
import { NEAREST, around, moved, zoomed } from '../desk/zoom.js';
import { PROJECTS } from '../projects.js';

const whole = { x: -10, y: 0, w: 100, h: 50 };

test('coming nearer keeps the point under the pointer', () => {
  const at = { x: 20, y: 40 }, piece = zoomed(whole, whole, 2, at);
  assert.equal(piece.w, 50);
  assert.equal(piece.h, 25);
  assert.equal((at.x - piece.x) / piece.w, (at.x - whole.x) / whole.w);
  assert.equal((at.y - piece.y) / piece.h, (at.y - whole.y) / whole.h);
});

test('the circuit is never smaller than the window nor lost beside it', () => {
  assert.deepEqual(zoomed(whole, whole, 0.5), whole);
  const near = zoomed(whole, whole, 1000);
  assert.equal(near.w, whole.w / NEAREST);
  const far = moved(whole, near, 1e6, -1e6);
  assert.equal(far.x + far.w / 2, whole.x + whole.w);
  assert.equal(far.y + far.h / 2, whole.y);
  assert.deepEqual(moved(whole, whole, 30, 30), whole);
});

test('a part that is looked for stands in the middle', () => {
  const piece = around(whole, { x: 40, y: 20, w: 4, h: 2 });
  assert.equal(piece.x + piece.w / 2, 42);
  assert.equal(piece.y + piece.h / 2, 21);
  assert.ok(piece.w >= 4 && piece.w < whole.w);
});

test('one sentence says how it is going', () => {
  const now = { open: true, running: false, t: 0, errors: 0, warnings: 0 };
  assert.equal(sentence({ ...now, open: false }), 'No project');
  assert.equal(sentence({ ...now, opening: true, open: false }), 'Loading');
  assert.equal(sentence(now), 'Ready');
  assert.equal(sentence({ ...now, running: true, t: 1 }), 'Running: no violations');
  assert.equal(sentence({ ...now, running: true, t: 1, errors: 1, warnings: 2 }), 'Running: 1 error, 2 warnings');
  assert.equal(sentence({ ...now, t: 1, warnings: 1 }), 'Paused: 1 warning');
  assert.equal(sentence({ ...now, problem: 'This did not work.' }), 'This did not work.');
});

test('the state and the violations each have a light, and the words stay the same', () => {
  const now = { open: true, running: true, t: 1, errors: 1, warnings: 2 };
  assert.deepEqual(lights(sentence(now), now), [['Running: ', 'go'], ['1 error, 2 warnings', 'bad']]);
  assert.deepEqual(lights('Paused: 1 warning', { errors: 0, warnings: 1 }), [['Paused: ', 'wait'], ['1 warning', 'warn']]);
  assert.deepEqual(lights('Ready', {}), [['Ready', 'wait']]);
  assert.deepEqual(lights('The program is missing.', { problem: 'x' }), [['The program is missing.', 'bad']]);
});

test('a reading is shown in bars, and what is highlighted has four corners', () => {
  const one = display('1'), many = display('4.99');
  assert.deepEqual([one.lit, one.width], ['M11 3V8.5M11 11.5V17', 13]);
  assert.equal(many.points, 'M15 19h.01');
  assert.equal(many.width, 47);
  assert.equal(display('-').lit, 'M3 10H9');
  assert.equal(corners(0, 0, 100, 50).match(/M/g).length, 4);
});

test('the other view is suggested for whole boards and many findings', () => {
  assert.equal(suggestion({ board: false, findings: 3 }), '');
  assert.match(suggestion({ board: false, findings: 4 }), /4 violations/);
  assert.match(suggestion({ board: true, findings: 0 }), /PCB/);
});

test('the table says what a part is and does', () => {
  assert.equal(called({ kind: 'resistor', value: '10' }), 'resistor, 10 ohm');
  assert.equal(called({ kind: 'led', value: 'red' }), 'red led');
  assert.equal(called({ kind: 'chip', value: 'ESP32-C3' }), 'ESP32-C3');
  assert.equal(called({ value: '' }), '');
  assert.equal(doing({ kind: 'led', amps: 0.0291 }), '29.1 mA');
  assert.equal(doing({ kind: 'button', closed: true }), 'pressed');
  assert.equal(doing({ kind: 'servo', angle: 90.02 }), '90 deg');
  assert.equal(doing({ kind: 'climate', controls: [{ do: 'temperature', value: 22.5, unit: '°C' }] }), '22.5 °C');
  assert.equal(doing(undefined), '');
});

test('an own project is called like its board or its folder', () => {
  assert.equal(titleOf([{ name: 'lamp/lamp.kicad_pcb' }], '.kicad_pcb', 'Your board'), 'lamp');
  assert.equal(titleOf([{ name: 'fader/diagram.json' }], 'diagram.json', 'Your project'), 'fader');
  assert.equal(titleOf([{ name: 'diagram.json' }], 'diagram.json', 'Your project'), 'Your project');
});

/** A session with a worker that only listens, and what it told the page. */
function setUp(fetchFile = async name => ({ name, bytes: new Uint8Array() })) {
  const sent = [], told = [];
  const worker = { postMessage: message => sent.push(message) };
  const on = Object.fromEntries(['cleared', 'drawing', 'opened', 'shown', 'changed'].map(name => [name, () => told.push(name)]));
  const session = createSession(worker, on, fetchFile);
  const answer = (type, more) => worker.onmessage({ data: { type, session: sent.at(-1).session, ...more } });
  return { session, sent, told, answer };
}
const boxes = PROJECTS.find(project => project.id === 'esp-serial');
const opened = { describe: { parts: [] }, snapshot: { t: 0, parts: {} }, screens: [], sounds: {} };

test('a project is opened, runs, fails and is started again', async () => {
  const { session, sent, told, answer } = setUp();
  await session.choose(boxes);
  assert.deepEqual([sent.at(-1).type, sent.at(-1).project.files.length], ['open', boxes.files.length]);
  assert.ok(session.now.opening && !session.now.open);
  answer('opened', opened);
  assert.ok(session.now.open && !session.now.opening && told.includes('opened'));
  session.run();
  answer('state', { running: true });
  assert.ok(session.now.running);
  answer('error', { fatal: true, message: 'no more memory' });
  assert.deepEqual([session.now.open, session.now.running, session.now.problem], [false, false, 'no more memory']);
  session.restart();
  assert.equal(sent.at(-1).type, 'reset');
  answer('opened', opened);
  assert.deepEqual([session.now.open, session.now.problem], [true, '']);
});

test('the run-through starts as soon as the fresh board is there', async () => {
  const { session, sent, answer } = setUp();
  await session.choose(boxes);
  answer('opened', opened);
  session.restart(true);
  answer('opened', opened);
  assert.deepEqual(sent.slice(-2).map(message => message.do ?? message.type), ['play', 'run']);
});

test('another value opens the same circuit with it, and runs it; undo gives the old one back', async () => {
  const diagram = { parts: [{ id: 'r1', type: 'wokwi-resistor', attrs: { value: '10' } }], connections: [] };
  const given = [{ name: 'diagram.json', bytes: new TextEncoder().encode(JSON.stringify(diagram)) }, { name: 'app.elf', bytes: new Uint8Array(4) }];
  const { session, sent, answer } = setUp(), { now } = session;
  const seen = value => ({ ...opened, describe: { parts: [{ id: 'r1', value }], imported: { names: { r1: 'r1' } } } });
  const sentValue = () => JSON.parse(new TextDecoder().decode(sent.findLast(message => message.type === 'open').project.files[0].bytes)).parts[0].attrs.value;
  await session.takeFiles(given);
  answer('opened', seen('10'));
  await session.change('r1', '150');
  assert.equal(sentValue(), '150');
  answer('opened', seen('150'));
  assert.equal(sent.at(-1).type, 'run');
  await session.change('r1', '220');
  assert.deepEqual([...now.project.changes], [['r1', { was: '10', value: '220' }]]);
  answer('opened', seen('220'));
  // A new program does not bring the old value back.
  await session.takeFiles([{ name: 'app.elf', bytes: new Uint8Array(8) }]);
  assert.equal(sentValue(), '220');
  assert.equal(now.project.changes.get('r1').was, '10');
  answer('opened', seen('220'));
  await session.change('r1', '10');
  assert.equal(sentValue(), '10');
});

test('without the boot ROM a Pico project says so and does not start', async () => {
  const { session, sent } = setUp();
  await session.choose({ id: 'pico', name: 'Blink', files: ['blink.elf'], needsRom: true });
  assert.match(session.now.problem, /boot ROM/);
  assert.ok(!sent.some(message => message.type === 'open'));
  await session.useRom(new Uint8Array(4));
  assert.equal(sent.at(-1).type, 'open');
});

test('files that arrive too late do not open an old project', async () => {
  const waiting = [];
  const { session, sent } = setUp(name => new Promise(done => waiting.push(() => done({ name, bytes: new Uint8Array() }))));
  const first = session.choose(boxes), other = PROJECTS.find(project => project.id === 's3-serial'), second = session.choose(other);
  waiting.forEach(done => done());
  await Promise.all([first, second]);
  assert.deepEqual(sent.filter(message => message.type === 'open').map(message => message.project.id), [other.id]);
});
