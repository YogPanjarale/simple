// The script timeline: ramps and checks as blocks, the text, the record of values, and the scripts
// of the Arduino examples in the engine.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import {
  checkName, checked, createTrace, dipped, formatScript, lastTime, lightCheck, moved, movedPoint, movedRamp,
  parseScript, plannedVolts, pressed, readScript, reason, rowsOf, signals, stepTimes, stretched, withLight, without,
  withoutPoint, writeScript,
} from '../desk/timeline.js';
import { stepText } from '../steps.js';
import { start } from './start.js';

const script = steps => ({ name: 'x', steps });
const light = (part, range) => ({ [part]: { light: range } });
const file = id => JSON.parse(fs.readFileSync(new URL(`../projects/${id}/test.json`, import.meta.url)));
const again = one => writeScript(one, readScript(one));

test('ramps and checks with a time do not move the clock', () => {
  const one = script([{ wait: '100ms' }, { ramp: { part: 'uno:supply', do: 'volts', to: 2, over: '300ms' } }, { expect: { at: '2s', state: light('red', [0, 0.02]) } }, { wait: '100ms' }, { tap: 'btn' }]);
  const { blocks, ramps, points } = readScript(one);
  assert.deepEqual([blocks[0].from, ramps[0].from, ramps[0].over, points[0].t], [200000, 100000, 300000, 2000000]);
  assert.deepEqual(stepTimes(one), [0, 100000, 2000000, 100000, 200000]);
  assert.deepEqual(readScript(again(one)).ramps.map(({ from, over, to }) => [from, over, to]), [[100000, 300000, 2]]);
  assert.equal(stepText(one.steps[1]), 'Ramp uno:supply to 2 V over 300ms');
  assert.match(stepText(one.steps[2]), /^Check at 2s: /);
});

test('the scripts of the Arduino examples come back as they were', () => {
  for (const id of ['uno', 'nano', 'zero']) assert.deepEqual(again(file(id)), file(id), id);
});

test('steps that are not drawn survive a change', () => {
  const kept = [{ set: { pot: { turn: 1 } } }, { send: { mon: 'x' } }, { fault: { part: 'R1', kind: 'open' } }, { expect: { within: '1s', serial: { mon: 'up' } } }, { expect: { volts: { '3V3': [3, 3.6] } } }];
  const one = { ...script([...kept, { wait: '1s' }, { tap: 'A' }]), go_on: true };
  const model = readScript(one);
  const next = writeScript(one, moved(model, 0, 500000, 500000));
  assert.deepEqual(next.steps.filter(step => !('wait' in step || 'tap' in step)), kept);
  assert.equal(next.go_on, true);
  assert.deepEqual(writeScript(one, without(model, 0)).steps.filter(step => !('wait' in step)), kept);
});

test('a check that is placed, moved or stretched gets its own time', () => {
  const state = light('red', [0.1, 1]);
  const one = script([{ wait: '500ms' }, { expect: { within: '200ms', state } }]);
  const model = readScript(one);
  assert.deepEqual(writeScript(one, movedPoint(model, 0, 1000000)).steps, [{ expect: { at: '1500ms', within: '200ms', state } }]);
  assert.deepEqual(writeScript(one, stretched(model, 0, 300000)).steps, [{ expect: { at: '500ms', within: '500ms', state } }]);
  assert.deepEqual(writeScript(script([]), checked(readScript(script([])), 1230000, state)).steps, [{ expect: { at: '1230ms', within: '200ms', state } }]);
  assert.deepEqual(writeScript(one, withoutPoint(model, 0)).steps, []);
});

test('a press moved into the wait of a check gives the check its time', () => {
  const one = script([{ expect: { within: '2s', serial: { mon: 'up' } } }, { tap: 'A' }]);
  const model = readScript(one, [2000000]);
  assert.deepEqual([model.points[0].wide, model.blocks[0].from], [2000000, 2000000]);
  assert.deepEqual(writeScript(one, model), one);
  assert.deepEqual(writeScript(one, moved(model, 0, -1000000, -1000000)).steps, [{ expect: { at: '0s', within: '2s', serial: { mon: 'up' } } }, { wait: '1s' }, { tap: 'A' }]);
});

