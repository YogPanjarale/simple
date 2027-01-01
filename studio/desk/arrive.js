// What a person who arrives needs: what is missing from their files, what they opened before,
// whether a part is known, and a hint at the right moment. No browser objects.
import { mainOf, withPython } from './python.js';
import { asDiagram } from './circuit-text.js';
import { SPICE } from './spice.js';
import { base, boardsOf, pickBoard, pickFiles, programs, sources, standsAlone } from '../wokwi.js';

const BUILD = [
  ['Arduino IDE', 'Sketch > Export Compiled Binary. Output: build/ in the sketch folder.'],
  ['PlatformIO', 'Build. Output: .pio/build/<board>/firmware.bin.'],
  ['ESP-IDF', 'idf.py build. Output: build/<project>.bin.'],
];

/**
 * What the files of a person hold and what is still missing: `{ state, what, detail, ways, choose }` for each
 * thing, where `state` is 'found', 'missing' or 'extra'. `rom` tells whether the start file of the Pico is there.
 */
export function checklist(given, { needsRom = false, rom = false, python = null } = {}) {
  const { files: read, circuit: drawn, problems } = asDiagram(given), files = withPython(read, python, needsRom), main = mainOf(files), board = pickBoard(files), list = [];
  const picked = board ? null : pickFiles(files), circuit = board ? board.files[0] : picked.drawing;
  const pcbs = board?.files.filter(file => /\.kicad_pcb$/i.test(file.name)) ?? [];
  if (board?.several) {
    const all = pcbs;
    list.push({ state: 'missing', what: 'Circuit', detail: 'Several boards found. Select one.', choose: all.map(file => file.name) });
  } else if (problems.length) list.push({ state: 'missing', what: 'Circuit', detail: problems.slice(0, 5).map(({ line, text, advice }) => `Line ${line}: ${text} ${advice}`.trim()).join(' ') });
  else if (drawn) list.push({ state: 'found', what: 'Circuit', detail: drawn.name || 'unnamed circuit' });
  else if (circuit && (board || picked.diagram)) list.push({ state: 'found', what: 'Circuit', detail: (board?.named ? pcbs : [circuit]).map(file => base(file.name)).join(', ') });
  else if (circuit) list.push({ state: 'missing', what: 'Circuit', detail: picked.problem });
  else {
    const zip = files.find(file => /\.zip$/i.test(file.name));
    list.push({ state: 'missing', what: 'Circuit', detail: zip ? `${base(zip.name)} is an archive. Extract it and add the folder.` : 'Add a .kicad_pcb (KiCad) or diagram.json (Wokwi) file.' });
  }

  const all = programs(files), kinds = [...new Set(all.map(file => stem(file.name)))], source = sources(files)[0];
  if (picked?.diagram && standsAlone(picked.diagram)) { /* No controller: no firmware. */ }
  else if (picked?.program) list.push({ state: 'found', what: 'Firmware', detail: picked.programs.map(file => base(file.name)).join(', ') });
  // The project file of several boards says which chip runs which.
  else if (board?.named && all.length) list.push({ state: 'found', what: 'Firmware', detail: all.map(file => base(file.name)).join(', ') });
  else if (all.length && picked?.diagram && boardsOf(picked.diagram).length > 1) list.push({ state: 'missing', what: 'Firmware', detail: picked.problem, ways: BUILD });
  else if (kinds.length > 1) list.push({ state: 'missing', what: 'Firmware', detail: 'Several firmware files found. Select one.', choose: kinds.map(kind => all.find(file => stem(file.name) === kind).name) });
  else if (all.length) list.push({ state: 'found', what: 'Firmware', detail: base(all[0].name) });
  else if (main && needsRom && !board) {
    list.push({ state: 'found', what: 'Firmware', detail: base(main.name) });
    list.push({ state: 'missing', what: 'MicroPython', detail: 'Required for .py files. Add the .uf2 file; it is stored in this browser.', python: true });
  } else {
    const asked = picked?.asked ? `wokwi.toml refers to ${picked.asked}. ` : '';
    const detail = source ? `${asked}${base(source.name)} is source code. Compile it and add the resulting firmware file.` : `${asked}Add the compiled firmware: .bin, .elf or .uf2, or .hex for the ATmega328P.`;
    list.push({ state: 'missing', what: 'Firmware', detail, ways: BUILD, write: needsRom && !board && !source });
  }
  if (needsRom) {
    list.push(rom
      ? { state: 'found', what: 'RP2040 boot ROM', detail: 'stored in this browser' }
      : { state: 'missing', what: 'RP2040 boot ROM', detail: 'Download it from Raspberry Pi, then load it here. It is stored in this browser.', rom: true });
  }
  const spice = files.filter(file => SPICE.test(file.name));
  if (spice.length) list.push({ state: 'extra', what: 'SPICE models', detail: spice.map(file => base(file.name)).join(', ') });
  if (files.some(file => base(file.name) === 'test.json')) list.push({ state: 'extra', what: 'Test script', detail: 'test.json' });
  return list;
}
export const stem = name => base(name).replace(/(\.merged)?\.(bin|elf|uf2|hex)$/i, '');

