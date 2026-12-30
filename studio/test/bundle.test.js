// A project in one file, and back.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';

import { ENDING, bundle, unbundle } from '../desk/bundle.js';
import { PROJECTS } from '../projects.js';
import { wanted } from '../wokwi.js';

const read = name => ({ name, bytes: new Uint8Array(fs.readFileSync(new URL(`../${name}`, import.meta.url))) });
const file = (name, text) => ({ name, bytes: new TextEncoder().encode(text) });
const same = (a, b) => assert.deepEqual(a.map(({ name, bytes }) => [name, Buffer.from(bytes).toString('hex')]), b.map(({ name, bytes }) => [name, Buffer.from(bytes).toString('hex')]));

test('Every example comes back byte for byte, with its name and changed values', () => {
  for (const project of PROJECTS) {
    const files = project.files.map(read), changes = new Map([['r1', { was: '10', value: '150' }]]);
    const one = bundle({ name: project.name, files, changes });
    assert.ok(one.name.endsWith(ENDING));
    assert.ok(wanted(one.name), 'the page takes it from a folder or a dialog');
    const back = unbundle([one]);
    assert.equal(back.name, project.name);
    assert.deepEqual(back.changes, changes);
    same(back.files, files);
  }
});

test('Bytes that are no text survive, whatever the file is called', () => {
  const files = [{ name: 'odd.txt', bytes: Uint8Array.from({ length: 256 }, (_, i) => i) }, { name: 'bom.json', bytes: Uint8Array.of(0xef, 0xbb, 0xbf, 0x7b, 0x7d) }, { name: 'empty.bin', bytes: new Uint8Array() }, { name: 'large.bin', bytes: new Uint8Array(200000).fill(255) }, file('a.toml', 'x\r\ny')];
  same(unbundle([bundle({ name: 'x', files })]).files, files);
});

test('The boot ROM is left out, and said', () => {
  const one = bundle({ name: 'pico', files: [file('b2.elf', 'x'), file('rp2040-b2.elf', 'x'), file('diagram.json', '{}')] });
  assert.deepEqual(one.left, ['b2.elf', 'rp2040-b2.elf']);
  assert.deepEqual(unbundle([one]).files.map(({ name }) => name), ['diagram.json']);
});

test('A newer program beside it counts, and what is no project is named', () => {
  const one = bundle({ name: 'lamp', files: [file('lamp/diagram.json', '{}'), file('lamp/app.bin', 'old')] });
  assert.equal(new TextDecoder().decode(unbundle([one, file('app.bin', 'new')]).files.find(({ name }) => name.endsWith('app.bin')).bytes), 'new');
  assert.equal(unbundle([file('diagram.json', '{}'), file('project.json', '{}')]), null);
  assert.throws(() => unbundle([file('a.project.json', '{')]), /not valid JSON/);
  assert.throws(() => unbundle([file('a.project.json', '{}')]), /not a SIMPLE project/);
  assert.throws(() => unbundle([file('a.project.json', '{"format":"simple-project","version":9,"files":{}}')]), /newer version/);
  assert.throws(() => unbundle([file('a.project.json', '{"format":"simple-project","version":1,"files":{"a.bin":{"base64":"*"}}}')]), /damaged/);
});

test('Each of several boards keeps its program, and a new one replaces only its own', () => {
  const list = [file('two/diagram.json', '{}'), file('two/esp.bin', 'first'), file('two/esp2.bin', 'second')];
  const one = bundle({ name: 'two', files: list });
  const read = files => Object.fromEntries(files.map(({ name, bytes }) => [name.split('/').pop(), new TextDecoder().decode(bytes)]));
  assert.deepEqual(read(unbundle([one]).files), { 'diagram.json': '{}', 'esp.bin': 'first', 'esp2.bin': 'second' });
  assert.deepEqual(read(unbundle([one, file('esp2.bin', 'new')]).files), { 'diagram.json': '{}', 'esp.bin': 'first', 'esp2.bin': 'new' });
});
