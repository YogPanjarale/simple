// The page: two views of the same elements. Which one is shown is a class of the body, so
// that a change of view cannot change what runs, what is open or what was set.
import { writeCircuit } from './circuit-text.js';
import { copied } from './files.js';
import { createMenuBar } from './menubar.js';
import { drawBench } from '../bench.js';
import { drawPcb } from '../pcb.js';
import { centre } from '../packages.js';
import { PROJECTS } from '../projects.js';
import { programCard } from '../variants.js';
import { addSlider, controlsOf } from '../sliders.js';
import { createSound, tones } from '../sound.js';
import { coverageText, playText, stepStates, stepText } from '../steps.js';
import { findingText, gaps, rgbToRgba, serialShown, timeText } from '../view.js';
import { checklist, hint, only } from './arrive.js';
import { wanted, base, boardsOf, programStem, programs } from '../wokwi.js';
import { controllersOf, isFirmware, updateLine } from '../firmware.js';
import { createDraw } from './draw.js';
import { drawBoxes } from './boxes.js';
import { changeable, gather, valueOf, valueText } from './findings.js';
import { chosen, handOut, keepPython, keepRom, keptPython, keptRom, read, remember, remembered, walk } from './files.js';
import { SPICE, holdsModels } from './spice.js';
import { createMeasure } from './measure.js';
import { createTour } from './tour-view.js';
import { createSession } from './session.js';
import { unknownParts } from './missing.js';
import { BEGIN, isMicroPython, mainOf } from './python.js';
import { report } from './report.js';
import { createReporting, thumbnail } from './reporting.js';
import { createSchematic } from './schemaview.js';
import { fileName, kicadSchematic } from './kicadsch.js';
import { boardOfName, chooseBoard } from './boardtabs.js';
import { unzip } from './unzip.js';
import { createPlayer, functionsOf } from './keys.js';
import { createTimeView } from './timeview.js';
import { corners, createKeyWindow, createLegend, createPointing } from './pointing.js';
import { BOARD_UNIT, drawFeeds, feedsDrawn, feedsOnBoard, socketOf, speakersBeside } from './feeds.js';
import { createPower, suppliesOf } from './power.js';
import { createSettings } from './settings.js';
import { createStart } from './start.js';
import { called, doing, lights, sentence, suggestion } from './words.js';
import { around, moved, zoomed } from './zoom.js';

const $ = id => document.getElementById(id);
const make = (tag, text, parent) => {
  const element = document.createElement(tag);
  if (text) element.textContent = text;
  parent?.append(element);
  return element;
};
/** Changes the text only if it is new, so that a screen reader is not told twice. */
const say = (id, text) => { if ($(id).textContent !== text) $(id).textContent = text; };
const body = document.body, svg = $('circuit'), phone = matchMedia('(max-width: 760px)');

/** Shows the states of the parts in the drawing on screen. */
let update = () => {};
/** The keys of the keyboard that operate parts: those of the project, and those in the diagram. */
let keys = [];
/** The keys that a diagram gives to its buttons. */
let bound = new Map();
let back = false, factor = 1, suggested = false, boardName = '';
/** Pictures of the displays, for when the board is turned over. */
let pictures = new Map(), portrait = 0;
const boards = { base: null, piece: null };
const findings = new Map(), notes = new Set(), rows = new Map(), canvases = new Map(), serials = new Map();
/** Serial boxes in which the reader has scrolled up. */
const left = new WeakSet();

const sound = createSound(() => new AudioContext({ sampleRate: 48000 }));
const session = createSession(new Worker('worker.js', { type: 'module' }), { cleared, drawing, opened, shown, changed });
const { now } = session;
/** What is operated here goes to the board, and a recording hears of it. */
const act = (id, action, value) => {
  timeView?.operated(id, action, value);
  session.act(id, action, value);
};
/** Record starts the circuit again; it runs as soon as it is open. */
let runWhenOpen = false;
const power = createPower({ box: $('power'), make, send: act, keep: (id, what) => session.feed(id, what), swap: (id, what) => session.feed(id, what, true) });
const measure = createMeasure({ $, make, shape, session, svg, body, unit: () => (boards.base ? boards.base.w / (phone.matches ? 16 : 34) / 20 : 1), count: () => findings.size, beneath: (from, to) => timeView?.under(from, to) });
let timeView = null;
/** The state of the part that a script calls `name`. */
const scriptState = (parts, name) => parts[(now.diagram && now.describe.imported?.names[name]) || name];
timeView = createTimeView({
  $, make, redraw: measure.redraw,
  functions: () => functionsOf(namedStates()).filter(one => one.do !== 'turn').map(one => ({ ...one, do: one.do === 'toggle' ? 'press' : one.do })),
  script: () => now.describe.script ?? null,
  supplies: () => suppliesOf(now.view.parts, now.describe.imported?.names).filter(({ name }) => now.view.parts[name].kind === 'source')
    .map(({ name, id }) => ({ name: id, volts: now.view.parts[name].volts })),
  leds: () => Object.keys(namedStates()).filter(name => !name.startsWith('$') && scriptState(now.view.parts, name)?.kind === 'led'),
  save(script) {
    session.setScript(script);
    scriptEdited = true;
    scriptShown();
    if (now.project?.id === 'own') start.opened(now.project);
  },
  record() {
    if (!session.canRestart()) return;
    sound.allow();
    runWhenOpen = true;
    session.restart();
  },
});

/** The values that the lanes of the script show, from a snapshot of the board. */
function sampled({ t, parts, volts }) {
  if (!parts) return;
  const values = {};
  for (const name of Object.keys(namedStates())) {
    const state = scriptState(parts, name);
    if (state?.kind === 'led' && state.light !== undefined) values[name] = state.light;
  }
  for (const { name, id } of suppliesOf(now.view.parts, now.describe.imported?.names)) {
    const state = parts[name];
    if (state?.kind === 'source') values[`volts of ${id}`] = state.output ?? state.volts;
  }
  for (const signal of timeView.signals()) {
    const value = signal.net ? volts?.[signal.net] : scriptState(parts, signal.part)?.[signal.key];
    if (value !== undefined) values[signal.name] = typeof value === 'object' ? JSON.stringify(value) : value;
  }
  timeView.sample(t, values);
}

/* What is open */

function cleared() {
  sought = '';
  sound.clear();
  lastPlay = null;
  for (const map of [findings, notes, rows, canvases, serials, pictures]) map.clear();
  for (const id of ['findings', 'notes', 'parts', 'names', 'sensors', 'displays', 'serial', 'steps']) $(id).replaceChildren();
  power.clear();
  for (const id of ['draw', 'code', 'schema', 'sound', 'p-sensors', 'open-sensors', 'p-power', 'open-power', 'p-displays', 'boards', 'board-bar', 'coverage', 'open-script', 'text-box', 'rom', 'suggest', 'count', 'slow', 'open-report', 'report-beside']) $(id).hidden = true;
  for (const id of ['no-serial', 'no-notes', 'no-findings']) $(id).hidden = false;
  if (!now.diagram) blank();
  update = () => {};
  factor = 1;
  suggested = false;
  for (const id of ['t-simulated', 't-speed']) $(id).textContent = '-';
  say('lost', '');
  shut('sensors');
  shut('power');
  attached.clear();
  measure.cleared();
  timeView.clear();
  player.stop();
  bound = new Map();
  showKeys();
  pointing.hide();
}

function blank() {
  svg.replaceChildren();
  svg.classList.remove('bench', 'kicad');
  keys = [];
}

/** A supply that was never plugged in is not in the drawing. */
const attached = new Set();
const plugged = ({ id, on }) => { if (on !== false) attached.add(id); return attached.has(id); };

