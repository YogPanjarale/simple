// SPICE files on the page: which they are, what they hold, and that a project keeps them.
import assert from 'node:assert/strict';
import test from 'node:test';

import { checklist } from '../desk/arrive.js';
import { bundle, unbundle } from '../desk/bundle.js';
import { holdsModels, modelNames } from '../desk/spice.js';
import { wanted } from '../wokwi.js';

const file = (name, content = '') => ({ name, bytes: new TextEncoder().encode(content) });
const models = file('p/parts/Models.LIB', '* made up\n.model QA NPN(BF=100)\n.SUBCKT PAIR C B E\n.model QIN NPN(BF=50)\nQ1 C B E QIN\n.ends\n.model DA D(IS=1n)\n.model SWITCHY SW(RON=1)\n');

test('files with these endings are taken, and only those with a model are models', () => {
  for (const name of ['a.lib', 'a.MOD', 'a.sub', 'a.spice']) assert.ok(wanted(name), name);
  assert.ok(holdsModels(models));
  assert.ok(!holdsModels(file('go.mod', 'module example\n')));
  assert.ok(!holdsModels(file('old.lib', 'EESchema-LIBRARY Version 2.4\n')));
});

test('the names are those a part can have: not the models inside a subcircuit', () => {
  assert.deepEqual(modelNames([models, file('main.py', '.model X D()')]), ['QA', 'PAIR', 'DA']);
});

test('an exported project keeps the model file as text, and gives it back', () => {
  const made = bundle({ name: 'p', files: [file('p/diagram.json', '{}'), models] });
  assert.match(new TextDecoder().decode(made.bytes), /"text": "\* made up/);
  const back = unbundle([{ name: made.name, bytes: made.bytes }]);
  assert.deepEqual(back.files.find(({ name }) => name === models.name).bytes, models.bytes);
});

test('the list of what was given names the model files', () => {
  const drawing = file('p/diagram.json', JSON.stringify({ parts: [], connections: [] }));
  const found = checklist([drawing, models]).find(({ what }) => what === 'SPICE models');
  assert.deepEqual([found.state, found.detail], ['extra', 'Models.LIB']);
});
