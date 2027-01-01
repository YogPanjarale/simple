// "Update firmware": another program for a controller of the open project. No browser objects:
// plain data in and out, so that the page and any other caller use the same function.
//
// The engine writes the flash of the running chip and pulses its reset input (`update_firmware`
// of the board's `Session`); here are the choice of the files and the new list of the project's
// files, so that the project that is exported or opened again has the new program.
import { base, programStem, programs } from './wokwi.js';

const LIST = 'flasher_args.json';
const ENDINGS = /\.(bin|elf|uf2|hex)$/i;
/** Left out when a project is opened, whatever its ending: see `programs`. */
const PIECE = /bootloader|partition|boot_app0|ota_data|(^|\/)boot\./i;
/** The boot ROM of the RP2040 has a place of its own: it is never the program. */
const BOOT_ROM = /^(rp2040-)?b[012]\.(elf|bin)$/i;
const SOURCE = /\.(ino|c|cpp|cc|h|hpp|s|py|rs|go|zig)$/i;

const text = bytes => new TextDecoder().decode(bytes);
const json = file => { try { return JSON.parse(text(file.bytes)); } catch { return null; } };

/**
 * Whether these dropped files are a program and nothing else, which updates the open project:
 * one program in one or several forms, or `flasher_args.json` with its files.
 */
export function isFirmware(files) {
  if (files.some(file => BOOT_ROM.test(base(file.name)))) return false;
  if (files.some(file => base(file.name) === LIST)) return true;
  return files.length > 0 && files.every(file => ENDINGS.test(file.name)) && new Set(files.map(programStem)).size === 1;
}

/**
 * The files that go to the engine, out of those the person gave: `{ files }`, or
 * `{ problem }`. One build leaves the same program in several forms; the fullest one is taken.
 */
export function firmwareFiles(given) {
  if (given.some(file => base(file.name) === LIST)) {
    return { files: given.filter(file => base(file.name) === LIST || /\.bin$/i.test(file.name)) };
  }
  if (given.length === 1) return { files: given };
  const found = programs(given);
  if (!found.length) {
    const source = given.find(file => SOURCE.test(file.name));
    return { problem: source ? `${base(source.name)} is source code; compile it and give the .bin, .elf or .uf2 file, or .hex for the ATmega328P` : 'give a .bin, .elf or .uf2 file, or .hex for the ATmega328P' };
  }
  const stems = [...new Set(found.map(programStem))];
  if (stems.length > 1) return { problem: `more than one program: ${stems.join(', ')}. Give only one of them` };
  const rank = file => [/\.merged\.bin$/i, /\.uf2$/i, /\.bin$/i, /\.hex$/i, /\.elf$/i].findIndex(form => form.test(file.name));
  return { files: [[...found].sort((a, b) => rank(a) - rank(b))[0]] };
}

/**
 * The controllers of an open project: `{ id, label, chip }`, `id` as the engine knows the chip
 * and `label` as the person does (the id in the diagram).
 */
export function controllersOf(describe) {
  const drawn = describe.imported?.controllers ?? [];
  return (describe.controllers ?? []).map(({ id, chip }) => ({ id, chip, label: drawn.find(board => board.name === id)?.id ?? id }));
}

const isSettings = value => value && typeof value === 'object' && ['board', 'boards', 'parts', 'power', 'rules'].some(key => value[key] !== undefined);

/** The files of a build of several parts as one image of the flash, for the project to keep. */
function merged(sent) {
  const list = json(sent.find(file => base(file.name) === LIST));
  const parts = Object.entries(list.flash_files).map(([at, name]) => {
    const file = sent.find(each => each.name === name || each.name.endsWith(`/${name}`)) ?? sent.find(each => base(each.name) === base(name));
    return { at: Number(at), bytes: file.bytes };
  });
  const image = new Uint8Array(Math.max(...parts.map(part => part.at + part.bytes.length))).fill(0xff);
  for (const { at, bytes } of parts) image.set(bytes, at);
  const app = base(list.app?.file ?? 'firmware.bin').replace(ENDINGS, '');
  return { name: `${app}.merged.bin`, bytes: image };
}

/**
 * The files of the project with the new program in place of the old one of this controller.
 * `controller` is one of `controllers`, `sent` what the engine took, `format` what it made of it.
 */