test('presses, ramps and dips are added where they are wanted', () => {
  const empty = readScript(script([]));
  const one = writeScript(script([]), pressed(empty, { part: 'A', do: 'press' }, 400000));
  assert.deepEqual(one.steps, [{ wait: '400ms' }, { press: 'A' }, { wait: '200ms' }, { release: 'A' }]);
  assert.equal(pressed(readScript(one), { part: 'A', do: 'press' }, 500000).blocks.length, 1);
  const dip = dipped(empty, 'V1', 1000000, 2, 5);
  assert.deepEqual(writeScript(script([]), dip).steps, [{ wait: '1s' }, { ramp: { part: 'V1', do: 'volts', to: 2, over: '50ms' } }, { wait: '250ms' }, { ramp: { part: 'V1', do: 'volts', to: 5, over: '50ms' } }]);
  assert.deepEqual([900000, 1025000, 1100000, 2000000].map(t => plannedVolts(dip.ramps, 'V1', t, 5)), [5, 3.5, 2, 5]);
  assert.deepEqual(writeScript(script([]), movedRamp(dip, 0, 0, 100000)).steps[1], { ramp: { part: 'V1', do: 'volts', to: 2, over: '150ms' } });
  assert.equal(lastTime(dip), 1300000);
});

test('the text says what is wrong and on which line', () => {
  const good = formatScript(file('uno'));
  assert.deepEqual(parseScript(good).script, file('uno'));
  assert.equal(good.split('\n').length, file('uno').steps.length + 6);
  const bad = (from, to) => parseScript(good.replace(from, to));
  assert.deepEqual(bad('"3500ms"}', '"soon"}'), { error: 'step 2: wait: "soon" is not a time, for example "200ms" or "1.5s"', line: 5 });
  assert.equal(bad('{"tap"', '{"poke"').error, 'step 3: unknown step "poke"');
  assert.equal(bad('"at": "500ms"', '"at": -1').line, 4);
  assert.match(bad('{"tap": "btn"},', '{"tap": "btn",},').error, /^JSON: /);
  assert.equal(parseScript('{}').line, 1);
  assert.match(parseScript('{"steps": [{"ramp": {"part": "V", "do": "volts", "to": 99, "over": "1s"}}]}').error, /0 to 60/);
});

test('checks of LED light are drawn, others are named', () => {
  const step = { expect: { state: { ...light('red', [0.1, 1]), ...light('green', [0, 0.02]) } } };
  assert.equal(checkName(step), 'red on, green off');
  assert.ok(lightCheck(step) && !lightCheck({ expect: { volts: {} } }) && !lightCheck({ expect: { state: { J4: { amps: [0, 1] } } } }));
  assert.deepEqual(withLight(step, 'green', null).expect.state, light('red', [0.1, 1]));
  assert.deepEqual(signals(script([step, { expect: { state: { J4: { amps: 1 } }, volts: { '3V3': 3.3 } } }])).map(({ name }) => name), ['red', 'green', 'J4 amps', '3V3 V']);
  assert.deepEqual(rowsOf([[0, 10], [5, 20], [10, 30]]), [0, 1, 0]);
});

test('recorded values are kept by their changes and end where the run does', () => {
  const trace = createTrace();
  for (const [t, red] of [[0, 0], [0.1, 0], [0.2, 0.7], [0.3, 0.7]]) trace.see(t, { red });
  assert.deepEqual(trace.points('red'), [[0, 0], [0.2, 0.7]]);
  assert.deepEqual([trace.at('red', 0.15), trace.at('red', 0.3), trace.at('red', 0.4), trace.now()], [0, 0.7, undefined, 0.3]);
  trace.see(0.05, { red: 1 });
  assert.deepEqual(trace.points('red'), [[0.05, 1]]);
});

/** Plays a script as the page does, on the example's own board. */
async function play(id, change = one => one) {
  const text = new TextEncoder().encode(JSON.stringify(change(file(id))));
  const { run, ask, last } = await start(id, files => files.map(one => (one.name.endsWith('test.json') ? { ...one, bytes: text } : one)));
  ask({ do: 'play' });
  for (let i = 0; i < 40 && !last()?.play?.finished; i++) run(0.5);
  return last().play;
}

for (const id of ['uno', 'nano', 'zero']) {
  test(`the script of ${id} passes in the engine`, async () => {
    const result = await play(id);
    assert.ok(result.finished && result.passed, JSON.stringify(result));
  });
}

test('a check that fails says what is there, under the names of the diagram', async () => {
  const result = await play('uno', one => ({ ...one, steps: [{ expect: { at: '500ms', state: light('red', [0.1, 1]) } }] }));
  assert.equal(result.passed, false);
  assert.match(result.steps[0].why[0], /^red is /);
  assert.equal(result.steps[0].have.state.red.light, 0);
  assert.equal(reason(result.steps[0]), 'red light 0, expected 0.1 to 1');
});

test('a ramp takes the supply of the Uno down and back', async () => {
  const volts = (at, range) => ({ expect: { at, state: { 'uno:supply': { volts: range } } } });
  const result = await play('uno', () => script([
    { ramp: { part: 'uno:supply', do: 'volts', to: 2, over: '300ms' } },
    volts('150ms', [3.4, 3.6]),
    volts('400ms', [2, 2]),
  ]));
  assert.ok(result.passed, JSON.stringify(result));
});
