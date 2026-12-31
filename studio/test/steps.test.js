import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { pickBoard } from '../wokwi.js';
import { coverageText, playText, stepStates, stepText } from '../steps.js';

const fixtures = new URL('../projects/', import.meta.url);
const read = name => JSON.parse(readFileSync(new URL(name, fixtures), 'utf8'));

test('steps are put into words', () => {
  assert.equal(stepText({ tap: 'SW2' }), 'Press SW2 briefly');
  assert.equal(stepText({ press: ['A', 'B'] }), 'Press A, B');
  assert.equal(stepText({ do: { part: 'EN1', do: 'turn', value: 6 } }), 'Do: EN1 turn 6');
  assert.equal(stepText({ send: { U1: 'hi' } }), 'Send "hi" to U1');
  assert.equal(stepText({ expect: { within: '1s', volts: { VCC: [3.2, 3.4] }, screen: { M1: { lit: [0.01, 0.5] } } } }), 'Check within 1s: VCC is at 3.2 to 3.4 V; M1 display 1 to 50 % lit');
  assert.equal(stepText({ expect: { findings: 'none', state: { D1: { on: true } } } }), 'Check: no violations; D1 on is true');
  assert.equal(stepText({ expect: { state: { lcd: { lines: ['', '300 g'] } } } }), 'Check: lcd lines is "", "300 g"');
  for (const name of ['musickit/test.json', 'musickit/test-designed.json', 'console/test.json', 'console/test-designed.json']) {
    for (const step of read(name).steps) assert.doesNotMatch(stepText(step), /undefined|NaN|\[object/);
  }
});

test('each step gets its mark', () => {
  const script = { steps: [{ wait: '1s' }, { press: 'A' }, { press: 'B' }] };
  const one = { ok: true, why: [], t: 1 };
  assert.deepEqual(stepStates(script, null).map(({ mark }) => mark), ['', '', '']);
  assert.deepEqual(stepStates(script, { steps: [one], finished: false }).map(({ mark }) => mark), ['ok', 'now', '']);
  const failed = stepStates(script, { steps: [one, { ok: false, why: ['too low'], t: 2 }], finished: true });
  assert.deepEqual(failed.map(({ mark }) => mark), ['ok', 'failed', '']);
  assert.equal(failed[1].why, 'too low');
  assert.match(playText({ finished: true, passed: false }), /failed/);
  assert.match(playText({ error: 'no part X' }), /no part X/);
});

test('the script goes to the engine with the board', () => {
  const file = name => ({ name, bytes: new TextEncoder().encode('{}') });
  const { files } = pickBoard(['k/a.kicad_pcb', 'k/test.json', 'k/other.json', 'k/a.bin'].map(file));
  assert.deepEqual(files.map(({ name }) => name), ['k/a.kicad_pcb', 'k/test.json', 'k/a.bin']);
});

test('what a script leaves unchecked is put into words', () => {
  assert.equal(coverageText(undefined), null);
  const none = { checked: [], volts: {}, used: [], never: [], no_behaviour: ['J1'] };
  assert.equal(coverageText(none), null);
  assert.equal(coverageText({ ...none, checked: ['D1'] }).summary, 'Coverage: every part has an expected value');
  const some = coverageText({ checked: ['U2'], volts: { R2: ['3V3', 'BTN'] }, used: ['SW1'], never: ['R1', 'D1'], no_behaviour: [] });
  assert.equal(some.summary, 'Coverage: 4 of 5 parts without an expected value');
  assert.deepEqual(some.lines, [
    'Not observed: D1, R1',
    'Stimulated, no expected value: SW1',
    'Observed only via net voltage: R2 (3V3, BTN)',
  ]);
});