export function withFirmware(files, { controller, controllers, sent, format, drawing = false }) {
  const program = format === 'esp-parts' ? merged(sent) : { name: base(sent[0].name), bytes: sent[0].bytes };
  const ending = format === 'esp-parts' ? 'bin' : format;
  let stem = program.name.replace(ENDINGS, '');
  if (PIECE.test(program.name)) stem = 'firmware';
  const several = controllers.length > 1;
  const settingsFile = files.find(file => /\.json$/i.test(file.name) && !/(^|\/)(diagram|test|flasher_args)\.json$/.test(file.name) && isSettings(json(file)));
  const settings = settingsFile && json(settingsFile);
  const board = files.find(file => /\.kicad_pcb$|(^|\/)board\.txt$/i.test(file.name));

  let old = new Set();
  // Several boards of a diagram find their programs by name.
  if (several && drawing) {
    stem = controller.label;
    old = new Set(programs(files).filter(file => programStem(file) === controller.label));
  } else if (several) {
    const named = settings?.firmware?.[controller.id];
    const others = Object.entries(settings?.firmware ?? {}).filter(([id]) => id !== controller.id).map(([, name]) => base(String(name)));
    if (named && !others.includes(base(named))) old = new Set(programs(files).filter(file => base(file.name) === base(named)));
  } else {
    old = new Set([...programs(files), ...files.filter(file => base(file.name) === LIST)]);
  }
  const kept = files.filter(file => !old.has(file));
  let name = `${stem}.${ending}`;
  if (several && !drawing) {
    // Not the name of a program that another controller keeps.
    for (let number = 2; kept.some(file => base(file.name) === name); number += 1) name = `${stem}-${number}.${ending}`;
  }
  const added = [...kept.filter(file => base(file.name) !== name), { name, bytes: program.bytes }];
  // A board says in its settings which chip runs what.
  if (drawing || !(settings?.firmware || several)) return added;
  const next = { ...(settings ?? (board && { board: base(board.name) })), firmware: { ...settings?.firmware, [controller.id]: name } };
  const written = { name: settingsFile?.name ?? 'project.json', bytes: new TextEncoder().encode(`${JSON.stringify(next, null, 2)}\n`) };
  return settingsFile ? added.map(file => (file === settingsFile ? written : file)) : [...added, written];
}

/**
 * Gives a controller of the running project another program.
 *
 * `project`: `{ engine, files, describe, drawing }` with `engine.update(id, files)` (answers or
 * resolves to what `update_firmware` of the engine says), the project's files as
 * `{ name, bytes }`, the engine's description of the open board and whether the project is a
 * drawn circuit (a diagram). `controller`: its id in the board or in the diagram, optional with
 * only one. `given`: the new program, `{ name, bytes }` or several for an ESP build.
 *
 * Answers `{ ok, controller, chip, format, files, problems, project }`, `project` being the new
 * list of the project's files. With a problem the old program runs on and `project` is the old list.
 */
export async function updateFirmware({ engine, files, describe, drawing = false }, { controller, given }) {
  const list = Array.isArray(given) ? given : [given];
  const failed = problem => ({ ok: false, controller: controller ?? null, chip: null, format: null, files: [], problems: [problem], project: files });
  const chosen = firmwareFiles(list);
  if (chosen.problem) return failed(chosen.problem);
  const controllers = controllersOf(describe);
  const found = controller ? controllers.find(each => each.id === controller || each.label === controller) : controllers.length === 1 ? controllers[0] : null;
  if (controller && !found) return failed(`${controller} is no controller of this board`);
  let answer;
  try {
    answer = await engine.update(found?.id ?? '', chosen.files);
  } catch (error) {
    return failed(String(error.message ?? error));
  }
  if (!answer.ok) return { ...answer, project: files };
  const target = found ?? controllers.find(each => each.id === answer.controller);
  return { ...answer, project: withFirmware(files, { controller: target, controllers, sent: chosen.files, format: answer.format, drawing }) };
}

/** The line that the Console gets. */
export function updateLine(result, label, names) {
  const form = { elf: 'ELF', uf2: 'UF2', bin: 'raw binary', 'esp-parts': 'ESP build of several parts' }[result.format];
  return result.ok
    ? `Firmware written: ${label} (${result.chip}) from ${names} (${form}); reset.`
    : `Firmware not written${label ? ` to ${label}` : ''}: ${result.problems.join('; ')}.`;
}