/** Without the others of its kind: what remains when the person has chosen `name`. */
export function only(files, name) {
  const boards = /\.kicad_pcb$/i.test(name);
  const same = file => (boards ? /\.kicad_pcb$/i.test(file.name) : programs(files).includes(file) && stem(file.name) !== stem(name));
  return files.filter(file => file.name === name || !same(file));
}

export const KEPT = 3, DRAWN = 30, LARGEST = 20e6;
/** A circuit that was drawn here may be nowhere else, so many of them are kept. */
export const isDrawn = ({ given }) => Boolean(given?.some(({ name }) => /\.simple$/i.test(name)));
/** `name`, or with a number behind it if another project of the person has it. */
export function freeName(list, name) {
  const taken = new Set(list.filter(({ id }) => id === 'own').map(old => old.name));
  let free = name;
  for (let n = 2; taken.has(free); n++) free = `${name} ${n}`;
  return free;
}
const shortened = list => {
  let drawn = 0, others = 0;
  return list.filter(old => (isDrawn(old) ? ++drawn <= DRAWN : ++others <= KEPT));
};
/** The last projects with this one first. Of an own one the files are kept, unless they are large. */
export function withRecent(list, project, when) {
  const { id, name, given, changes, wokwi, kicad, needsRom } = project;
  const same = old => old.id === id && (id !== 'own' || old.name === name);
  const rest = list.filter(old => !same(old));
  if (id !== 'own') return shortened([{ id, name, when }, ...rest]);
  // Until the new picture is taken the old one stands.
  const preview = list.find(same)?.preview;
  const large = given.reduce((sum, file) => sum + file.bytes.length, 0) > LARGEST;
  if (large && !isDrawn(project)) return rest;
  // Of a drawing at least the circuit stays; the program can be added again.
  const files = large ? given.filter(({ name }) => /\.simple$/i.test(name)) : given;
  return shortened([{ id, name, when, given: files, changes, wokwi, kicad, needsRom, preview }, ...rest]);
}
/** The list with a picture for this project of the person. */
export const withPreview = (list, name, preview) => list.map(old => (old.id === 'own' && old.name === name ? { ...old, preview } : old));

const plain = text => text.toLowerCase().replace(/[^a-z0-9]/g, '');
/**
 * Known parts for what was typed, the best first. `known` holds `[name, kind]`. A name with an x stands for any
 * letter or digit there, and a longer name than ours is one of its variants: AMS1117-3.3V is an AMS1117-3.3.
 */
export function lookUp(known, typed) {
  const wanted = plain(typed);
  if (wanted.length < 2) return [];
  const rank = ([name, kind]) => {
    const mine = plain(name);
    if (mine === wanted) return 0;
    if (mine.startsWith(wanted)) return 1;
    if (mine.length > 3 && new RegExp(`^${mine.replace(/(?<=\d|^)x/g, '[a-z0-9]')}`).test(wanted)) return 2;
    if (mine.includes(wanted)) return 3;
    return plain(kind).includes(wanted) ? 4 : 9;
  };
  return known.map(part => [rank(part), part]).filter(([at]) => at < 9).sort((a, b) => a[0] - b[0] || a[1][0].localeCompare(b[1][0], 'en', { numeric: true })).map(([, part]) => part);
}

/** One hint at a time, each until it was used or put away. */
export function hint({ findings, looked, seconds, own, running }, gone) {
  if (findings && !looked && !gone.has('finding')) return ['finding', 'Violation found. Select its marker for details.'];
  if (!findings && running && seconds > 6 && !own && !gone.has('own')) return ['own', 'File > Open imports a KiCad or Wokwi project.'];
  return null;
}
