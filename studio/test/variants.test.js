// Variants of an example, and the program that a person adds to one.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';

import { GROUPS, PROJECTS } from '../projects.js';
import { exampleBy, lacksProgram, programCard, variantFiles, withProgram, withVariant } from '../variants.js';
import { base, pickBoard } from '../wokwi.js';

const read = name => ({ name, bytes: new Uint8Array(fs.readFileSync(new URL(`../${name}`, import.meta.url))) });
const file = (name, text = '') => ({ name, bytes: new TextEncoder().encode(text) });
const settings = files => JSON.parse(new TextDecoder().decode(files.find(({ name }) => base(name) === 'project.json').bytes));
const full = PROJECTS.filter(project => project.group === 'full');
const by = id => exampleBy(PROJECTS, id);

// An example as one that still waits for its program.
const waiting = (id, name) => {
  const project = by(id);
  return { ...project, files: project.files.filter(path => !/\.(bin|elf|uf2)$/.test(path)), needsProgram: { name, from: 'Built elsewhere.' } };
};

test('The full projects are a group of their own, and each carries its programs', () => {
  assert.ok(GROUPS.some(([id, title]) => id === 'full' && title === 'Full projects'));
  assert.deepEqual(full.map(({ id }) => id), ['car', 'cubesat', 'safety', 'fc2', 'youmouse', 'console', 'musickit', 'printer']);
  for (const project of full) {
    for (const variant of [project, ...(project.variants ?? []).map(variant => withVariant(project, variant))]) {
      const programs = variant.files.filter(name => /\.(bin|elf|uf2)$/.test(name));
      assert.ok(programs.length && !variant.needsProgram, variant.id);
      for (const name of programs) assert.ok(read(name).bytes.length > 1000 && read(name).bytes.length < 1 << 20, name);
      assert.ok(!lacksProgram(variant, variantFiles(variant, variant.files.map(read))), variant.id);
    }
  }
  assert.ok(lacksProgram(waiting('console', 'pong.bin'), waiting('console', 'pong.bin').files.map(read)));
});

test('A variant is found by its id and changes only what it says', () => {
  const flat = by('console:flat-cell');
  assert.equal(flat.name, 'Handheld game console: Flat cell');
  assert.ok(!flat.files.some(name => base(name) === 'test.json'));
  assert.equal(settings(variantFiles(flat, flat.files.map(read))).parts.BT1.soc, 0.2);
  assert.equal(settings(variantFiles(flat, flat.files.map(read))).parts.BT1.mah, 2000);
  const programsOf = id => by(id).files.filter(name => name.endsWith('.bin')).map(base);
  assert.deepEqual(['console', 'console:screen-address', 'musickit', 'musickit:knob'].map(programsOf), [['pong.bin'], ['reaction.bin'], ['musickit-fixed.bin'], ['musickit.bin']]);
  assert.equal(by('console:no-such'), undefined);
  assert.equal(by('nothing'), undefined);
});

test('A variant may take another board and another test script', () => {
  const knob = by('console:knob'), files = variantFiles(knob, knob.files.map(read));
  assert.deepEqual(files.map(({ name }) => base(name)), ['project.json', 'console.kicad_pcb', 'pong.bin', 'test.json', 'PROGRAMS.md', 'keys.json']);
  assert.match(new TextDecoder().decode(files[3].bytes), /pin-voltage/);
});

test('Faults and first commands are added behind those of the project', () => {
  const heater = by('printer:heater'), made = settings(variantFiles(heater, heater.files.map(read)));
  assert.deepEqual(made.faults, [{ kind: 'short', pins: ['Q1.D', 'Q1.S'] }]);
  assert.deepEqual(made.start.map(({ part }) => part), ['J1', 'R9']);
  // The healthy kit has its jumper opened; the board as drawn does not.
  const kit = id => variantFiles(by(id), by(id).files.map(read));
  const bridge = /\(layer "B\.Fab"\)\s*\(uuid "6ca2be80/;
  assert.equal(settings(kit('musickit')).parts.JP4.kind, 'open');
  assert.match(new TextDecoder().decode(kit('musickit')[1].bytes), bridge);
  assert.equal(settings(kit('musickit:switch')).parts.JP4, undefined);
  assert.doesNotMatch(new TextDecoder().decode(kit('musickit:switch')[1].bytes), bridge);
});

test('The added program takes the name that is asked for, and other files are no program', () => {
  const kept = [file('projects/x/board.txt'), file('projects/x/project.json', '{}')];
  const one = withProgram(kept, [file('build/firmware.bin', 'a')], 'pong.bin');
  assert.deepEqual(one.map(({ name }) => name), ['projects/x/board.txt', 'projects/x/project.json', 'pong.bin']);
  const two = withProgram(one, [file('pong.bin', 'b')], 'pong.bin');
  assert.equal(two.filter(({ name }) => name === 'pong.bin').length, 1);
  assert.equal(new TextDecoder().decode(two.at(-1).bytes), 'b');
  assert.equal(withProgram(kept, [file('other.kicad_pcb')], 'pong.bin'), null);
  assert.equal(withProgram(kept, [file('rp2040-b2.elf')], 'marlin.bin'), null);
  assert.equal(withProgram(kept, [], 'pong.bin'), null);
});

test('The card says which program is missing and whether the boot ROM is', () => {
  const printer = waiting('printer', 'marlin.bin'), files = printer.files.map(read);
  const card = programCard(printer, files);
  assert.deepEqual(card.map(({ state, what }) => `${state} ${what}`), ['found Circuit', 'missing Firmware', 'missing RP2040 boot ROM', 'extra Test script']);
  assert.match(card[1].detail, /^Add marlin\.bin\./);
  const after = programCard(printer, withProgram(files, [file('marlin.bin', 'x')], 'marlin.bin'), { rom: true });
  assert.ok(after.every(({ state }) => state !== 'missing'));
});

test('Each board of the examples is read, and no file names a place on a computer', () => {
  for (const project of full) {
    for (const name of project.files.filter(name => /\.(kicad_pcb|json|txt)$/.test(name))) {
      assert.doesNotMatch(new TextDecoder().decode(read(name).bytes), /users.yog|\/home\/yog|mnt\/d\/projects|d:.projects|c:.users/i, name);
    }
    if (project.kicad) assert.equal(pickBoard(project.files.map(read)).several, false);
  }
});
