// What a person who arrives needs: what is missing from their files, what they opened before,
// whether a part is known, and a hint at the right moment. No browser objects.
import { mainOf, withPython } from './python.js';
import { asDiagram } from './circuit-text.js';
import { base, pickBoard, pickFiles, programs, sources } from '../wokwi.js';

const BUILD = [
  ['Arduino IDE', 'Sketch, Export Compiled Binary. The .bin file is then in the folder "build" of the sketch.'],
  ['PlatformIO', 'Build. The file is .pio/build/(your board)/firmware.bin.'],
  ['ESP-IDF', 'idf.py build. The file is in the folder "build" and has the name of the project.'],
];

/**
 * What the files of a person hold and what is still missing: `{ state, what, detail, ways, choose }` for each
 * thing, where `state` is 'found', 'missing' or 'extra'. `rom` tells whether the start file of the Pico is there.
 */
export function checklist(given, { needsRom = false, rom = false, python = null } = {}) {
  const { files: read, circuit: drawn, problems } = asDiagram(given), files = withPython(read, python, needsRom), main = mainOf(files), board = pickBoard(files), list = [];
  const picked = board ? null : pickFiles(files), circuit = board ? board.files[0] : picked.drawing;
  if (board && board.files.filter(file => /\.kicad_pcb$/i.test(file.name)).length > 1) {
    const all = board.files.filter(file => /\.kicad_pcb$/i.test(file.name));
    list.push({ state: 'missing', what: 'The circuit', detail: 'There is more than one board. Which one?', choose: all.map(file => file.name) });
  } else if (problems.length) list.push({ state: 'missing', what: 'The circuit', detail: problems.slice(0, 5).map(({ line, text, advice }) => `Line ${line}: ${text} ${advice}`.trim()).join(' ') });
  else if (drawn) list.push({ state: 'found', what: 'The circuit', detail: drawn.name || 'drawn here' });
  else if (circuit && (board || picked.diagram)) list.push({ state: 'found', what: 'The circuit', detail: base(circuit.name) });
  else if (circuit) list.push({ state: 'missing', what: 'The circuit', detail: picked.problem });
  else {
    const zip = files.find(file => /\.zip$/i.test(file.name));
    list.push({ state: 'missing', what: 'The circuit', detail: zip ? `${base(zip.name)} is packed. Unpack it and add the folder inside.` : 'Add a board from KiCad (.kicad_pcb) or the diagram.json of a Wokwi project.' });
  }

  const all = programs(files), kinds = [...new Set(all.map(file => stem(file.name)))], source = sources(files)[0];
  if (picked?.program) list.push({ state: 'found', what: 'The program', detail: base(picked.program.name) });
  else if (kinds.length > 1) list.push({ state: 'missing', what: 'The program', detail: 'There is more than one. Which one?', choose: kinds.map(kind => all.find(file => stem(file.name) === kind).name) });
  else if (all.length) list.push({ state: 'found', what: 'The program', detail: base(all[0].name) });
  else if (main && needsRom && !board) {
    list.push({ state: 'found', what: 'The program', detail: base(main.name) });
    list.push({ state: 'missing', what: 'MicroPython', detail: 'It runs Python on the Pico. Add its .uf2 file once; this browser keeps it.', python: true });
  } else {
    const asked = picked?.asked ? `Your wokwi.toml asks for ${picked.asked}. ` : '';
    const detail = source ? `${asked}${base(source.name)} is the source. SIMPLE runs the finished program, so build it once and add that file.` : `${asked}Add the finished program: .bin, .elf or .uf2.`;
    list.push({ state: 'missing', what: 'The program', detail, ways: BUILD, write: needsRom && !board && !source });
  }
  if (needsRom) {
    list.push(rom
      ? { state: 'found', what: 'The start file of the Pico', detail: 'kept in this browser' }
      : { state: 'missing', what: 'The start file of the Pico', detail: 'Raspberry Pi offers it. It is needed once; this browser keeps it.', rom: true });
  }
  if (files.some(file => base(file.name) === 'test.json')) list.push({ state: 'extra', what: 'A run-through', detail: 'test.json: steps that are played and checked' });
  return list;
}
export const stem = name => base(name).replace(/(\.merged)?\.(bin|elf|uf2)$/i, '');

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
  const large = given.reduce((sum, file) => sum + file.bytes.length, 0) > LARGEST;
  if (large && !isDrawn(project)) return rest;
  // Of a drawing at least the circuit stays; the program can be added again.
  const files = large ? given.filter(({ name }) => /\.simple$/i.test(name)) : given;
  return shortened([{ id, name, when, given: files, changes, wokwi, kicad, needsRom }, ...rest]);
}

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
  if (findings && !looked && !gone.has('finding')) return ['finding', 'SIMPLE found something. Choose the mark on the part to see why, and what to do.'];
  if (!findings && running && seconds > 6 && !own && !gone.has('own')) return ['own', 'Your own circuit opens here too: choose the project name at the top left.'];
  return null;
}