function drawing() {
  blank();
  svg.classList.add('bench');
  const bench = drawBench(svg, now.diagram, act);
  bound = bench.keys;
  const { parts, names } = { parts: now.view?.parts ?? {}, names: now.describe?.imported?.names ?? {} };
  const feeds = feedsDrawn(suppliesOf(parts, names).filter(plugged), bench.pins, part => socketOf(svg, part));
  const showFeeds = drawFeeds(svg, feeds, act, { under: svg.querySelector('.item'), settings: supplySettings });
  showFeeds(parts);
  whole();
  $('sensors').replaceChildren();
  const sliders = bench.sliders.map(slider => ({ slider, ...addSlider($('sensors'), slider, act) }));
  $('p-sensors').hidden = $('open-sensors').hidden = !sliders.length;
  update = screens => {
    const { parts } = now.view, { names } = now.describe.imported ?? { names: {} };
    showFeeds(parts);
    for (const [id, show] of bench.updates) {
      show({
        state: parts[names[id]], onboard: parts[names[`${id}:led`]],
        piece: name => parts[names[`${id}:${name}`]] ?? {},
        screen: screens.find(screen => screen.part === names[id]),
      });
    }
    for (const { slider, row, show } of sliders) {
      const state = parts[names[slider.id]];
      row.classList.toggle('absent', !state);
      show(state?.[slider.do]);
    }
  };
}

function board() {
  const { pcb } = now.describe;
  svg.classList.add('kicad');
  const show = drawPcb(svg, pcb, now.view.parts, back, act);
  const middleOf = pad => { const [x, y] = centre(pad); return [back ? 2 * pcb.box[0] + pcb.box[2] - x : x, y]; };
  const showFeeds = drawFeeds(svg, [...feedsOnBoard(suppliesOf(now.view.parts).filter(plugged), pcb, middleOf, part => socketOf(svg, part)), ...speakersBeside(now.view.parts, pcb, middleOf)], act, { unit: BOARD_UNIT, settings: supplySettings });
  update = screens => { show(now.view.parts, screens); showFeeds(now.view.parts); sliders(); };
  update([...pictures.values()]);
  $('turn').textContent = back ? 'Flip to front' : 'Flip to back';
}

/** The engine says in each part's state what can be set on it. */
let sliders = () => {};
function controls() {
  // Those of a supply are in its own panel.
  const made = controlsOf(now.view.parts).filter(({ id }) => !now.view.parts[id].type || now.view.parts[id].kind !== 'source').map(control => ({ ...control, ...addSlider($('sensors'), control, act) }));
  $('p-sensors').hidden = $('open-sensors').hidden = !made.length;
  sliders = () => made.forEach(({ id, do: action, show }) => show(now.view.parts[id]?.controls?.find(control => control.do === action)?.value));
}

function opened(snapshot) {
  $('draw').hidden = !now.diagram;
  const { describe, view, project } = now;
  $('sound').hidden = !tones(view.parts).length;
  // What was left out of a file comes with the engine's own notes.
  if (describe.spice?.names.length) note(`SPICE models available: ${describe.spice.names.join(', ')}`);
  if (project.needsRom) keepRom(now.rom);
  if (project.needsRom && now.program && isMicroPython(now.program)) { now.python = now.program.bytes; keepPython(now.python); }
  scriptEdited = false;
  $('open-script').hidden = false;
  if (now.diagram) {
    drawing();
    $('no-serial').textContent = describe.imported.controller ? 'No output.' : 'No microcontroller: this circuit has no console output.';
    $('board-text').textContent = describe.imported.board;
    $('text-box').hidden = false;
    for (const words of describe.imported.notes) note(words);
    for (const { id, model, why } of describe.imported.unknownModels) add({ key: `model-${id}`, severity: 'Warning', title: model ? `Unusable model: ${model}` : `No model: ${id}`, text: `${id}: ${why}. The part is not simulated; its pins are open.`, advice: 'Set the model of the part, or File > Import SPICE model.' });
  } else {
    controls();
    if (describe.boards) boardName = chooseBoard(describe, boardName);
    if (describe.pcb) {
      const { settings } = describe.pcb, all = (describe.boards ?? [describe]).map(({ pcb }) => pcb);
      boardTabs();
      board();
      whole();
      $('schema').hidden = false;
      $('board-bar').hidden = false;
      supplyForm();
      const idle = all.flatMap(({ chips }) => chips).filter(chip => (describe.boards ? !settings?.firmware?.[chip] : !settings?.firmware));
      if (idle.length) add({ key: 'program', severity: 'Warning', title: `${idle.join(', ')} has no firmware`, text: 'Outputs stay inactive.', advice: 'Drop the compiled .bin, .elf or .uf2 file on this page, or .hex for the ATmega328P.' });
      const line = all.find(pcb => pcb.cut_off_at)?.cut_off_at;
      if (line) add({ key: 'cut', severity: 'Warning', title: 'Board file is truncated', text: `Not read from line ${line} on.`, advice: 'Save the board again in KiCad and reopen it.' });
    } else {
      const show = drawBoxes(svg, describe, view.parts, act);
      update = () => { show(now.view.parts); sliders(); };
      whole();
    }
    for (const words of gaps(describe)) note(words);
  }
  const ids = new Map([...given()].map(([engine, mine]) => [mine, engine]));
  for (const { what, ids: strange, choices } of unknownParts(describe, now.diagram)) {
    add({
      key: `unknown ${what}`, severity: 'Warning', title: `Unknown part: ${what}`, parts: strange.map(id => ids.get(id) ?? id),
      text: `${strange[0]} is not simulated; its pins are open.`, unknown: { what, ids: strange, choices },
      advice: choices && !choices.length ? 'No supported part has the same pins.' : 'Substitute an equivalent supported part.',
    });
  }
  useKeys();
  $('p-power').hidden = $('open-power').hidden = !power.opened(view.parts, describe.imported?.names);
  table();
  measure.opened(given(), now.circuit?.tools);
  start.opened(project);
  timeView.opened(`${project.id} ${project.name}`);
  sampled(snapshot);
  if (runWhenOpen) {
    runWhenOpen = false;
    session.run();
  }
  // A picture for the list of projects, once the page has nothing else to do.
  clearTimeout(portrait);
  if (project.id === 'own') portrait = setTimeout(async () => {
    if (body.classList.contains('drawing') || !boards.base) return;
    try { await start.pictured(project.name, await thumbnail(svg, boards.base)); } catch { /* The list works without it. */ }
  }, 1500);
}

function supplyForm() {
  const { nets } = now.describe.pcb, supply = session.supply();
  $('supply-net').replaceChildren(new Option('on-board supply', ''), ...nets.map(net => new Option(net, net)));
  $('supply-net').value = supply?.net ?? '';
  $('supply-volts').value = supply?.volts ?? 5;
  $('supply-volts').disabled = !supply;
}

/** One tab for each board of a project that has several. */
function boardTabs() {
  const { boards: all } = now.describe;
  $('boards').hidden = !all;
  $('boards').replaceChildren(...(all ?? []).map(({ name }) => {
    const button = make('button', name);
    button.type = 'button';
    button.className = 'b';
    button.setAttribute('role', 'tab');
    button.setAttribute('aria-selected', name === boardName);
    button.addEventListener('click', () => showBoard(name));
    return button;
  }));
}

function showBoard(name) {
  if (name === boardName) return;
  boardName = chooseBoard(now.describe, name);
  for (const button of $('boards').children) button.setAttribute('aria-selected', button.textContent === boardName);
  supplyForm();
  board();
  whole();
  mark();
  measure.mark();
}

/** The name of a part as the person gave it: a board made from a diagram has names of its own. */
function given() {
  if (!now.diagram) return new Map(now.describe.parts.map(part => [part.id, part.id]));
  return new Map(Object.entries(now.describe.imported.names).filter(([id]) => !id.includes(':')).map(([id, name]) => [name, id]));
}

