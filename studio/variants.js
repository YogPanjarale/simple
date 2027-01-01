// Variants of an example and examples whose program is not part of them. No browser objects.
//
// A project may name `needsProgram: { name, from }`, a program that its visitor adds, and a list
// `variants` of `{ id, name, what, finds }` with any of `swap` (other files of the same folder),
// `parts` (settings merged into project.json), `firmware` (programs by chip, for a project.json
// that names them), `cut` (ids of copper drawings taken off the board),
// `faults`, `start` (commands), `script` (the test
// script: `true` keeps the project's, a file name takes that one) and `needsProgram`.
import { base, programs } from './wokwi.js';

const inFolder = (path, name) => path.slice(0, path.lastIndexOf('/') + 1) + name;

/** The project as this variant of it: an example of its own, with id `project:variant`. */
export function withVariant(project, variant) {
  let files = project.files.map(path => (variant.swap?.[base(path)] ? inFolder(path, variant.swap[base(path)]) : path));
  if (variant.script !== true) files = files.flatMap(path => (base(path) !== 'test.json' ? [path] : variant.script ? [inFolder(path, variant.script)] : []));
  const { variants, ...rest } = project;
  return {
    ...rest,
    id: `${project.id}:${variant.id}`,
    name: `${project.name}: ${variant.name}`,
    hint: variant.what,
    needsProgram: variant.needsProgram ?? project.needsProgram,
    files,
    edit: variant,
  };
}

/** The example with this id, also one of a variant, or undefined. */
export function exampleBy(projects, id) {
  const [main, variant] = String(id).split(':');
  const project = projects.find(each => each.id === main);
  if (!variant) return project;
  const chosen = project?.variants?.find(each => each.id === variant);
  return chosen && withVariant(project, chosen);
}

/** The files of an example as fetched, with the changes of its variant made to them. */
export function variantFiles(project, files) {
  const edit = project.edit;
  if (!edit) return files;
  return files.map(file => {
    if (typeof edit.script === 'string' && base(file.name) === edit.script) return { ...file, name: inFolder(file.name, 'test.json') };
    if (edit.cut && /\.kicad_pcb$/i.test(file.name)) return { ...file, bytes: cutCopper(file.bytes, edit.cut) };
    if (base(file.name) !== 'project.json' || !(edit.parts || edit.firmware || edit.faults || edit.start)) return file;
    const settings = JSON.parse(new TextDecoder().decode(file.bytes));
    for (const [part, changes] of Object.entries(edit.parts ?? {})) {
      settings.parts = { ...settings.parts, [part]: { ...settings.parts?.[part], ...changes } };
    }
    if (edit.firmware) settings.firmware = { ...settings.firmware, ...edit.firmware };
    if (edit.faults) settings.faults = [...settings.faults ?? [], ...edit.faults];
    if (edit.start) settings.start = [...settings.start ?? [], ...edit.start];
    return { ...file, bytes: new TextEncoder().encode(JSON.stringify(settings, null, 2)) };
  });
}

/** The board with these drawings moved from copper to the fabrication layer, as with a knife. */
function cutCopper(bytes, ids) {
  let text = new TextDecoder().decode(bytes);
  for (const id of ids) {
    const drawing = new RegExp(`\\(layer "([FB])\\.Cu"\\)(\\s*\\(uuid "${id}"\\))`);
    if (!drawing.test(text)) throw new Error(`the board has no copper drawing ${id}`);
    text = text.replace(drawing, '(layer "$1.Fab")$2');
  }
  return new TextEncoder().encode(text);
}

// The boot ROM has a place of its own on the page: it is never the program.
const isProgram = file => programs([file]).length === 1 && !/^(rp2040-)?b2\.elf$/i.test(base(file.name));

/** Whether the project still waits for its program. */
export const lacksProgram = (project, files) => Boolean(project.needsProgram) && !files.some(isProgram);

/**
 * The files with what was added as the program, under the name that the project asks for, or
 * null if something else is among the added files. The content says what form it has.
 */
export function withProgram(files, added, wanted) {
  if (!added.length || !added.every(isProgram)) return null;
  const chosen = added.find(file => base(file.name) === wanted) ?? added.at(-1);
  return [...files.filter(file => !isProgram(file)), { ...chosen, name: wanted }];
}

/** The card "Missing files" of such a project, in the form of `checklist`. */
export function programCard(project, files, { rom = false } = {}) {
  const { name, from } = project.needsProgram;
  const circuit = files.find(file => /\.kicad_pcb$|(^|\/)board\.txt$/i.test(file.name));
  const list = [{ state: 'found', what: 'Circuit', detail: circuit ? base(circuit.name) : project.name }];
  list.push(lacksProgram(project, files)
    ? { state: 'missing', what: 'Firmware', detail: `Add ${name}. ${from}` }
    : { state: 'found', what: 'Firmware', detail: name });
  if (project.needsRom) {
    list.push(rom
      ? { state: 'found', what: 'RP2040 boot ROM', detail: 'stored in this browser' }
      : { state: 'missing', what: 'RP2040 boot ROM', detail: 'Download it from Raspberry Pi, then load it here. It is stored in this browser.', rom: true });
  }
  if (files.some(file => base(file.name) === 'test.json')) list.push({ state: 'extra', what: 'Test script', detail: 'test.json' });
  return list;
}
