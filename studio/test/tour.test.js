// The guided tour ticks its steps from what can be seen of the page.
import assert from 'node:assert/strict';
import test from 'node:test';

import { STEPS, next, tick } from '../desk/tour.js';

const nothing = { time: 0, operated: false, waveforms: false, probes: 0, example: 'wokwi-knob', violations: false, found: 0, changed: false, exported: false };

test('Nothing is done at the start, and each step is done by what it names', () => {
  assert.equal(STEPS.length, 7);
  assert.deepEqual(tick([], nothing), []);
  const ways = { run: { time: 0.3 }, operate: { operated: true }, waves: { waveforms: true }, probe: { probes: 1 }, violations: { example: 'mistake', violations: true, found: 1 }, edit: { changed: true }, export: { exported: true } };
  assert.deepEqual(Object.keys(ways), STEPS.map(({ id }) => id));
  for (const [id, seen] of Object.entries(ways)) assert.deepEqual(tick([], { ...nothing, ...seen }), [id], id);
});

test('Violations count only for the example with the mistake, when they are in view and there is one', () => {
  const all = { example: 'mistake', violations: true, found: 2 };
  for (const less of [{ example: 'lock' }, { violations: false }, { found: 0 }]) assert.deepEqual(tick([], { ...nothing, ...all, ...less }), []);
});

test('A step once done stays done, and the next one is the first that is not', () => {
  let done = tick([], { ...nothing, waveforms: true });
  done = tick(done, { ...nothing, time: 1 });
  assert.deepEqual(done, ['run', 'waves']);
  assert.equal(next(done), 1);
  assert.equal(next([]), 0);
  assert.equal(next(STEPS.map(({ id }) => id)), null);
});