function table() {
  const names = given();
  const sorted = [...now.describe.parts].sort((a, b) => a.id.localeCompare(b.id, 'en', { numeric: true }));
  for (const part of sorted) {
    const id = names.get(part.id);
    // The reader of the serial text is no part of the circuit.
    if (!id || id.startsWith('$')) continue;
    const row = make('tr', '', $('parts'));
    const button = make('button', id, make('th', '', row));
    button.type = 'button';
    button.addEventListener('click', () => { find(id); edit(part, id, row); });
    make('td', called(part), row);
    rows.set(part.id, { row, id, cell: make('td', part.status === 'not simulated' ? 'not simulated' : '', row) });
    make('option', '', $('names')).value = id;
  }
}

/* What it does */

/** A finding that the page itself makes. */
function add(entry) {
  const full = { parts: [], advice: '', ...entry };
  findings.set(full.key, full);
  show(full);
}

/** What an engine's name is for the person, and what a net is. */
function about(volts) {
  const names = given(), name = id => names.get(id) ?? id;
  const wire = net => {
    // The nets of a diagram are called after one of the pins on them.
    const part = now.diagram && [...names.keys()].find(id => net.startsWith(`${id}-`));
    return part ? `net at ${name(part)}.${net.slice(part.length + 1)}` : net;
  };
  return { parts: now.describe.parts, states: now.view.parts, volts, name, wire };
}

const items = new WeakMap();
function show(entry) {
  const names = given(), called = entry.parts.map(id => names.get(id) ?? id);
  let item = items.get(entry);
  if (!item) items.set(entry, item = make('li', '', $('findings')));
  item.className = entry.severity;
  item.replaceChildren();
  item.tabIndex = -1;
  make('small', entry.severity, item);
  make('b', entry.title, item);
  make('span', entry.text, item);
  if (called.length > 1) make('span', ` Also: ${called.slice(1).join(', ')}.`, item);
  if (entry.advice) make('p', entry.advice, item);
  if (entry.unknown) treatForm(entry.unknown, item);
  const part = entry.fix && now.describe.parts.find(({ id }) => id === entry.fix.part);
  if (part) valueForm(part, names.get(part.id) ?? part.id, entry.fix.value, item);
  const foot = make('small', '', item);
  for (const id of called.slice(0, 6)) {
    const button = make('button', `Show ${id}`, foot);
    button.type = 'button';
    button.className = 'link';
    button.addEventListener('click', () => find(id));
  }
  if (entry.t) make('span', `first at ${entry.t.toFixed(3)} s`, foot);
  $('no-findings').hidden = true;
}

/** The choice of a known part in place of an unknown one. */
function treatForm({ what, ids, choices }, parent) {
  if (choices && !choices.length) return;
  const form = make('form', '', parent), label = make('label', 'Substitute ', form), input = make(choices ? 'select' : 'input', '', label);
  form.className = 'value';
  if (choices) input.replaceChildren(...choices.map(({ type, name }) => new Option(name, type)));
  else {
    input.size = 14;
    input.autocomplete = 'off';
    input.setAttribute('list', 'known-parts');
    if (!$('known-parts')) {
      const list = make('datalist', '', body);
      list.id = 'known-parts';
      fetch('desk/known.json').then(answer => answer.json()).then(known => list.replaceChildren(...known.filter(([, kind]) => !kind.includes('Wokwi')).map(([name]) => new Option(name))), () => {});
    }
  }
  const button = make('button', 'Apply and rerun', form);
  button.className = 'b';
  form.addEventListener('submit', event => {
    event.preventDefault();
    if (!input.value.trim()) { input.focus(); return; }
    session.treat(ids, what, input.value.trim());
    $('go').focus();
  });
}

/** Another value for a part, and the circuit runs again with it. */
function valueForm(part, id, value, parent) {
  const form = make('form', '', parent), label = make('label', `${id} `, form), input = make('input', '', label);
  form.className = 'value';
  input.value = value;
  input.size = 7;
  input.autocomplete = 'off';
  if (part.kind === 'resistor') label.append(' ohm');
  const wrong = make('span', '', form), button = document.createElement('button');
  button.className = 'b';
  button.textContent = 'Apply and rerun';
  form.insertBefore(button, wrong);
  wrong.className = 'wrong';
  wrong.setAttribute('role', 'alert');
  form.addEventListener('submit', event => {
    event.preventDefault();
    const wanted = valueOf(part.kind, input.value);
    if (wanted === null) { wrong.textContent = part.kind === 'resistor' ? 'Invalid value. Examples: 220, 4.7k, 1M.' : 'Invalid value. Examples: 100n, 10u.'; return; }
    session.change(id, wanted);
    $('go').focus();
  });
  return input;
}

/** The value of the chosen part, below its row. */
function edit(part, id, row) {
  const open = row.nextElementSibling?.classList.contains('edit');
  $('parts').querySelector('.edit')?.remove();
  if (open || !changeable(part)) return;
  const line = document.createElement('tr');
  line.className = 'edit';
  row.after(line);
  const cell = make('td', '', line);
  cell.colSpan = 3;
  valueForm(part, id, part.value, cell).select();
}

/** A tag on each part that has a finding. */
function mark() {
  for (const old of svg.querySelectorAll('.tag')) old.remove();
  if (!boards.base) return;
  const names = given(), size = boards.base.w / (phone.matches ? 16 : 34), tagged = new Map();
  for (const entry of findings.values()) for (const id of entry.parts) if (!tagged.has(id) || entry.severity === 'Error') tagged.set(id, entry);
  for (const [id, entry] of tagged) {
    const item = drawn(names.get(id) ?? id);
    if (!item) continue;
    const { x, y, w } = boxOf(item);
    const tag = shape('g', { class: `tag ${entry.severity}`, transform: `translate(${x + w} ${y}) scale(${size / 20})` });
    shape('circle', { r: 14, class: 'touch' }, tag);
    shape('path', { d: entry.severity === 'Error' ? 'M-10 0a10 10 0 1 0 20 0a10 10 0 1 0 -20 0' : 'M0 -10L11 9H-11Z' }, tag);
    shape('text', { y: entry.severity === 'Error' ? 5 : 7 }, tag).textContent = '!';
    // The list has the same with keys; here it is for the pointer.
    tag.addEventListener('click', () => open(entry));
  }
}
function open(entry) {
  if (phone.matches || body.classList.contains('simple')) Object.keys(openers).forEach(shut);
  if (body.classList.contains('advanced')) { if (phone.matches) tab('findings'); } else card('findings', true);
  const item = items.get(entry);
  item.focus();
  item.scrollIntoView({ block: 'nearest' });
}

function note(text) {
  if (notes.has(text)) return;
  notes.add(text);
  make('li', text, $('notes'));
  $('no-notes').hidden = true;
}

function paint({ part, width, height, rgb }) {
  let canvas = canvases.get(part);
  if (!canvas) {
    make('h3', part, $('displays'));
    canvas = make('canvas', '', $('displays'));
    canvas.setAttribute('role', 'img');
    canvas.setAttribute('aria-label', `Display ${part}`);
    canvases.set(part, canvas);
    $('p-displays').hidden = false;
  }
  if (canvas.width !== width || canvas.height !== height) Object.assign(canvas, { width, height });
  canvas.getContext('2d').putImageData(new ImageData(rgbToRgba(rgb, width, height), width, height), 0, 0);
}

/** The board that a serial port belongs to, by the id of the diagram; empty with one board. */
function boardOf(part) {
  if (now.describe.boards) return boardOfName(now.describe.boards, part);
  const boards = (now.diagram && now.describe.imported?.controllers) || [];
  return boards.length < 2 ? '' : boards.find(({ name, monitor }) => part === monitor || part === name)?.id ?? '';
}

const usbPort = id => now.describe.parts.some(part => part.id === id && part.status === 'chip');

