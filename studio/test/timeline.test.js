// Button presses as blocks: reading and writing a test script, and the record of a run.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import { added, createRecord, laneName, marks, micros, moved, readScript, stepsPath, without, writeScript } from '../desk/timeline.js';

const script = steps => ({ name: 'x', steps });
const again = steps => writeScript(script(steps), readScript(script(steps))).steps;

test('times of a script', () => {
  assert.deepEqual(['200ms', '1.5s', '30us', 0.25, 'soon'].map(micros), [200000, 1500000, 30, 250000, 0]);
  assert.deepEqual(marks(1_200_000), [0, 0.2, 0.4, 0.6, 0.8, 1, 1.2]);
});

test('presses become blocks and stay the same steps', () => {
  const steps = [{ expect: { within: '1s', serial: { U1: 'up' } } }, { tap: 'SW1' }, { wait: '100ms' }, { press: ['SW1', 'SW2'] }, { wait: '300ms' }, { expect: { findings: 'none' } }, { release: ['SW1', 'SW2'] }, { do: { part: 'J5', do: 'touch', value: 'S1' } }, { wait: '50ms' }, { do: { part: 'J5', do: 'release', value: 'S1' } }, { do: { part: 'ENC1', do: 'turn', value: 1 } }];
  const { blocks, points, end } = readScript(script(steps));
  assert.deepEqual(blocks.map(block => [laneName(block), block.from, block.to]), [['SW1', 200000, 260000], ['SW1', 360000, 660000], ['SW2', 360000, 660000], ['J5 S1', 660000, 710000]]);
  assert.deepEqual([points.length, end], [3, 710000]);
  assert.deepEqual(again(steps), steps);
});

test('the scripts of the examples come back as they were', () => {
  for (const name of ['car', 'console', 'cubesat', 'musickit', 'printer', 'remote', 'scale', 'theremin', 'tilt']) {
    const read = JSON.parse(fs.readFileSync(new URL(`../projects/${name}/test.json`, import.meta.url)));
    assert.deepEqual(writeScript(read, readScript(read)), read, name);
  }
});

test('a moved press changes the waits and the order, not the other steps', () => {
  const steps = [{ wait: '100ms' }, { tap: 'A' }, { wait: '100ms' }, { tap: 'B' }], read = readScript(script(steps));
  assert.deepEqual(writeScript(script(steps), moved(read, 0, 300000, 300000)).steps, [{ wait: '260ms' }, { tap: 'B' }, { wait: '80ms' }, { tap: 'A' }]);
  assert.deepEqual(writeScript(script(steps), moved(read, 1, 0, 40000)).steps, [{ wait: '100ms' }, { tap: 'A' }, { wait: '100ms' }, { press: 'B' }, { wait: '100ms' }, { release: 'B' }]);
  assert.deepEqual(writeScript(script(steps), without(read, 0)).steps, [{ wait: '260ms' }, { tap: 'B' }]);
  assert.equal(moved(read, 0, -900000, -900000).blocks[0].from, 0);
});

test('a press does not pass another one of the same button', () => {
  const read = readScript(script([{ tap: 'A' }, { wait: '100ms' }, { tap: 'A' }]));
  const { from, to } = moved(read, 0, 500000, 500000).blocks[0];
  assert.deepEqual([from, to], [100000, 160000]);
  assert.equal(moved(read, 0, 0, 900000).blocks[0].to, 160000);
});

test('a press can be added to an empty script', () => {
  const read = added(readScript(script([])), { part: 'J5', do: 'touch', value: 'S2' });
  assert.deepEqual(writeScript(script([]), read).steps, [{ wait: '100ms' }, { do: { part: 'J5', do: 'touch', value: 'S2' } }, { wait: '200ms' }, { do: { part: 'J5', do: 'release', value: 'S2' } }]);
});

test('a run remembers which button was down, and forgets it on reset', () => {
  const record = createRecord(), see = (t, closed) => record.see(t, { BT1: { kind: 'button', closed }, SW1: { kind: 'switch', closed: true }, D1: { kind: 'led' } });
  see(0, false); see(1, true); see(2, false); see(3, true); see(4, true);
  assert.deepEqual(record.shown(0, 4), [{ name: 'BT1', spans: [[0.25, 0.5], [0.75, 1]] }]);
  assert.deepEqual(record.shown(1.5, 2.5), [{ name: 'BT1', spans: [[0, 0.5]] }]);
  see(0.5, false);
  assert.deepEqual(record.shown(0, 4), []);
  assert.equal(stepsPath([[0.25, 0.5]], share => share * 100, 2, 10), 'M0 10H25.0V2H50.0V10H100');
});
