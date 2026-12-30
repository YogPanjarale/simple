// The measuring tools: what they work out, and what they read from running examples.
import assert from 'node:assert/strict';
import test from 'node:test';

import { BUSES, SPANS, against, busRow, busSays, endNets, guess, lanePath, linePath, measured, netList, reading, referenceSays, scale, timeOf } from '../desk/probes.js';
import { readDiagram } from '../wokwi.js';
import { PROJECTS } from '../projects.js';
import { start } from './start.js';
import fs from 'node:fs';

const names = describe => new Map(Object.entries(describe.imported.names).map(([id, name]) => [name, id]));

test('Times and values are short', () => {
  assert.deepEqual(SPANS.slice(0, 4).map(timeOf), ['10 µs', '20 µs', '50 µs', '100 µs']);
  assert.deepEqual([0, 0.00099999, -0.0025, 5].map(timeOf), ['0 s', '1 ms', '-2.5 ms', '5 s']);
  assert.equal(measured(null), 'no data');
  assert.equal(measured({ min: 3.3, max: 3.3, mean: 3.3 }), 'constant 3.30 V');
  assert.equal(measured({ min: 0, max: 3.3, mean: 1, hertz: 5000, duty: 0.25 }), '0.00 V to 3.30 V, 5 kHz, high 25\u00a0%');
});

test('The scale is round and holds everything', () => {
  assert.deepEqual(scale([]), { low: 0, high: 1, step: 0.5 });
  assert.deepEqual(scale([{ spans: [[0, 3.3], null] }]), { low: 0, high: 4, step: 1 });
  const { low, high } = scale([{ spans: [[-11, 12]] }]);
  assert.ok(low <= -11 && high >= 12);
});

test('A step is an upright line, a gap stays a gap', () => {
  assert.equal(linePath([[0, 0], [0, 2], [2, 2], null, [1, 1]], 5, 50, v => 10 - v), 'M5.0 10.0L15.0 10.0V8.0L25.0 8.0M45.0 9.0');
  assert.equal(lanePath({ spans: [[0.1, 0.1], [0.1, 3.2]], high: 3.3 }, 2, 20, 0, 10), 'M5.0 10.0L15.0 10.0V0.0');
  const track = { spans: [[1, 1.1], [0, 3], null], high: 3.3 };
  assert.deepEqual([0.1, 0.5, 0.9].map(at => reading(track, at, 3)), ['1.05 V', '0.00 to 3.00 V', '']);
  assert.deepEqual([0.1, 0.5].map(at => reading(track, at, 3, true)), ['low', 'toggling']);
});

test('Every wire of every example has a net on the board', async () => {
  for (const project of PROJECTS.filter(({ wokwi, needsRom }) => wokwi && !needsRom)) {
    const { describe } = await start(project.id), file = project.files.find(name => name.endsWith('diagram.json'));
    const diagram = readDiagram(fs.readFileSync(new URL(`../${file}`, import.meta.url)));
    const at = endNets(diagram, describe.imported.nets), known = new Set(describe.nets);
    const skipped = new Set(describe.imported.missing.map(words => words.split(' ')[0]));
    for (const wire of diagram.wires) {
      const nets = [at(wire.from), at(wire.to)];
      assert.equal(nets[0], nets[1], `${project.id}: ${wire.from} to ${wire.to}`);
      if ([wire.from, wire.to].some(end => skipped.has(end.split(':')[0]) || end.startsWith('$'))) continue;
      assert.ok(nets[0] === null || known.has(nets[0]), `${project.id}: ${wire.from} has ${nets[0]}`);
    }
  }
});

test('The I2C lines of the climate example are found, and the display is heard', async () => {
  const board = await start('climate'), list = netList(board.describe, names(board.describe), board.describe.imported.nets);
  const lines = guess('i2c', list);
  assert.ok(lines.sda && lines.scl && lines.sda !== lines.scl);
  assert.match(list.find(({ net }) => net === lines.sda).name, /^esp \d+$/);
  board.ask({ do: 'probe', nets: Object.values(lines) });
  board.run(1);
  const answer = board.ask({ do: 'listen', bus: { kind: 'i2c', ...lines } });
  const rows = answer.messages.map(message => busRow('i2c', message));
  assert.deepEqual(rows[0].slice(1, 3), ['0x3C', 'write']);
  // The first command that every program sends to an SSD1306: display off.
  assert.match(rows[0][3], /^00 AE/);
  assert.equal(rows[0][4], 'ACK');
  assert.match(busSays('i2c', answer, true), /^\d+ messages?/);
});

