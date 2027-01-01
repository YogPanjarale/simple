#!/usr/bin/env node
// SIMPLE on the command line: runs, tests or breaks a project. See README.md, "On the command line".
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';

import { asDiagram } from './desk/circuit-text.js';
import { gather } from './desk/findings.js';
import { report } from './desk/report.js';
import { stepStates, stepText } from './steps.js';
import { pythonFiles } from './desk/python.js';
import { controllersOf, updateFirmware, updateLine } from './firmware.js';
import { base, cardFiles, needsRom, pickBoard, pickFiles, scriptFiles, wanted } from './wokwi.js';
import { createWasmEngine } from './wasm-engine.js';

const USAGE = `node simple.js run FOLDER [--seconds 2]     runs it and says what is wrong
node simple.js test FOLDER                  plays its test.json
node simple.js break FOLDER [--kind missing|opens|shorts] [--most 50] [--workers 2]
                                            builds in one defect at a time and plays test.json:
                                            would the test notice?
FOLDER may also be one or more files: a circuit (.simple, diagram.json, .kicad_pcb) and its program.
--rom FILE   the boot ROM of a Pico      --json   the answer for programs
--firmware FILE [--controller ID]   update firmware first: this program in place of the project's
             (.bin, .elf, .uf2, .hex for the ATmega328P, or an ESP build folder with flasher_args.json)
It ends with 0 if all is well, 1 if something is wrong, and 2 if it could not run.`;
const KINDS = ['missing', 'opens', 'shorts'];
/** A test may wait for something that never comes. */
const LONGEST = 600;

class Trouble extends Error {}

/** All useful files of a folder with their paths in it, or the file itself. */
function read(given) {
  if (!fs.existsSync(given)) throw new Trouble(`${given} is not there.`);
  if (fs.statSync(given).isFile()) return [{ name: base(given), bytes: new Uint8Array(fs.readFileSync(given)) }];
  const top = path.resolve(given), files = [];
  const walk = (folder, depth) => {
    for (const entry of fs.readdirSync(folder, { withFileTypes: true })) {
      const full = path.join(folder, entry.name), name = path.relative(top, full).replaceAll('\\', '/');
      if (entry.isDirectory()) { if (depth < 6 && !/^(\.git|node_modules|libdeps|managed_components|esp-idf|CMakeFiles)$/.test(entry.name)) walk(full, depth + 1); } else if (entry.isFile() && wanted(name)) files.push({ name, bytes: new Uint8Array(fs.readFileSync(full)) });
    }
  };
  walk(top, 0);
  return files;
}

/** What the engine needs of these files. */
function ready(files, rom) {
  const board = pickBoard(files);
  let diagram = null, needs, name;
  if (board) {
    if (board.several) throw new Trouble('There is more than one board. Give one of them.');
    ({ files, needsRom: needs } = board);
    name = base(files.find(file => file.name.endsWith('.kicad_pcb')).name).replace(/\.kicad_pcb$/, '');
  } else {
    const own = asDiagram(files);
    if (own.problems.length) throw new Trouble(own.problems.map(({ line, text, advice }) => `line ${line}: ${text} ${advice}`.trim()).join('\n'));
    const picked = pickFiles(own.files), { drawing, program, problem } = picked;
    if (problem) throw new Trouble(problem);
    diagram = picked.diagram;
    needs = needsRom(diagram);
    name = own.circuit?.name ?? '';
    files = [...new Set([drawing, program, ...pythonFiles(own.files, program), ...scriptFiles(own.files, drawing), ...cardFiles(own.files, diagram, drawing, program)])];
  }
  if (needs && !rom) throw new Trouble('A Pico needs its boot ROM: --rom b2.elf (https://github.com/raspberrypi/pico-bootrom-rp2040/releases).');
  return { files, diagram, name, rom: needs ? new Uint8Array(fs.readFileSync(rom)) : null };
}

const wasm = () => {
  const at = new URL('./studio.wasm', import.meta.url);
  if (!fs.existsSync(at)) throw new Trouble('studio.wasm is not built yet. README.md says how.');
  return WebAssembly.compile(fs.readFileSync(at));
};
async function open(module, { files, rom, diagram, firmware }, faults = []) {
  const engine = createWasmEngine(module);
  const more = faults.length ? [{ name: 'faults.json', bytes: new TextEncoder().encode(JSON.stringify(faults)) }] : [];
  const opened = { engine, describe: await engine.open({ id: 'command', files: [...files, ...more], rom }) };
  if (firmware) {
    const { given, controller } = firmware;
    const result = await updateFirmware({ engine, files, describe: opened.describe, drawing: Boolean(diagram) }, { controller, given });
    const label = controllersOf(opened.describe).find(({ id, label }) => [id, label].includes(controller ?? result.controller))?.label ?? controller;
    const line = updateLine(result, label, given.map(file => base(file.name)).join(', '));
    if (!result.ok) throw new Trouble(line);
    opened.firmware = line;
  }
  return opened;
}

