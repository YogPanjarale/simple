import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { controllersOf, firmwareFiles, isFirmware, updateFirmware, updateLine, withFirmware } from '../firmware.js';
import { createWasmEngine } from '../wasm-engine.js';
import { PROJECTS } from '../projects.js';
import { pickFiles } from '../wokwi.js';
import { module } from './start.js';

const encode = text => new TextEncoder().encode(text);
const file = (name, content = 'x') => ({ name, bytes: typeof content === 'string' ? encode(content) : content });
const names = files => files.map(each => each.name).sort();
const read = name => ({ name, bytes: new Uint8Array(fs.readFileSync(new URL(`../${name}`, import.meta.url))) });
const example = id => PROJECTS.find(project => project.id === id).files.map(read);

test('programs alone update the board, everything else is opened as before', () => {
  assert.ok(isFirmware([file('a.bin')]));
  assert.ok(isFirmware([file('build/a.bin'), file('build/a.elf'), file('build/a.merged.bin')]));
  assert.ok(isFirmware([file('flasher_args.json'), file('app.bin'), file('bootloader.bin')]));
  assert.ok(!isFirmware([file('a.bin'), file('b.bin')]), 'two programs are those of two boards');
  assert.ok(!isFirmware([file('a.bin'), file('diagram.json')]));
  assert.ok(!isFirmware([file('rp2040-b2.elf')]), 'the boot ROM is no program');
  assert.ok(!isFirmware([]));
});

test('the fullest form of a build is sent to the engine', () => {
  const given = [file('app.elf'), file('app.bin'), file('app.merged.bin'), file('bootloader.bin')];
  assert.deepEqual(names(firmwareFiles(given).files), ['app.merged.bin']);
  assert.match(firmwareFiles([file('a.bin'), file('b.bin')]).problem, /more than one program: a, b/);
  assert.match(firmwareFiles([file('main.ino'), file('notes.txt')]).problem, /source code/);
});

const one = [{ id: 'U1', label: 'esp', chip: 'esp32c3' }];

test('the new program takes the place of the old one in the project', () => {
  const sent = [file('new.bin')];
  const drawn = [file('p/diagram.json', '{}'), file('p/wokwi.toml', "firmware = 'old.bin'"), file('p/old.bin'), file('p/old.elf')];
  const next = withFirmware(drawn, { controller: one[0], controllers: one, sent, format: 'bin', drawing: true });
  assert.deepEqual(names(next), ['new.bin', 'p/diagram.json', 'p/wokwi.toml']);

  const board = [file('p/board.txt'), file('p/project.json', '{"board":"board.txt","firmware":{"U1":"old.bin"}}'), file('p/old.bin')];
  const written = withFirmware(board, { controller: one[0], controllers: one, sent: [file('x/new.elf')], format: 'elf' });
  assert.deepEqual(names(written), ['new.elf', 'p/board.txt', 'p/project.json']);
  assert.deepEqual(JSON.parse(new TextDecoder().decode(written.find(each => each.name === 'p/project.json').bytes)).firmware, { U1: 'new.elf' });
});

test('with several controllers only the chosen one gets the program', () => {
  const controllers = [{ id: 'a.U1', label: 'a.U1', chip: 'stm32f103' }, { id: 'b.U1', label: 'b.U1', chip: 'esp32c3' }];
  const files = [file('project.json', '{"boards":{},"firmware":{"a.U1":"run.elf","b.U1":"run.elf"}}'), file('run.elf')];
  const next = withFirmware(files, { controller: controllers[1], controllers, sent: [file('run.elf', 'new')], format: 'elf' });
  assert.deepEqual(names(next), ['project.json', 'run-2.elf', 'run.elf']);
  assert.deepEqual(JSON.parse(new TextDecoder().decode(next.find(each => each.name === 'project.json').bytes)).firmware, { 'a.U1': 'run.elf', 'b.U1': 'run-2.elf' });

  const drawn = withFirmware([file('diagram.json', '{}'), file('common.bin')], { controller: { id: 'U2', label: 'left', chip: 'esp32c3' }, controllers, sent: [file('new.bin')], format: 'bin', drawing: true });
  assert.deepEqual(names(drawn), ['common.bin', 'diagram.json', 'left.bin']);
});