test('A row says what is wrong', () => {
  const message = { from: 0.001, to: 0.002, address: 0x27, read: false, bytes: [], back: [], answered: [false], trouble: null, open: false };
  assert.deepEqual(busRow('i2c', message), ['1.000 ms', '0x27', 'write', '-', 'NACK, address']);
  assert.equal(busSays('i2c', { messages: [message], about: null, lost: false }, true), '1 message. No response at 0x27.');
  assert.equal(busRow('i2c', { ...message, read: true, bytes: [1, 2], answered: [true, true, false] })[4], 'ACK');
  assert.equal(busRow('i2c', { ...message, bytes: [1, 2], answered: [true, false, true] })[4], 'NACK, byte 1');
  assert.deepEqual(busRow('serial', { ...message, bytes: [72, 105, 10], trouble: 'x' }), ['1.000 ms', 'Hi', '48 69 0A', 'x']);
  assert.equal(busRow('serial', { ...message, bytes: [...'\x1b[0;32mI (5) go\x1b[0m'].map(sign => sign.charCodeAt()) })[1], 'I (5) go');
  assert.match(busSays('i2c', { messages: [] }, false), /Press Run/);
  assert.equal(guess('serial', [{ net: 'GND', pins: [] }, { net: 'SERIAL_TX', pins: [{ part: 'U1', pin: 'GPIO21' }] }]).line, 'SERIAL_TX');
  assert.deepEqual(Object.keys(guess('spi', [])), BUSES.spi.map(([line]) => line));
});

test('1-Wire and CAN are told in words', () => {
  const message = { from: 0.001, to: 0.002, address: null, read: null, bytes: [], back: [], answered: [true], trouble: null, open: false };
  const told = bytes => busRow('onewire', { ...message, bytes }).slice(1);
  assert.deepEqual(told([0xcc, 0x44]), ['Skip ROM: Convert T', 'CC 44', 'yes']);
  assert.equal(told([0x55, 1, 2, 3, 4, 5, 6, 7, 8, 0xbe])[0], 'Match ROM: Read scratchpad');
  assert.equal(told([])[0], 'Reset');
  assert.equal(busRow('onewire', { ...message, bytes: [0xf0], back: [0x28, 1] })[1], 'Search ROM: 28 01');
  assert.match(busSays('onewire', { messages: [{ ...message, answered: [false] }] }, true), /No response/);
  assert.deepEqual(busRow('can', { ...message, address: 0x12, bytes: [7] }), ['1.000 ms', '0x012', '07', 'ACK']);
  assert.deepEqual(busRow('can', { ...message, address: 0x12, extended: true, read: true, answered: [false] }).slice(1), ['0x00000012', 'RTR', 'NACK']);
  assert.deepEqual(busRow('can', { ...message, answered: [], trouble: 'aborted by an error frame' }).slice(1), ['-', '-', 'aborted by an error frame']);
  assert.match(busSays('can', { messages: [] }, true), /not CANH/);
});

test('A probe says what differs from the reference run', () => {
  const pwm = (max, hertz, duty) => ({ min: 0, max, mean: max * duty, hertz, duty });
  assert.equal(against(pwm(3.3, 1000, 0.5), pwm(3.3, 1000, 0.5)), 'ref: 0.00 V to 3.30 V, 1 kHz, high 50\u00a0%. \u0394 none');
  assert.match(against(pwm(3.1, 1100, 0.7), pwm(3.3, 1000, 0.5)), /\u0394 high \u22120\.20 V, f \+10 %, duty \+20 points$/);
  const steady = mean => ({ min: mean, max: mean, mean });
  assert.match(against(steady(2.1), steady(1.8)), /^ref: constant 1\.80 V\. \u0394 mean \+0\.30 V$/);
  assert.match(against(pwm(3.3, 1000, 0.5), steady(0)), /\u0394 mean \+1\.65 V$/);
  assert.equal(against(undefined, steady(0)), 'ref: constant 0.00 V');
  assert.equal(against(steady(0), undefined), 'ref: no data');
});

test('The reference says how it was taken, and when it cannot be overlaid', () => {
  const reference = { span: 0.01, trigger: '+A', values: '', t: 1.5, count: 1 };
  assert.equal(referenceSays(reference, { span: 0.01, trigger: '+A', count: 0 }), 'Reference: original values, t = 1.500 s. Violations: 1 in reference, 0 now.');
  assert.match(referenceSays(reference, { span: 0.02, trigger: '+A', count: 0 }), /Taken at span 10 ms, traces not overlaid\.$/);
  assert.match(referenceSays(reference, { span: 0.01, trigger: '-A', count: 0 }), /another trigger, traces not overlaid\.$/);
  assert.match(referenceSays({ ...reference, trigger: '', values: 'r1 = 330' }, { span: 0.01, trigger: '', count: 0 }), /^Reference: r1 = 330,.*not aligned in time\.$/);
});