/** A line to send to the program, as the serial monitor of a computer does. */
function typeInto(part, holder) {
  const form = make('form', '', holder), input = make('input', '', form);
  input.setAttribute('aria-label', `Text for ${part}`);
  input.placeholder = 'Send to UART';
  make('button', 'Send', form).className = 'b';
  form.addEventListener('submit', event => {
    event.preventDefault();
    session.send(part, `${input.value}\n`);
    input.value = '';
  });
}

function serial(fresh, waiting) {
  for (const { part, port } of fresh) {
    const key = `${part} ${port}`;
    if (serials.has(key)) continue;
    const holder = make('div', '', $('serial'));
    // With several boards each box says whose text it is.
    const board = boardOf(part);
    // The chip's own port is its USB, a monitor's is on the wires.
    make('h3', board && !now.describe.boards ? `${board} ${usbPort(part) ? 'USB' : 'UART'}` : key, holder);
    const box = make('pre', '', holder);
    box.tabIndex = 0;
    // Follow the end only while the reader is there. A box that merely shrinks is not left.
    box.addEventListener('scroll', () => {
      if (!box.clientHeight) return;
      const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
      if (atEnd) left.delete(box); else left.add(box);
    });
    if (port === 'console' && !now.view.parts[part]?.listens) typeInto(part, holder);
    serials.set(key, box);
  }
  if (!fresh.length && !waiting) return;
  const usb = new Set(now.describe.parts.filter(part => part.status === 'chip').map(part => `${part.id} console`));
  for (const [key, text] of serialShown(now.view, usb, key => boardOf(key.split(' ')[0]))) {
    const box = serials.get(key);
    box.parentElement.hidden = text === null;
    if (text !== null && box.textContent !== text) box.textContent = text;
  }
  follow();
  $('no-serial').hidden = serials.size > 0 || $('serial').childElementCount > 0;
  // One port needs no name.
  $('serial').classList.toggle('single', [...serials.values()].filter(box => !box.parentElement.hidden).length < 2);
}

/** To the newest text, unless the reader is looking at older text. A hidden box cannot be moved. */
function follow() {
  for (const box of serials.values()) if (!left.has(box)) box.scrollTop = box.scrollHeight;
}

let lastPlay = null, scriptEdited = false;
function played(play) {
  // What still runs is the script before the change.
  if (scriptEdited) return;
  lastPlay = play;
  const words = coverageText(play.coverage);
  if (words && $('coverage').hidden) {
    $('coverage-summary').textContent = words.summary;
    $('coverage-lines').replaceChildren(...words.lines.map(line => make('li', line)));
    $('coverage').hidden = false;
  }
  say('play-text', playText(play));
  timeView.played(play);
}

/** A script that was changed has not been run. */
function scriptShown() {
  say('play-text', '');
  $('coverage').hidden = true;
}

function shown({ snapshot, screens, sounds, pace }, waiting) {
  if (now.running) sound.update(now.view.parts, sounds, pace?.factor);
  for (const screen of screens) {
    paint(screen);
    pictures.set(screen.part, screen);
  }
  update(screens);
  timeView.see(now.view.t, namedStates());
  sampled(snapshot);
  power.show(now.view.parts, now.view.t);
  for (const [name, { cell }] of rows) {
    const words = doing(now.view.parts[name]);
    if (words && cell.textContent !== words) cell.textContent = words;
  }
  serial(snapshot.serial ?? [], waiting);
  measure.shown();
  for (const found of snapshot.findings ?? []) {
    const { severity, text } = findingText(found);
    if (severity === 'Note') note(`${found.part ? `${found.part}: ` : ''}${text}`);
    else show(gather(findings, found, about(snapshot.volts ?? {})));
  }
  if (snapshot.findings?.some(({ severity }) => severity !== 'note')) mark();
  for (const words of snapshot.notes ?? []) note(words);
  if (snapshot.play) played(snapshot.play);
  const times = timeText(now.view.t, pace);
  say('t-simulated', times.simulated);
  say('t-speed', pace?.factor ? times.speed : '-');
  factor = pace?.factor ?? 1;
  words();
}

function changed() {
  measure.changed();
  if (!now.running) sound.quiet();
  svg.classList.toggle('running', now.running);
  const { project } = now;
  say('name', project?.name ?? 'Projects');
  const [[id, change] = []] = [...project?.changes ?? []].slice(-1);
  $('changed').hidden = !change;
  if (change) {
    const kind = /^[\d.]+$/.test(change.value) ? 'resistor' : '';
    say('changed-text', `${id}: ${valueText({ kind, value: change.was })} → ${valueText({ kind, value: change.value })}. Source file unchanged.`);
  }
  $('go').textContent = $('m-go').textContent = now.running ? 'Pause' : 'Run';
  $('go').classList.toggle('on', now.running);
  $('go').disabled = !now.open && !draw.active();
  // Also a circuit without its program can be changed.
  if (now.diagram && !now.opening) $('draw').hidden = $('code').hidden = $('schema').hidden = false;
  $('restart').disabled = !session.canRestart();
  $('export').disabled = !project && !draw?.active();
  $('update-firmware').disabled = !now.open || draw?.active() === true || !controllersOf(now.describe).length;
  // A board from KiCad has its own schematic there.
  $('export-sch').disabled = !draw?.active() && !now.diagram && !now.circuit;
  // Perhaps it was the wrong file: another one can be chosen.
  $('rom').hidden = !project?.needsRom || (now.rom !== null && !now.fatal);
  const own = (project?.id === 'own' || Boolean(project?.needsProgram)) && now.problem && !now.fatal && !now.open;
  const found = { needsRom: project?.needsRom, rom: now.rom !== null, python: now.python };
  needs(!own ? [] : project.needsProgram ? programCard(project, now.given, found) : checklist(now.given, found));
  if (own) $('rom').hidden = true;
  $('trouble').hidden = !now.problem || !$('rom').hidden || !$('needs').hidden;
  $('trouble').textContent = now.fatal && now.view.t ? `Simulation aborted: ${now.problem.replace(/\.?$/, '.')} Reset to retry.` : now.problem;
  for (const button of $('projects').querySelectorAll('button')) button.setAttribute('aria-current', (button.dataset.id ?? button.dataset.variant) === project?.id);
  words();
}

/** The sentence, the count and the advice about the other view. */
function words() {
  const all = findings.size, errors = [...findings.values()].filter(({ severity }) => severity === 'Error').length, warnings = all - errors;
  const problem = now.problem && ($('needs').hidden && $('rom').hidden ? 'Error' : 'Missing files');
  const how = { ...now, problem, drawing: draw?.active(), t: now.view.t, errors, warnings }, pieces = lights(sentence(how), how);
  if ($('say').dataset.shown !== String(pieces)) {
    $('say').dataset.shown = String(pieces);
    $('say').replaceChildren(...pieces.map(([text, light]) => {
      const piece = make('span', text);
      piece.dataset.light = light;
      return piece;
    }));
  }
  say('hint', now.view.t || now.problem || now.project?.changes?.size ? '' : now.project?.hint ?? '');
  if (now.view.t && !all) say('no-findings', 'No violations. Checked: current, voltage, logic levels, supplies.');
  else if (!all) say('no-findings', 'No results. Run the simulation.');
  $('count').hidden = !all;
  say('count', all === 1 ? '1 violation' : `${all} violations`);
  $('count').classList.toggle('bad', errors > 0);
  say('found', all ? String(all) : '');
  $('slow').hidden = !(now.running && factor < 0.9);
  python();
  $('open-report').hidden = $('report-beside').hidden = !(now.view.t && now.describe.parts);
  tip();
  const advice = suggestion({ board: Boolean(now.describe.pcb), findings: all });
  if (advice) say('suggest-text', advice);
  $('suggest').hidden = !advice || suggested || body.classList.contains('advanced');
}