test('the parts of an ESP build are kept as one image', () => {
  const list = '{"flash_files":{"0x0":"bootloader/bootloader.bin","0x10000":"app.bin"},"app":{"file":"app.bin"}}';
  const sent = [file('flasher_args.json', list), file('bootloader.bin', new Uint8Array([1, 2])), file('app.bin', new Uint8Array([3]))];
  const [, image] = withFirmware([file('diagram.json', '{}')], { controller: one[0], controllers: one, sent, format: 'esp-parts', drawing: true });
  assert.equal(image.name, 'app.merged.bin');
  assert.deepEqual([image.bytes.length, image.bytes[0], image.bytes[1], image.bytes[2], image.bytes[0x10000]], [0x10001, 1, 2, 0xff, 3]);
});

/** An open drawn example: its engine, its files and what the engine says of it. */
async function opened(id) {
  const engine = createWasmEngine(module), files = example(id);
  const picked = pickFiles(files);
  const sent = picked.diagram ? [picked.drawing, picked.program] : files;
  const describe = await engine.open({ id, files: sent, rom: null });
  const serial = seconds => {
    for (let t = 0; t < seconds; t += 0.05) engine.run(0.05);
    return (engine.snapshot().serial ?? []).map(line => line.text).join('');
  };
  return { engine, files, describe, drawing: Boolean(picked.diagram), serial };
}

test('a running drawing gets another program and keeps its knob, and the project keeps the program', async () => {
  const board = await opened('wokwi-knob');
  const [controller] = controllersOf(board.describe);
  assert.equal(controller.label, 'esp');
  assert.equal(controller.chip, 'esp32c3');
  board.engine.command({ part: board.describe.imported.names.pot1, do: 'turn', value: 0.9 });
  assert.match(board.serial(1.5), /\d/);

  const wrong = await updateFirmware(board, { given: read('projects/s3-serial/hello-s3.bin') });
  assert.equal(wrong.ok, false);
  assert.match(wrong.problems[0], /ESP32-S3/);
  assert.equal(wrong.project, board.files);
  assert.match(board.serial(1), /\d/, 'the old program still runs');
  assert.match(updateLine(wrong, 'esp', 'hello-s3.bin'), /^Firmware not written to esp: /);

  const given = read('projects/wokwi-fade/fade-c3.bin');
  const result = await updateFirmware(board, { controller: 'esp', given });
  assert.equal(result.ok, true, result.problems.join());
  assert.equal(updateLine(result, 'esp', 'fade-c3.bin'), 'Firmware written: esp (esp32c3) from fade-c3.bin (raw binary); reset.');
  assert.match(board.serial(2), /fade/i);
  assert.deepEqual(names(result.project), ['fade-c3.bin', 'projects/wokwi-knob/diagram.json', 'projects/wokwi-knob/wokwi.toml']);

  // Opened again, the project runs the new program.
  const again = pickFiles(result.project);
  assert.equal(again.program.name, 'fade-c3.bin');
  const engine = createWasmEngine(module);
  await engine.open({ id: 'own', files: [again.drawing, again.program], rom: null });
  for (let t = 0; t < 2; t += 0.05) engine.run(0.05);
  assert.match((engine.snapshot().serial ?? []).map(line => line.text).join(''), /fade/i);
});

test('a board with settings names the new program there', async () => {
  const board = await opened('esp-serial');
  const given = read('projects/wokwi-fade/fade-c3.bin');
  const result = await updateFirmware(board, { given });
  assert.equal(result.ok, true, result.problems.join());
  assert.match(board.serial(2), /fade/i);
  const settings = result.project.find(each => each.name.endsWith('project.json'));
  assert.deepEqual(JSON.parse(new TextDecoder().decode(settings.bytes)).firmware, { U1: 'fade-c3.bin' });
  const engine = createWasmEngine(module);
  await engine.open({ id: 'own', files: result.project, rom: null });
  for (let t = 0; t < 2; t += 0.05) engine.run(0.05);
  assert.match((engine.snapshot().serial ?? []).map(line => line.text).join(''), /fade/i);
});