const namesOf = describe => (describe.imported ? new Map(Object.entries(describe.imported.names).map(([mine, engine]) => [engine, mine])) : new Map(describe.parts.map(({ id }) => [id, id])));

/** Runs until `done(snapshot)`, or for `seconds`. Answers the last snapshot and all findings. */
function go({ engine, describe }, seconds, done = () => false) {
  const findings = new Map(), names = namesOf(describe), name = id => names.get(id) ?? id;
  let now;
  do {
    engine.run(0.05);
    now = engine.snapshot();
    const about = { parts: describe.parts, states: now.parts, volts: now.volts ?? {}, name, wire: net => net };
    for (const found of now.findings ?? []) if (found.severity !== 'note') gather(findings, found, about);
  } while (now.t < seconds - 1e-9 && !done(now));
  return { now, findings: [...findings.values()] };
}

function play(opened) {
  opened.engine.command({ do: 'play' });
  const { now } = go(opened, LONGEST, ({ play }) => play?.finished || play?.error);
  if (now.play?.error) throw new Trouble(`test.json: ${now.play.error}`);
  if (!now.play?.finished) throw new Trouble(`The test did not end within ${LONGEST} seconds.`);
  return now.play;
}

const brief = text => { const plain = text.replace(/\s+/g, ' '); return plain.length > 110 ? `${plain.slice(0, 107)}...` : plain; };
const print = text => process.stdout.write(`${text}\n`);

async function run(project, module, { seconds, json }) {
  const opened = await open(module, project);
  if (opened.firmware && !json) print(opened.firmware);
  const { now, findings } = go(opened, seconds), errors = findings.filter(({ severity }) => severity === 'Error').length;
  const blocks = report({ name: project.name || 'The project', when: new Date().toISOString().slice(0, 16).replace('T', ' '), seconds: now.t, findings, describe: opened.describe, names: namesOf(opened.describe) });
  if (json) print(JSON.stringify({ seconds: now.t, passed: !errors, findings: findings.map(({ key, fix, ...found }) => found), report: blocks.filter(({ is }) => is !== 'picture') }, null, 2));
  else {
    for (const block of blocks) {
      if (block.is === 'head') print(`\n${block.text}`);
      else if (block.is === 'list') block.items.forEach(item => print(`  ${item}`));
      else if (block.is === 'item') print(`  ${block.mark}: ${block.title}. ${block.text}${block.advice ? `\n    What to do: ${block.advice}` : ''}`);
      else if (block.text) print(block.text);
    }
  }
  return errors ? 1 : 0;
}

function needScript({ files }) {
  if (!files.some(({ name }) => base(name) === 'test.json')) throw new Trouble('This project has no test.json, a list of steps to play and check.');
}

async function test(project, module, { json }) {
  needScript(project);
  const opened = await open(module, project);
  if (opened.firmware && !json) print(opened.firmware);
  const result = play(opened), { script } = opened.describe;
  if (json) print(JSON.stringify(result, null, 2));
  else {
    stepStates(script, result).forEach(({ mark, why }, i) => print(`  ${{ ok: 'ok    ', failed: 'FAILED' }[mark] ?? '-     '} ${stepText(script.steps[i])}${why ? `: ${why}` : ''}`));
    print(`${result.passed ? 'PASSED' : 'FAILED'} after ${Number(result.t.toPrecision(3))} seconds of the circuit`);
  }
  return result.passed ? 0 : 1;
}

/** Plays the test with one defect. `caught`: the test fails; `seen`: only SIMPLE's own checks notice; `missed`: nobody does. */
async function broken(project, module, spec, known) {
  try {
    const result = play(await open(module, project, [spec])), fresh = result.findings.filter(code => !known.includes(code));
    if (!result.passed) return { verdict: 'caught', why: result.steps.at(-1)?.why?.join('; ') ?? '' };
    return fresh.length ? { verdict: 'seen', why: fresh.join(', ') } : { verdict: 'missed', why: '' };
  } catch (error) { return { verdict: 'error', why: error.message }; }
}