/** What is found among the files of the person, and what is missing. */
function needs(list) {
  const missing = list.some(({ state }) => state === 'missing');
  $('needs').hidden = !missing;
  if (!missing) return;
  $('checklist').replaceChildren(...list.map(({ state, what, detail, ways, choose, rom, python, write }) => {
    const item = make('li');
    item.className = state;
    make('b', what, item);
    make('span', detail, item);
    if (ways) {
      const more = make('details', '', item), names = make('dl');
      make('summary', 'Build output by toolchain', more);
      more.append(names);
      for (const [name, how] of ways) { make('dt', name, names); make('dd', how, names); }
    }
    const row = choose || rom || python || write ? make('div', '', item) : null;
    if (row) row.className = 'row';
    for (const name of choose ?? []) {
      const button = make('button', name.split('/').pop(), row);
      button.type = 'button';
      button.className = 'b';
      button.title = name;
      button.addEventListener('click', () => session.takeFiles(only(now.given, name), true));
    }
    if (python) {
      const link = make('a', 'Download MicroPython', row), label = make('label', 'Load file', row);
      link.href = 'https://micropython.org/download/RPI_PICO/';
      label.className = 'b';
      label.htmlFor = 'more';
    }
    if (write) {
      const button = make('button', 'New Python program', row);
      button.type = 'button';
      button.className = 'b';
      button.addEventListener('click', () => session.write(BEGIN));
    }
    if (rom) {
      const link = make('a', 'Download b2.elf', row), label = make('label', 'Load file', row);
      link.href = $('rom').querySelector('a').href;
      label.className = 'b';
      label.htmlFor = 'rom-file';
    }
    return item;
  }));
}
function trouble(text) {
  $('trouble').textContent = text;
  $('trouble').hidden = false;
}

/** Hints that were used or put away stay away. */
const gone = new Set((remembered('simple-hints') ?? '').split(' '));
let looked = false, tipName = '';
function putAway(...names) {
  for (const name of names) gone.add(name);
  remember('simple-hints', [...gone].join(' ').trim());
}
function tip() {
  const own = now.project?.id === 'own';
  if (body.classList.contains('with-findings') && findings.size) looked = true;
  const next = now.project?.changes?.size || now.problem ? null : hint({ findings: body.classList.contains('simple') ? findings.size : 0, looked, seconds: now.view.t, own, running: now.running }, gone);
  tipName = next?.[0] ?? '';
  if (next) say('tip-text', next[1]);
  $('tip').hidden = !next;
}
$('tip-yes').addEventListener('click', () => { putAway(tipName); tip(); $('go').focus(); });
const hints = {
  on: () => !(gone.has('finding') && gone.has('own')),
  set(on) {
    if (on) { gone.clear(); looked = false; putAway(); } else putAway('finding', 'own');
    tip();
  },
};
$('tip-no').addEventListener('click', () => { hints.set(false); $('go').focus(); });
$('hints').addEventListener('click', () => { hints.set(true); start.shut(); });
createSettings({ $, now, hints, changed });

/* The piece of the circuit in the window */

function look(piece) {
  boards.piece = piece;
  svg.setAttribute('viewBox', [piece.x, piece.y, piece.w, piece.h].join(' '));
  $('farther').disabled = piece.w >= boards.base.w;
}
function whole() {
  const [x, y, w, h] = svg.getAttribute('viewBox').split(' ').map(Number);
  boards.base = { x, y, w, h };
  look(boards.base);
}
const nearer = (by, at) => { if (boards.base) look(zoomed(boards.base, boards.piece, by, at)); };
function pointOf(event) {
  const at = new DOMPoint(event.clientX, event.clientY).matrixTransform(svg.getScreenCTM().inverse());
  return { x: at.x, y: at.y };
}

const drawn = name => [...svg.querySelectorAll('[data-part]')].find(part => part.dataset.part.toLowerCase() === name.trim().toLowerCase());
/** Where a part is in the drawing. It may be turned over: the screen knows. */
function boxOf(item) {
  const edge = item.getBoundingClientRect(), a = pointOf({ clientX: edge.left, clientY: edge.top }), b = pointOf({ clientX: edge.right, clientY: edge.bottom });
  return { x: a.x, y: a.y, w: b.x - a.x, h: b.y - a.y };
}
function shape(name, facts, parent = svg) {
  const element = document.createElementNS('http://www.w3.org/2000/svg', name);
  for (const [key, value] of Object.entries(facts)) element.setAttribute(key, value);
  parent.append(element);
  return element;
}

/** The instance that was found last, which the schematic marks too. */
let sought = '';
function find(name) {
  // A part of another board: that board first.
  const other = now.describe.boards && boardOfName(now.describe.boards, name.trim());
  if (other) showBoard(other);
  const wanted = name.trim().toLowerCase(), item = drawn(name);
  sought = [...rows.values()].find(({ id }) => id.toLowerCase() === wanted)?.id ?? item?.dataset.part ?? '';
  svg.querySelector('.ring')?.remove();
  for (const { row, id } of rows.values()) row.classList.toggle('on', id.toLowerCase() === wanted);
  if (!item) {
    say('lost', now.describe.pcb && [...rows.values()].some(({ id }) => id.toLowerCase() === wanted) ? `${name} is on the other side of the board.` : `No instance "${name}".`);
    return;
  }
  say('lost', '');
  const box = boxOf(item), room = Math.max(box.w, box.h) * 0.12;
  shape('path', { class: 'ring', d: corners(box.x - room, box.y - room, box.w + 2 * room, box.h + 2 * room) });
  if (box.w < boards.piece.w / 12 || box.x < boards.piece.x || box.y < boards.piece.y || box.x + box.w > boards.piece.x + boards.piece.w || box.y + box.h > boards.piece.y + boards.piece.h) look(around(boards.base, box));
}

const fingers = new Map();
svg.addEventListener('pointerdown', event => {
  if (event.button !== 0 || event.target.closest('.control, .skin')) return;
  fingers.set(event.pointerId, { x: event.clientX, y: event.clientY });
});
addEventListener('pointermove', event => {
  const old = fingers.get(event.pointerId);
  if (!old || !boards.base) return;
  const spread = () => { const [p, q] = [...fingers.values()]; return Math.hypot(p.x - q.x, p.y - q.y); };
  if (fingers.size === 2) {
    const before = spread();
    fingers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    const [p, q] = [...fingers.values()];
    if (before > 0) nearer(spread() / before, pointOf({ clientX: (p.x + q.x) / 2, clientY: (p.y + q.y) / 2 }));
    return;
  }
  const scale = svg.getScreenCTM().a;
  look(moved(boards.base, boards.piece, (old.x - event.clientX) / scale, (old.y - event.clientY) / scale));
  fingers.set(event.pointerId, { x: event.clientX, y: event.clientY });
});
for (const name of ['pointerup', 'pointercancel']) addEventListener(name, event => fingers.delete(event.pointerId));
svg.addEventListener('wheel', event => {
  // A knob that was chosen follows the wheel itself.
  if (event.defaultPrevented) return;
  event.preventDefault();
  nearer(Math.exp(-event.deltaY * (event.deltaMode ? 0.05 : 0.0015)), pointOf(event));
}, { passive: false });
svg.addEventListener('keydown', event => {
  if (event.target !== svg || !boards.base || event.ctrlKey || event.metaKey) return;
  const step = boards.piece.w / 10;
  const way = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, -step], ArrowDown: [0, step] }[event.key];
  if (way) look(moved(boards.base, boards.piece, ...way));
  else if (event.key === '+' || event.key === '=') nearer(1.4);
  else if (event.key === '-') nearer(1 / 1.4);
  else if (event.key === '0' || event.key.toLowerCase() === 'f') look(boards.base);
  else return;
  event.preventDefault();
});
$('nearer').addEventListener('click', () => nearer(1.4));
$('farther').addEventListener('click', () => nearer(1 / 1.4));
$('fit').addEventListener('click', () => { if (boards.base) look(boards.base); });
$('search').addEventListener('submit', event => { event.preventDefault(); if ($('find').value) find($('find').value); });
$('find').addEventListener('change', () => { if ($('find').value) find($('find').value); });

