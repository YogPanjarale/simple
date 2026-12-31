// Several boards in one project: which is looked at, how they arrive, and the car example.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { deflateRawSync } from 'node:zlib';

import { boardOfName, chooseBoard } from '../desk/boardtabs.js';
import { unzip } from '../desk/unzip.js';
import { boardModel } from '../desk/boardschema.js';
import { checklist } from '../desk/arrive.js';
import { PROJECTS } from '../projects.js';
import { pickBoard } from '../wokwi.js';
import { createWasmEngine } from '../wasm-engine.js';
import { module } from './start.js';

const car = PROJECTS.find(project => project.id === 'car');
const carFiles = () => car.files.map(name => ({ name, bytes: new Uint8Array(fs.readFileSync(new URL(`../${name}`, import.meta.url))) }));
const romFile = new URL('../../engine/crates/rp2/rom/rp2040-b2.elf', import.meta.url);
const rom = fs.existsSync(romFile) ? fs.readFileSync(romFile) : null;

test('a project file that names its boards takes them all, and their programs', () => {
  const board = pickBoard(carFiles());
  assert.equal(board.several, false);
  assert.equal(board.needsRom, true);
  assert.deepEqual(board.files.map(file => file.name).sort(), car.files.filter(name => !name.endsWith('keys.json')).sort());
});

test('with only the boot ROM missing, no board or program of a project of several is asked for', () => {
  const list = checklist(carFiles(), { needsRom: true });
  assert.deepEqual(list.filter(item => item.state === 'missing').map(item => item.what), ['RP2040 boot ROM']);
  assert.equal(list.some(item => item.choose), false);
  assert.equal(list.find(item => item.what === 'Circuit').detail.split(', ').length, 3);
});

test('a part or net belongs to the board before the dot', () => {
  const boards = [{ name: 'brake', pcb: {} }, { name: 'engine', pcb: {} }];
  assert.equal(boardOfName(boards, 'engine.U1'), 'engine');
  assert.equal(boardOfName(boards, 'W1'), '');
  assert.equal(boardOfName(boards, 'engine'), '');
  assert.equal(boardOfName(undefined, 'U1.LED'), '');
  const describe = { boards };
  assert.equal(chooseBoard(describe, 'engine'), 'engine');
  assert.equal(describe.pcb.name, 'engine');
  assert.equal(chooseBoard(describe, 'none'), 'brake');
});

/** An archive as PKWARE APPNOTE 4.3 lays it out, without the checksums that nobody reads here. */
function zip(entries) {
  const parts = [], directory = [];
  let at = 0;
  for (const [name, text, packed] of entries) {
    const label = Buffer.from(name), data = Buffer.from(text), body = packed ? deflateRawSync(data) : data;
    const local = Buffer.alloc(30), entry = Buffer.alloc(46);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(label.length, 26);
    entry.writeUInt32LE(0x02014b50, 0);
    entry.writeUInt16LE(packed ? 8 : 0, 10);
    entry.writeUInt32LE(body.length, 20);
    entry.writeUInt32LE(data.length, 24);
    entry.writeUInt16LE(label.length, 28);
    entry.writeUInt32LE(at, 42);
    parts.push(local, label, body);
    directory.push(entry, label);
    at += 30 + label.length + body.length;
  }
  const end = Buffer.alloc(22), list = Buffer.concat(directory);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(list.length, 12);
  end.writeUInt32LE(at, 16);
  return new Uint8Array(Buffer.concat([...parts, list, end]));
}

test('a zip file gives the files that are wanted, stored or deflated', async () => {
  const archive = zip([['car/a.kicad_pcb', 'aaaa'.repeat(100), true], ['car/project.json', '{}', false], ['car/notes.pdf', 'x', false]]);
  const files = await unzip(archive, name => !name.endsWith('.pdf'));
  assert.deepEqual(files.map(file => [file.name, new TextDecoder().decode(file.bytes)]), [['car/a.kicad_pcb', 'aaaa'.repeat(100)], ['car/project.json', '{}']]);
  await assert.rejects(unzip(new Uint8Array(40)), /no directory/);
});

test('the car opens with its three boards, each with its own schematic', { skip: rom ? false : 'the RP2040 boot ROM is not there' }, async () => {
  const engine = createWasmEngine(module);
  const describe = await engine.open({ id: 'car', files: carFiles(), rom });
  assert.deepEqual(describe.boards.map(board => board.name), ['brake', 'dash', 'engine']);
  assert.equal(describe.pcb, undefined);
  for (const { name } of describe.boards) {
    chooseBoard(describe, name);
    const model = boardModel(describe.pcb);
    assert.ok(model.parts.length > 10, `${name} has a schematic`);
    // Parts keep their full id, by which they are selected; nets lose the board's name.
    assert.ok(model.parts.every(part => part.id.startsWith(`${name}.`)), name);
    assert.deepEqual(model.nets.filter(net => net.name.startsWith(`${name}.`)), [], name);
  }
  engine.run(0.05);
  const now = engine.snapshot();
  assert.ok(now.parts.W1.ohm > 0.05 && now.parts.W1.ohm < 0.07, `${now.parts.W1.ohm}`);
});