async function breakIt(project, module, { kind, most, workers, json }) {
  needScript(project);
  const opened = await open(module, project), names = namesOf(opened.describe);
  const good = play(opened);
  // SIMPLE adds parts of its own to a diagram, such as its supply: they are no parts of the circuit.
  const real = id => names.has(id) && !names.get(id).startsWith('$');
  if (!good.passed) throw new Trouble('The test fails without any defect. Mend that first: node simple.js test');
  // The supply of a drawing gives any current, so a bridge across it would wrongly seem harmless.
  const { parts, imported } = opened.describe, rails = new Set(imported ? parts.filter(({ kind }) => kind === 'source').flatMap(({ pins }) => pins.map(([, , net]) => net)) : []);
  const netOf = end => { const at = end.indexOf('.'), part = parts.find(({ id }) => id === end.slice(0, at)); return part?.pins.find(([number, name]) => number === end.slice(at + 1) || name === end.slice(at + 1))?.[2]; };
  const across = ({ kind, pins = [], nets = [] }) => { const ends = [...nets, ...pins.map(netOf)]; return kind === 'short' && ends.length > 1 && ends.every(net => rails.has(net)); };
  const all = (kind ? [kind] : KINDS).flatMap(kind => opened.engine.command({ do: 'faults', kind })).filter(({ spec }) => [spec.part, ...(spec.pins ?? []).map(end => end.slice(0, end.indexOf('.')))].every(id => !id || real(id)) && !across(spec)), chosen = all.slice(0, most), results = [];
  // Names of a diagram's parts, not those of the board made from it.
  const words = text => text.replace(/[\w-]+/g, word => names.get(word) ?? word);
  let next = 0;
  await Promise.all(Array.from({ length: Math.min(workers, chosen.length) }, () => new Promise((done, fail) => {
    const worker = new Worker(new URL(import.meta.url), { workerData: { project, module, known: good.findings } });
    const give = () => { if (next < chosen.length) worker.postMessage({ i: next, spec: chosen[next++].spec }); else worker.terminate().then(() => done(), fail); };
    worker.on('message', ({ i, ...result }) => {
      results[i] = { defect: words(chosen[i].text), ...result };
      if (!json) print(`  ${result.verdict.padEnd(6)} ${results[i].defect}${result.why ? `: ${brief(result.why)}` : ''}`);
      give();
    });
    worker.on('error', fail);
    give();
  })));
  const count = verdict => results.filter(result => result.verdict === verdict).length, missed = count('missed') + count('error');
  if (json) print(JSON.stringify({ tried: results.length, possible: all.length, results }, null, 2));
  else {
    print(`${count('caught')} caught by the test, ${count('seen')} seen only by SIMPLE, ${count('missed')} missed${count('error') ? `, ${count('error')} without an answer` : ''}.`);
    if (rails.size) print('Bridges across the supply were not tried: the supply of a drawing gives any current.');
    if (all.length > results.length) print(`${results.length} of ${all.length} possible defects were tried; --most ${all.length} tries all.`);
  }
  return missed ? 1 : 0;
}

function options(words) {
  const [what, ...rest] = words, given = [], chosen = { seconds: 2, most: 50, workers: Math.min(4, Math.max(1, Math.floor(os.availableParallelism() / 2))), kind: '', rom: null, firmware: null, controller: null, json: false };
  for (let i = 0; i < rest.length; i++) {
    const key = rest[i].replace(/^--/, '');
    if (rest[i] === key) given.push(key);
    else if (key === 'json') chosen.json = true;
    else if (Object.hasOwn(chosen, key) && rest[i + 1] !== undefined) chosen[key] = typeof chosen[key] === 'number' ? Number(rest[++i]) : rest[++i];
    else throw new Trouble(USAGE);
  }
  const wrong = ['seconds', 'most', 'workers'].find(key => !(chosen[key] > 0));
  if (wrong) throw new Trouble(`--${wrong} needs a number above 0.`);
  if (chosen.kind && !KINDS.includes(chosen.kind)) throw new Trouble(`--kind is one of ${KINDS.join(', ')}.`);
  if (!{ run, test, break: breakIt }[what] || !given.length) throw new Trouble(USAGE);
  return { what, given, chosen };
}

if (isMainThread) {
  try {
    const { what, given, chosen } = options(process.argv.slice(2)), project = ready(given.flatMap(read), chosen.rom);
    project.name ||= base(path.resolve(given[0]));
    if (chosen.firmware) project.firmware = { given: read(chosen.firmware), controller: chosen.controller ?? undefined };
    process.exitCode = await { run, test, break: breakIt }[what](project, await wasm(), chosen);
  } catch (error) {
    process.stderr.write(`${error instanceof Trouble ? error.message : `The simulator stopped: ${error.message}`}\n`);
    process.exitCode = 2;
  }
} else {
  parentPort.on('message', async ({ i, spec }) => parentPort.postMessage({ i, ...await broken(workerData.project, workerData.module, spec, workerData.known) }));
}