/* The two views, the tabs of Advanced and the cards of Simple */

function setMode(mode) {
  body.classList.toggle('simple', mode === 'simple');
  body.classList.toggle('advanced', mode === 'advanced');
  $('mode').textContent = mode === 'simple' ? 'Simple' : 'Advanced';
  for (const choice of $('views').querySelectorAll('[data-mode]')) choice.setAttribute('aria-checked', choice.dataset.mode === mode);
  for (const choice of $('switch').children) choice.setAttribute('aria-pressed', choice.dataset.mode === mode);
  follow();
  words();
}
const choose = mode => { setMode(mode); remember('simple-view', mode); };

/** A button that opens what it controls; Escape and a click elsewhere close it again. */
function menu(button, panel) {
  const set = open => {
    panel.hidden = !open;
    button.setAttribute('aria-expanded', open);
  };
  button.addEventListener('click', () => {
    set(panel.hidden);
    if (!panel.hidden) (panel.querySelector('[aria-checked=true], [aria-current=true]') ?? panel.querySelector('button:enabled, a, input'))?.focus();
  });
  panel.parentElement.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !panel.hidden) { set(false); button.focus(); }
    const all = [...panel.querySelectorAll('[role^=menuitem]:not(:disabled)')], at = all.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[event.key];
    if (at < 0 || to === undefined) return;
    event.preventDefault();
    all[(to + all.length) % all.length].focus();
  });
  addEventListener('pointerdown', event => { if (!panel.parentElement.contains(event.target)) set(false); });
  return { shut: () => { set(false); button.focus(); } };
}
const draw = createDraw({
  $, make, shape, session, svg, body, pointOf, whole,
  keepView: view => { const [x, y, w, h] = view.split(' ').map(Number), size = svg.getAttribute('viewBox').split(' ').map(Number); boards.base = { x: Math.min(x, size[0]), y: Math.min(y, size[1]), w: Math.max(w, size[2]), h: Math.max(h, size[3]) }; look({ x, y, w, h }); },
  free: name => start.free(name),
  keep: (project, was) => start.opened(project, was),
  /** What was drawn is opened as a project of the person; without a change the old one goes on. */
  done(project, run) {
    if (project) session.again(project, run ? 'run' : '');
    else if (now.project) session.choose(now.project, run ? 'run' : '');
    else start.open();
    if (run) { sound.allow(); remember('simple-used', 'yes'); }
    $('go').focus();
  },
});
const drawOn = async code => {
  const circuit = session.drawn(), own = now.project?.id === 'own';
  if (!circuit) return;
  if (now.open) circuit.tools = measure.tools();
  if (!own) circuit.name = await start.free(circuit.name);
  draw.open(circuit, code);
};
$('draw').addEventListener('click', () => drawOn(false));
$('code').addEventListener('click', () => { if (draw.active()) $('d-text').click(); else drawOn(true); });
$('copy-code').addEventListener('click', async () => {
  const circuit = draw.circuit() ?? session.drawn();
  if (!circuit) return;
  if (!draw.active() && now.open) circuit.tools = measure.tools();
  say('say', await copied(writeCircuit(circuit)) ? 'Circuit code copied' : 'Clipboard access denied');
});
$('blank').addEventListener('click', async () => {
  const name = await start.free('My circuit');
  back = false;
  draw.close();
  session.leave();
  start.shut();
  draw.open({ name, parts: [], wires: [], tools: [] });
  changed();
});
const start = createStart({ $, make, session, body, before: () => { back = false; edited = false; draw.close(); } });
let exports = 0;
$('export').addEventListener('click', () => {
  const file = session.pack(draw.active() ? draw.project() : undefined);
  if (!file) return;
  handOut(file);
  exports += 1;
  say('hint', `Exported as ${file.name}.${file.left.length ? ' The boot ROM is not included.' : ''}`);
});
$('export-sch').addEventListener('click', () => {
  const circuit = draw.circuit() ?? session.drawn();
  if (!circuit) return;
  const file = fileName(draw.active() ? circuit.name : now.project?.name ?? circuit.name);
  handOut({ name: file, bytes: new TextEncoder().encode(kicadSchematic(circuit, { name: file.replace(/\.kicad_sch$/, '') }).text) }, 'text/plain');
  say('hint', `Exported as ${file}.`);
});
/* The guided tour, opened only by its command */

// What was so before the tour does not count.
const before = { acted: 0, exports: 0, drawing: null };
const placed = () => JSON.stringify(draw.circuit().parts.map(({ id, left, top, rotate }) => [id, left, top, rotate]));
let redrawn = false;
function seen() {
  if (!draw.active()) before.drawing = null;
  else if (before.drawing === null) before.drawing = placed();
  else if (placed() !== before.drawing) redrawn = true;
  const inView = id => !$(id).closest('[hidden]') && $(id).getClientRects().length > 0;
  return {
    time: now.open ? now.view.t : 0,
    operated: now.acted > before.acted,
    waveforms: inView('p-measure'),
    probes: inView('p-measure') ? $('probes').childElementCount : 0,
    example: now.project?.id,
    violations: inView('p-findings'),
    found: $('findings').childElementCount,
    changed: redrawn,
    exported: exports > before.exports,
  };
}
const tour = createTour({ $, make, look: seen, opener: document.querySelector('#menubar .hold:last-child .head') });
function startTour() {
  if (!tour.isOpen()) { Object.assign(before, { acted: now.acted, exports, drawing: null }); redrawn = false; }
  if (!$('library').hidden) start.shut(true);
  // The first steps need a circuit.
  if (!now.project) session.choose(PROJECTS[0]);
  tour.open();
}
for (const id of ['open-tour', 'tour-start']) $(id).addEventListener('click', startTour);
for (const choice of $('switch').children) choice.addEventListener('click', () => choose(choice.dataset.mode));
for (const choice of $('views').querySelectorAll('[data-mode]')) choice.addEventListener('click', () => { choose(choice.dataset.mode); $('views').hidden = true; $('view').setAttribute('aria-expanded', false); $('view').focus(); });
$('suggest-yes').addEventListener('click', () => { choose('advanced'); $('view').focus(); });
$('suggest-no').addEventListener('click', () => { suggested = true; words(); $('view').focus(); });

createReporting({
  $, make, session, svg, body, piece: () => boards.base, buttons: [$('open-report'), $('report-beside')],
  gather() {
    const { describe, view, project } = now, script = describe.script;
    const states = script && lastPlay ? stepStates(script, lastPlay) : [];
    return {
      name: project.name,
      blocks: report({
        name: project.name, when: new Intl.DateTimeFormat('en', { dateStyle: 'long', timeStyle: 'short' }).format(new Date()), seconds: view.t,
        findings: [...findings.values()], describe, names: given(), notes: [...notes], changes: project.changes, problem: now.fatal ? now.problem : '',
        steps: states.map(({ mark, why }, i) => ({ text: stepText(script.steps[i]), mark, why })),
      }),
    };
  },
});

createSchematic({
  $, body,
  circuit: () => draw.circuit() ?? (now.describe.pcb ? { name: now.project?.name, pcb: now.describe.pcb } : session.drawn() && { ...session.drawn(), name: now.project?.name }),
  selected: () => (draw.active() ? '' : sought),
  select: id => { if (!draw.active()) find(id); },
});

