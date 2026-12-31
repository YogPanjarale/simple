import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { assigned, createPlayer, functionsOf, give, legend, readKeys, withKeys, withoutKeys } from '../desk/keys.js';
import { PROJECTS } from '../projects.js';

const up = { keys: ['ArrowUp', 'W'], part: 'SW4', do: 'press', label: 'up', group: 'buttons' };
const left = { keys: ['ArrowLeft', 'A'], part: 'SW1', do: 'press', label: 'left', group: 'buttons' };

test('The keys are a file of the project; a broken file is reported', () => {
  const files = [{ name: 'a.kicad_pcb', bytes: new Uint8Array() }];
  assert.deepEqual(readKeys(files), { list: [], problem: '' });
  const more = withKeys(files, [up, { ...left, keys: [] }]);
  assert.deepEqual(readKeys(more).list, [up]);
  assert.deepEqual(withoutKeys(more), files);
  assert.deepEqual(withKeys(more, []), files);
  assert.match(readKeys([{ name: 'keys.json', bytes: new TextEncoder().encode('[{"part":"SW1"}]') }]).problem, /^keys\.json: each entry/);
});

test('Two keys hold one button, and a key belongs to one function', () => {
  const sent = [], player = createPlayer((...what) => sent.push(what.filter(value => value !== undefined)), () => ({}));
  assert.equal(player.press([up, left], 'w'), true);
  player.press([up, left], 'W', true);
  player.press([up, left], 'ArrowUp');
  player.release('w');
  assert.deepEqual(sent, [['SW4', 'press']]);
  player.release('ArrowUp');
  assert.deepEqual(sent, [['SW4', 'press'], ['SW4', 'release']]);
  assert.equal(player.press([up, left], 'x'), false);
  assert.deepEqual(give([up, left], 1, 'w').map(({ keys }) => keys), [['ArrowUp'], ['ArrowLeft', 'A', 'w']]);
});

test('A switch changes over, a knob moves from where it is, a pad is let go by its name', () => {
  const sent = [], states = { S: { closed: true }, P: { at: 0.98 } };
  const player = createPlayer((...what) => sent.push(what.filter(value => value !== undefined)), id => states[id]);
  const list = [{ keys: ['s'], part: 'S', do: 'toggle' }, { keys: ['p'], part: 'P', do: 'turn', step: 0.05 }, { keys: ['1'], part: 'J5', do: 'touch', value: 'S1' }, { keys: ['e'], part: 'ENC1', do: 'turn', value: 1 }];
  for (const key of ['s', 'p', '1', 'e']) player.press(list, key);
  player.press(list, 'e', true);
  player.stop();
  assert.deepEqual(sent, [['S', 'release'], ['P', 'turn', 1], ['J5', 'touch', 'S1'], ['ENC1', 'turn', 1], ['ENC1', 'turn', 1], ['J5', 'release', 'S1']]);
});

test('Every control of a board can get a key, and the corner names them in short', () => {
  const functions = functionsOf({ SW4: { kind: 'button' }, R1: { kind: 'resistor' }, ENC1: { kind: 'encoder' } });
  assert.deepEqual(functions.map(({ label }) => label), ['SW4', 'ENC1 left', 'ENC1 right', 'ENC1 press']);
  assert.deepEqual(assigned([up], functions).map(({ keys }) => keys.length), [2, 0, 0, 0]);
  assert.deepEqual(legend([up, left]).map(({ name, keys }) => [name, keys]), [['buttons', [['↑', '←'], ['W', 'A']]]]);
  const pads = [1, 2, 3, 4].map(n => ({ keys: [`${n}`], part: 'J5', do: 'touch', value: `S${n}`, group: 'touch pads' }));
  assert.deepEqual(legend(pads)[0].keys, [['1', '-', '4']]);
});

test('The keys of the examples can be read, and no key is given twice', () => {
  const files = PROJECTS.flatMap(project => (project.files ?? []).filter(name => name.endsWith('keys.json')));
  assert.ok(files.length >= 5);
  for (const name of new Set(files)) {
    const { list, problem } = readKeys([{ name, bytes: fs.readFileSync(new URL(`../${name}`, import.meta.url)) }]);
    assert.equal(problem, '', name);
    const all = list.flatMap(({ keys }) => keys.map(key => key.toLowerCase()));
    assert.equal(new Set(all).size, all.length, name);
  }
});

test('Every example with a circuit board has a preview image', () => {
  for (const project of PROJECTS.filter(({ files }) => files.some(name => name.endsWith('.kicad_pcb')))) {
    assert.ok(project.preview, project.id);
    assert.ok(fs.statSync(new URL(`../${project.preview}`, import.meta.url)).size < 200_000, project.id);
  }
});