/* The Python program */
function python() {
  const main = now.project?.id === 'own' && now.project.needsRom ? mainOf(now.given) : null;
  $('open-program').hidden = $('t-program').hidden = !main;
  if (!main) return;
  $('h-program').firstChild.textContent = main.name.split('/').pop();
  const text = new TextDecoder().decode(main.bytes);
  if (!edited && $('python').value !== text) $('python').value = text;
}
let edited = false;
$('python').addEventListener('input', () => { edited = true; say('python-says', 'Modified, not running'); });
$('python-save').addEventListener('click', () => {
  const link = document.createElement('a'), name = mainOf(now.given).name.split('/').pop();
  link.href = URL.createObjectURL(new Blob([$('python').value], { type: 'text/x-python' }));
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  say('python-says', `Saved as ${name}.`);
});
$('python').addEventListener('keydown', event => {
  if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) { event.preventDefault(); $('python-run').click(); }
  // Tab leaves the box, as everywhere; Python's four spaces come with a new line.
  if (event.key !== 'Enter' || event.ctrlKey || event.metaKey) return;
  const box = $('python'), line = box.value.slice(0, box.selectionStart).split('\n').at(-1);
  const room = line.match(/^ */)[0] + (/:\s*$/.test(line) ? '    ' : '');
  if (!room) return;
  event.preventDefault();
  box.setRangeText(`\n${room}`, box.selectionStart, box.selectionEnd, 'end');
  box.dispatchEvent(new Event('input'));
});
$('python-run').addEventListener('click', () => { edited = false; say('python-says', 'Ctrl+Enter: run'); sound.allow(); session.write($('python').value); });

const openers = { program: $('open-program'), findings: $('count'), sensors: $('open-sensors'), power: $('open-power'), measure: $('open-measure'), serial: $('open-serial'), play: $('open-script') };
function card(name, open) {
  body.classList.toggle(`with-${name}`, open);
  openers[name].setAttribute('aria-expanded', open);
  if (open) follow();
  if (name === 'measure') measure.show();
  if (name === 'play') timeView.draw();
  tip();
}
const shut = name => card(name, false);
for (const [name, button] of Object.entries(openers)) {
  button.addEventListener('click', () => {
    if (body.classList.contains('advanced')) { tab(name); return; }
    const open = !body.classList.contains(`with-${name}`);
    // On a phone there is room for one.
    if (open && phone.matches) Object.keys(openers).forEach(shut);
    // The script and the waveforms have the same place below the circuit.
    if (open && (name === 'play' || name === 'measure')) shut(name === 'play' ? 'measure' : 'play');
    // The program takes the place of the lists beside the circuit.
    if (open) for (const other of name === 'program' ? ['findings', 'sensors', 'power'] : ['findings', 'sensors', 'power'].includes(name) ? ['program'] : []) shut(other);
    card(name, open);
    // What the program says stands below it.
    if (name === 'program' && !phone.matches) card('serial', open);
    if (open) $(`h-${name}`).focus();
  });
}
for (const button of document.querySelectorAll('[data-shut]')) button.addEventListener('click', () => { shut(button.dataset.shut); openers[button.dataset.shut].focus(); });

const tabs = [...$('tabs').children];
function tab(name) {
  body.dataset.tab = name;
  for (const button of tabs) {
    const chosen = button.dataset.tab === name;
    button.setAttribute('aria-selected', chosen);
    button.tabIndex = chosen ? 0 : -1;
  }
  follow();
  measure.show();
  timeView.draw();
}
$('tabs').addEventListener('click', event => { const button = event.target.closest('[role=tab]'); if (button) tab(button.dataset.tab); });
$('tabs').addEventListener('keydown', event => {
  const seen = tabs.filter(button => button.offsetParent), step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
  if (!step) return;
  const next = seen[(seen.indexOf(document.activeElement) + step + seen.length) % seen.length];
  tab(next.dataset.tab);
  next.focus();
});
/** Findings and parts have a tab only where they do not stand beside the circuit. */
const fold = () => {
  const beside = body.dataset.tab === 'findings' || body.dataset.tab === 'parts';
  if (phone.matches) tab(beside ? body.dataset.tab : 'findings');
  else if (beside) tab('serial');
};
phone.addEventListener('change', fold);

/* Buttons, files and keys */

$('go').addEventListener('click', () => { if (draw.active()) draw.finish(true); else if (now.running) session.pause(); else { sound.allow(); session.run(); remember('simple-used', 'yes'); } });
$('restart').addEventListener('click', () => session.restart());
$('undo').addEventListener('click', () => {
  const [id, { was }] = [...now.project.changes].at(-1);
  session.change(id, was);
  $('go').focus();
});
$('play').addEventListener('click', () => { sound.allow(); session.restart(true); });
$('sound').addEventListener('click', () => {
  const on = $('sound').textContent === 'Sound off';
  $('sound').textContent = on ? 'Sound on' : 'Sound off';
  sound.mute(!on);
});
$('bare').addEventListener('click', () => {
  $('bare').textContent = svg.classList.toggle('bare') ? 'Show parts' : 'Hide parts';
});
$('turn').addEventListener('click', () => {
  if (!now.describe.pcb) return;
  back = !back;
  const { piece } = boards;
  board();
  look(piece);
  mark();
  measure.mark();
});
for (const id of ['supply-net', 'supply-volts']) $(id).addEventListener('change', () => session.power($('supply-net').value, Number($('supply-volts').value)));

/** Models for what is open: the circuit stays, and runs again with them. */
async function addModels(files) {
  if (draw.active()) {
    session.addModels(files, '', false);
    draw.modelsAdded();
    return;
  }
  const { project } = now;
  session.addModels(files, project.id === 'own' ? project.name : await start.free(`${project.name}, mine`));
}
$('import-spice').addEventListener('click', () => $('spice-file').click());
$('spice-file').addEventListener('change', async event => {
  const files = await Promise.all([...event.target.files].map(file => read(file, file.name)));
  event.target.value = '';
  const without = files.find(file => !holdsModels(file));
  if (without) return trouble(`${without.name}: no .model or .subckt line in it.`);
  if (!files.length) return;
  start.shut();
  if (!draw.active() && !now.project) return trouble('Open or draw a circuit first, then import the SPICE model.');
  return addModels(files);
});

function takeFiles(files) {
  if (!files.length) return;
  if (files.some(file => /\.zip$/i.test(file.name))) return unpack(files);
  if (files.every(file => SPICE.test(file.name)) && (draw.active() || now.project)) return addModels(files);
  // A program alone, with a board that runs: it is the new program of that board.
  if (!draw.active() && now.open && controllersOf(now.describe).length && isFirmware(files)) return updateFirmware(files);
  const boards = draw.active() || !now.diagram || programs(files).length !== files.length ? [] : boardsOf(now.diagram);
  if (boards.length > 1 && !files.some(file => boards.includes(programStem(file)))) return askBoard(files, boards);
  edited = false;
  draw.close();
  back = false;
  session.takeFiles(files);
  say('own-files', now.given.map(file => file.name.split('/').pop()).join(', '));
}
/** The files in a zip take its place. */
async function unpack(files) {
  try {
    const unpacked = await Promise.all(files.map(file => (/\.zip$/i.test(file.name) ? unzip(file.bytes, name => wanted(name) && !/\.zip$/i.test(name)) : [file])));
    const all = unpacked.flat();
    if (all.length) takeFiles(all);
    else trouble('No supported file in this zip.');
  } catch (error) {
    trouble(`Import failed: ${error.message}`);
  }
}

/** A program that is not named after a board, added to a circuit with several: whose is it? */
function askBoard(files, boards) {
  const asked = $('which');
  $('which-file').textContent = files.map(file => base(file.name)).join(', ');
  $('which-boards').replaceChildren(...[...boards, ''].map(id => {
    const button = make('button', id || 'All boards');
    button.type = 'button';
    button.className = 'b';
    button.addEventListener('click', () => {
      asked.close();
      session.addProgram(files, id);
    });
    return button;
  }));
  asked.showModal();
}
$('which-no').addEventListener('click', () => $('which').close());

/** "Update firmware": the running board gets another program. With several controllers it is asked. */
async function updateFirmware(files, controller) {
  if (draw.active()) return trouble('Update firmware: finish editing the circuit first.');
  const controllers = controllersOf(now.describe), named = files.map(file => base(file.name)).join(', ');
  if (!now.open) return trouble('Update firmware: no board is running.');
  if (!controllers.length) return trouble('Update firmware: the circuit has no controller.');
  // A file that is named after a controller is that one's.
  controller ??= controllers.length === 1 ? controllers[0].id
    : controllers.find(({ id, label }) => files.every(file => [id, label].includes(programStem(file))))?.id;
  if (!controller) return askController(files, controllers);
  const result = await session.update(files, controller);
  const line = updateLine(result, controllers.find(each => each.id === controller)?.label, named);
  make('p', line, $('serial'));
  $('no-serial').hidden = true;
  say('hint', line);
  if (!result.ok) return trouble(line);
  $('trouble').hidden = true;
  const idle = findings.get('program');
  if (idle) { items.get(idle)?.remove(); findings.delete('program'); }
  say('own-files', now.given.map(file => base(file.name)).join(', '));
  start.opened(now.project);
}

function askController(files, controllers) {
  const asked = $('flash');
  $('flash-file').textContent = files.map(file => base(file.name)).join(', ');
  $('flash-list').replaceChildren(...controllers.map(({ id, label, chip }) => {
    const button = make('button', `${label} (${chip})`);
    button.type = 'button';
    button.className = 'b';
    button.addEventListener('click', () => {
      asked.close();
      updateFirmware(files, id);
    });
    return button;
  }));
  asked.showModal();
}
$('flash-no').addEventListener('click', () => $('flash').close());
$('update-firmware').addEventListener('click', () => $('firmware-file').click());
$('firmware-file').addEventListener('change', async event => {
  const files = await Promise.all([...event.target.files].map(file => read(file, file.name)));
  // The same file can be chosen again after a new build.
  event.target.value = '';
  if (files.length) updateFirmware(files);
});

$('own').addEventListener('change', async event => {
  const files = await chosen(event.target.files);
  // The same file can be chosen again after a new build.
  event.target.value = '';
  start.shut();
  takeFiles(files);
});
$('own-folder').addEventListener('change', async event => {
  const files = await chosen(event.target.files);
  event.target.value = '';
  start.shut();
  if (files.length) takeFiles(files);
  else trouble('No supported file in this folder: .kicad_pcb, diagram.json or firmware.');
});
$('more').addEventListener('change', async event => {
  const files = await chosen(event.target.files);
  event.target.value = '';
  takeFiles(files);
});
$('rom-file').addEventListener('change', async event => {
  const file = event.target.files[0];
  event.target.value = '';
  if (file) session.useRom(new Uint8Array(await file.arrayBuffer()));
});
addEventListener('dragover', event => { event.preventDefault(); body.classList.add('over'); });
for (const name of ['dragleave', 'drop', 'dragend']) addEventListener(name, event => {
  // Leaving one element for the next is not leaving the window.
  if (name !== 'dragleave' || !event.relatedTarget) body.classList.remove('over');
});
addEventListener('drop', async event => {
  event.preventDefault();
  start.shut();
  // The list is empty as soon as this function waits for something.
  const entries = [...event.dataTransfer.items].map(item => item.webkitGetAsEntry?.()).filter(Boolean);
  try {
    takeFiles((await Promise.all(entries.map(entry => walk(entry)))).flat());
  } catch (error) {
    trouble(`Import failed: ${error.message}`);
  }
});

/** The states of all parts under the names that the person gave them. */
const namedStates = () => Object.fromEntries([...given()].map(([engine, mine]) => [mine, now.view.parts[engine]]));
/** The state of a part under the name that the person gave it. */
const stateOf = id => now.view.parts[now.diagram ? now.describe.imported?.names[id] : id];
const player = createPlayer(act, stateOf);
const corner = createLegend($('legend'), make);
const pointing = createPointing({ $, svg, list: () => keys, partOf: element => element.closest('[data-part]')?.dataset.part ?? '' });
const RUN = { name: 'run, pause', keys: [['Space']] };

/** Takes over the keys of the open project. */
function useKeys() {
  const { list, problem } = now.keys, own = new Set(list.map(({ part }) => part));
  if (problem) note(problem);
  keys = [...list, ...[...bound].filter(([, id]) => !own.has(id)).map(([key, id]) => ({ keys: [key.toUpperCase()], part: id, do: 'press', label: id }))];
  showKeys();
}
function showKeys() { corner.show(now.open && !draw.active() ? keys : [], now.open && !draw.active() && keys.length ? [RUN] : []); }

const openKeys = createKeyWindow({
  $, make, list: () => keys,
  states: namedStates,
  save(list) { player.stop(); session.setKeys(list); keys = now.keys.list; showKeys(); },
});
$('open-keys').addEventListener('click', openKeys);
$('legend').querySelector('button').addEventListener('click', openKeys);

/** The key that each place of the keyboard gave when it went down: Shift may be up before it. */
const down = new Map();
const typing = target => target.closest?.('input, textarea, select, [contenteditable]');
addEventListener('keydown', event => {
  if (!now.open || event.ctrlKey || event.metaKey || event.altKey || draw.active() || document.querySelector('dialog[open]') || typing(event.target) || event.target.closest?.('#p-play')) return;
  // Whoever goes through the page with the keyboard operates what has the focus.
  if (/^(Enter| |Arrow.*)$/.test(event.key) && event.target.matches?.(':focus-visible') && event.target !== body && event.target !== svg) return;
  if (!player.press(keys, event.key, event.repeat)) {
    if (event.key !== ' ' || event.repeat || $('go').disabled) return;
    $('go').click();
  }
  down.set(event.code, event.key);
  corner.mark(player.held());
  event.preventDefault();
  event.stopPropagation();
}, true);
addEventListener('keyup', event => {
  if (!down.has(event.code)) return;
  player.release(down.get(event.code));
  down.delete(event.code);
  corner.mark(player.held());
  event.preventDefault();
}, true);
addEventListener('blur', () => { player.stop(); down.clear(); corner.mark(player.held()); });

/** Shows a panel, wherever the view keeps it. */
function reveal(name) {
  if (body.classList.contains('advanced')) { const beside = name === 'sensors' || name === 'power'; if (!beside || phone.matches) tab(beside ? 'parts' : name); }
  else if (!body.classList.contains(`with-${name}`)) openers[name].click();
}
/** The settings of a supply that was clicked in the drawing, ready to type. */
function supplySettings(id) {
  reveal('power');
  const panel = [...$('power').children].find(one => one.dataset.supply === id);
  panel?.scrollIntoView({ block: 'nearest' });
  const field = panel?.querySelector('.set input') ?? panel?.querySelector('select');
  field?.focus();
  field?.select?.();
}

createMenuBar({
  $, menu,
  tool(name, kit) {
    if (kit) document.querySelector(`[data-kit=${kit}]`).click();
    reveal(name);
  },
  tab,
});
/** Where the pointer is: the part below it, and the place in the units of the file. */
svg.addEventListener('pointermove', event => {
  const { x, y } = pointOf(event), part = event.target.closest('[data-part]')?.dataset.part;
  say('where', `${part ? `${part}  ` : ''}X ${x.toFixed(1)}  Y ${y.toFixed(1)}`);
});
svg.addEventListener('pointerleave', () => say('where', ''));

setMode(remembered('simple-view') === 'advanced' ? 'advanced' : 'simple');
tab('serial');
fold();
[now.rom, now.python] = (await Promise.all([keptRom(), keptPython()])).map(kept => kept ?? null);
// The first visit begins with a circuit; whoever has run one before begins with the start menu.
if (!now.project) {
  if (remembered('simple-used')) start.open();
  else session.choose(PROJECTS[0]);
}
