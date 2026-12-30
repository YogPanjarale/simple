// The page: two views of the same elements. Which one is shown is a class of the body, so
// that a change of view cannot change what runs, what is open or what was set.
import { drawBench } from '../bench.js';
import { drawPcb } from '../pcb.js';
import { PROJECTS } from '../projects.js';
import { addSlider, controlsOf } from '../sliders.js';
import { createSound, tones } from '../sound.js';
import { coverageText, playText, stepStates, stepText } from '../steps.js';
import { cause, findingText, gaps, rgbToRgba, serialShown, timeText } from '../view.js';
import { drawBoxes } from './boxes.js';
import { keepRom, keptRom, read, remember, remembered, walk } from './files.js';
import { createSession } from './session.js';
import { called, doing, sentence, suggestion } from './words.js';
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
/** The keys of the keyboard that press a part of the diagram. */
let keys = new Map();
let back = false, factor = 1, suggested = false;
/** Pictures of the displays, for when the board is turned over. */
let pictures = new Map();
const boards = { base: null, piece: null };
const findings = new Map(), causes = new Map(), rows = new Map(), canvases = new Map(), serials = new Map();
/** Serial boxes in which the reader has scrolled up. */
const left = new WeakSet();

const sound = createSound(() => new AudioContext({ sampleRate: 48000 }));
const session = createSession(new Worker('worker.js', { type: 'module' }), { cleared, drawing, opened, shown, changed });
const { now, act } = session;

/* What is open */

function cleared() {
  sound.clear();
  for (const map of [findings, causes, rows, canvases, serials, pictures]) map.clear();
  for (const id of ['findings', 'notes', 'parts', 'names', 'sensors', 'displays', 'serial', 'steps']) $(id).replaceChildren();
  for (const id of ['sound', 'p-sensors', 'open-sensors', 'p-displays', 'board-bar', 'play-box', 'coverage', 'text-box', 'rom', 'suggest', 'count', 'slow']) $(id).hidden = true;
  for (const id of ['no-serial', 'no-play', 'no-notes', 'no-findings']) $(id).hidden = false;
  if (!now.diagram) blank();
  update = () => {};
  factor = 1;
  suggested = false;
  for (const id of ['t-simulated', 't-speed']) $(id).textContent = '-';
  say('lost', '');
  shut('sensors');
}

function blank() {
  svg.replaceChildren();
  svg.classList.remove('bench', 'kicad');
  keys = new Map();
}

function drawing() {
  blank();
  svg.classList.add('bench');
  const bench = drawBench(svg, now.diagram, act);
  keys = bench.keys;
  whole();
  $('sensors').replaceChildren();
  const sliders = bench.sliders.map(slider => ({ slider, ...addSlider($('sensors'), slider, act) }));
  $('p-sensors').hidden = $('open-sensors').hidden = !sliders.length;
  update = screens => {
    const { parts } = now.view, { names } = now.describe.imported ?? { names: {} };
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
  update = screens => { show(now.view.parts, screens); sliders(); };
  update([...pictures.values()]);
  $('turn').textContent = back ? 'Show the front' : 'Show the back';
}

/** The engine says in each part's state what can be set on it. */
let sliders = () => {};
function controls() {
  const made = controlsOf(now.view.parts).map(control => ({ ...control, ...addSlider($('sensors'), control, act) }));
  $('p-sensors').hidden = $('open-sensors').hidden = !made.length;
  sliders = () => made.forEach(({ id, do: action, show }) => show(now.view.parts[id]?.controls?.find(control => control.do === action)?.value));
}

function opened() {
  const { describe, view, project } = now;
  $('sound').hidden = !tones(view.parts).length;
  if (project.needsRom) keepRom(now.rom);
  if (describe.script) {
    $('no-play').hidden = true;
    $('play-box').hidden = false;
    say('script-name', describe.script.name ?? '');
    say('play-text', '');
    $('steps').replaceChildren(...describe.script.steps.map(step => make('li', stepText(step))));
  }
  if (now.diagram) {
    drawing();
    $('board-text').textContent = describe.imported.board;
    $('text-box').hidden = false;
    for (const words of describe.imported.missing) finding(words, { severity: 'Warning', text: `${words} cannot be simulated yet and does nothing here.`, where: '' });
    for (const words of describe.imported.notes) note(words);
  } else {
    controls();
    if (describe.pcb) {
      const { settings, chips, cut_off_at: line, nets } = describe.pcb, supply = session.supply();
      board();
      whole();
      $('board-bar').hidden = false;
      $('supply-net').replaceChildren(new Option('its own battery or socket', ''), ...nets.map(net => new Option(net, net)));
      $('supply-net').value = supply?.net ?? '';
      $('supply-volts').value = supply?.volts ?? 5;
      $('supply-volts').disabled = !supply;
      if (chips.length && !settings?.firmware) finding('program', { severity: 'Warning', text: `${chips.join(', ')} has no program yet. Add the finished .bin, .elf or .uf2 file.`, where: '' });
      if (line) finding('cut', { severity: 'Warning', text: `The board file ends early: from line ${line} on it was not read.`, where: '' });
    } else {
      const show = drawBoxes(svg, describe, view.parts, act);
      update = () => { show(now.view.parts); sliders(); };
      whole();
    }
    for (const words of gaps(describe)) note(words);
  }
  table();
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
    button.addEventListener('click', () => find(id));
    make('td', called(part), row);
    rows.set(part.id, { row, id, cell: make('td', part.status === 'not simulated' ? 'not simulated' : '', row) });
    make('option', '', $('names')).value = id;
  }
}

/* What it does */

function finding(key, { severity, text, where }) {
  let item = findings.get(key);
  if (!item) findings.set(key, item = make('li', '', $('findings')));
  item.className = severity;
  item.replaceChildren();
  make('b', severity, item);
  make('span', text, item);
  if (where) make('small', where, item);
  $('no-findings').hidden = true;
}

function note(text) {
  if (findings.has(text)) return;
  findings.set(text, make('li', text, $('notes')));
  $('no-notes').hidden = true;
}

function paint({ part, width, height, rgb }) {
  let canvas = canvases.get(part);
  if (!canvas) {
    make('h3', part, $('displays'));
    canvas = make('canvas', '', $('displays'));
    canvas.setAttribute('role', 'img');
    canvas.setAttribute('aria-label', `Picture of display ${part}`);
    canvases.set(part, canvas);
    $('p-displays').hidden = false;
  }
  if (canvas.width !== width || canvas.height !== height) Object.assign(canvas, { width, height });
  canvas.getContext('2d').putImageData(new ImageData(rgbToRgba(rgb, width, height), width, height), 0, 0);
}

/** A line to send to the program, as the serial monitor of a computer does. */
function typeInto(part, holder) {
  const form = make('form', '', holder), input = make('input', '', form);
  input.setAttribute('aria-label', `Text for ${part}`);
  input.placeholder = 'Type to the program';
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
    make('h3', key, holder);
    const box = make('pre', '', holder);
    box.tabIndex = 0;
    // Follow the end only while the reader is there. A box that merely shrinks is not left.
    box.addEventListener('scroll', () => {
      if (!box.clientHeight) return;
      const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
      if (atEnd) left.delete(box); else left.add(box);
    });
    if (port === 'console') typeInto(part, holder);
    serials.set(key, box);
  }
  if (!fresh.length && !waiting) return;
  const usb = new Set(now.describe.parts.filter(part => part.status === 'chip').map(part => `${part.id} console`));
  for (const [key, text] of serialShown(now.view, usb)) {
    const box = serials.get(key);
    box.parentElement.hidden = text === null;
    if (text !== null && box.textContent !== text) box.textContent = text;
  }
  follow();
  $('no-serial').hidden = serials.size > 0;
  // One port needs no name.
  $('serial').classList.toggle('single', [...serials.values()].filter(box => !box.parentElement.hidden).length < 2);
}

/** To the newest text, unless the reader is looking at older text. A hidden box cannot be moved. */
function follow() {
  for (const box of serials.values()) if (!left.has(box)) box.scrollTop = box.scrollHeight;
}

function played(play) {
  const words = coverageText(play.coverage);
  if (words && $('coverage').hidden) {
    $('coverage-summary').textContent = words.summary;
    $('coverage-lines').replaceChildren(...words.lines.map(line => make('li', line)));
    $('coverage').hidden = false;
  }
  say('play-text', playText(play));
  stepStates(now.describe.script, play).forEach(({ mark, why }, index) => {
    const item = $('steps').children[index];
    if (item.className === mark) return;
    item.className = mark;
    if (why) make('small', why, item);
  });
}

function shown({ snapshot, screens, sounds, pace }, waiting) {
  if (now.running) sound.update(now.view.parts, sounds, pace?.factor);
  for (const screen of screens) {
    paint(screen);
    pictures.set(screen.part, screen);
  }
  update(screens);
  for (const [name, { cell }] of rows) {
    const words = doing(now.view.parts[name]);
    if (words && cell.textContent !== words) cell.textContent = words;
  }
  serial(snapshot.serial ?? [], waiting);
  for (const found of snapshot.findings ?? []) {
    const words = findingText(found);
    if (words.severity === 'Note') { note([words.text, words.where].filter(Boolean).join(' ')); continue; }
    // Findings with one cause are shown as one.
    const { key, named } = cause(found, now.view.parts);
    const group = causes.get(key) ?? { words, named: new Set(named), more: new Set() };
    causes.set(key, group);
    for (const part of named) if (!group.named.has(part)) group.more.add(part);
    finding(key, { ...group.words, where: [group.words.where, group.more.size ? `the same for ${[...group.more].join(', ')}` : ''].filter(Boolean).join('; ') });
  }
  for (const words of snapshot.notes ?? []) note(words);
  if (snapshot.play) played(snapshot.play);
  const times = timeText(now.view.t, pace);
  say('t-simulated', times.simulated);
  say('t-speed', times.speed);
  factor = pace?.factor ?? 1;
  words();
}

function changed() {
  if (!now.running) sound.quiet();
  svg.classList.toggle('running', now.running);
  const { project } = now;
  say('name', project?.name ?? 'Projects');
  $('go').textContent = now.running ? 'Pause' : 'Run';
  $('go').disabled = !now.open;
  $('restart').disabled = !session.canRestart();
  // Perhaps it was the wrong file: another one can be chosen.
  $('rom').hidden = !project?.needsRom || (now.rom !== null && !now.fatal);
  $('trouble').hidden = !now.problem || !$('rom').hidden;
  $('trouble').textContent = now.fatal && now.view.t ? `The simulator stopped: ${now.problem.replace(/\.?$/, '.')} Restart tries again.` : now.problem;
  for (const button of $('projects').querySelectorAll('button')) button.setAttribute('aria-current', button.dataset.id === project?.id);
  words();
}

/** The sentence, the count and the advice about the other view. */
function words() {
  const errors = $('findings').querySelectorAll('.Error').length, warnings = $('findings').querySelectorAll('.Warning').length, all = errors + warnings;
  const problem = now.problem && ($('rom').hidden ? 'This did not work.' : 'One file is missing.');
  say('say', sentence({ ...now, problem, t: now.view.t, errors, warnings }));
  say('hint', now.view.t || now.problem ? '' : now.project?.hint ?? '');
  if (now.view.t && !all) say('no-findings', 'No mistakes so far. Checked: currents, voltages, levels and supplies.');
  else if (!all) say('no-findings', 'Nothing checked yet. Press Run.');
  $('count').hidden = !all;
  say('count', all === 1 ? '1 finding' : `${all} findings`);
  $('count').classList.toggle('bad', errors > 0);
  say('found', all ? String(all) : '');
  $('slow').hidden = !(now.running && factor < 0.9);
  const advice = suggestion({ board: Boolean(now.describe.pcb), findings: all });
  if (advice) say('suggest-text', advice);
  $('suggest').hidden = !advice || suggested || body.classList.contains('advanced');
}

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

function find(name) {
  const wanted = name.trim().toLowerCase();
  const item = [...svg.querySelectorAll('[data-part]')].find(part => part.dataset.part.toLowerCase() === wanted);
  svg.querySelector('.ring')?.remove();
  for (const { row, id } of rows.values()) row.classList.toggle('on', id.toLowerCase() === wanted);
  if (!item) {
    say('lost', now.describe.pcb && [...rows.values()].some(({ id }) => id.toLowerCase() === wanted) ? `${name} is on the other side.` : `No part "${name}" here.`);
    return;
  }
  say('lost', '');
  // The drawing may be turned over: ask the screen where the part is.
  const shape = item.getBoundingClientRect(), a = pointOf({ clientX: shape.left, clientY: shape.top }), b = pointOf({ clientX: shape.right, clientY: shape.bottom });
  const box = { x: a.x, y: a.y, w: b.x - a.x, h: b.y - a.y };
  const ring = document.createElementNS('http://www.w3.org/2000/svg', 'rect'), room = Math.max(box.w, box.h) * 0.12;
  for (const [key, value] of Object.entries({ class: 'ring', x: box.x - room, y: box.y - room, width: box.w + 2 * room, height: box.h + 2 * room, rx: room })) ring.setAttribute(key, value);
  svg.append(ring);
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
  else if (event.key === '0') look(boards.base);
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
  for (const choice of $('views').children) choice.setAttribute('aria-checked', choice.dataset.mode === mode);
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
    if (!panel.hidden) (panel.querySelector('[aria-checked=true], [aria-current=true]') ?? panel.querySelector('button, input'))?.focus();
  });
  panel.parentElement.addEventListener('keydown', event => {
    if (event.key === 'Escape' && !panel.hidden) { set(false); button.focus(); }
    const all = [...panel.querySelectorAll('[role^=menuitem]')], at = all.indexOf(document.activeElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: all.length - 1 }[event.key];
    if (at < 0 || to === undefined) return;
    event.preventDefault();
    all[(to + all.length) % all.length].focus();
  });
  addEventListener('pointerdown', event => { if (!panel.parentElement.contains(event.target)) set(false); });
  return { shut: () => { set(false); button.focus(); } };
}
const viewMenu = menu($('view'), $('views')), library = menu($('project'), $('library'));
for (const choice of $('views').children) choice.addEventListener('click', () => { choose(choice.dataset.mode); viewMenu.shut(); });
$('suggest-yes').addEventListener('click', () => { choose('advanced'); $('view').focus(); });
$('suggest-no').addEventListener('click', () => { suggested = true; words(); $('view').focus(); });

const openers = { findings: $('count'), sensors: $('open-sensors'), serial: $('open-serial') };
function card(name, open) {
  body.classList.toggle(`with-${name}`, open);
  openers[name].setAttribute('aria-expanded', open);
  if (open) follow();
}
const shut = name => card(name, false);
for (const [name, button] of Object.entries(openers)) {
  button.addEventListener('click', () => {
    if (body.classList.contains('advanced')) { tab(name); return; }
    const open = !body.classList.contains(`with-${name}`);
    // On a phone there is room for one.
    if (open && phone.matches) Object.keys(openers).forEach(shut);
    card(name, open);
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

$('go').addEventListener('click', () => { if (now.running) session.pause(); else { sound.allow(); session.run(); } });
$('restart').addEventListener('click', () => session.restart());
$('play').addEventListener('click', () => { sound.allow(); session.restart(true); });
$('sound').addEventListener('click', () => {
  const on = $('sound').textContent === 'Sound off';
  $('sound').textContent = on ? 'Sound on' : 'Sound off';
  sound.mute(!on);
});
$('turn').addEventListener('click', () => {
  if (!now.describe.pcb) return;
  back = !back;
  const { piece } = boards;
  board();
  look(piece);
});
for (const id of ['supply-net', 'supply-volts']) $(id).addEventListener('change', () => session.power($('supply-net').value, Number($('supply-volts').value)));

function takeFiles(files) {
  if (!files.length) return;
  back = false;
  session.takeFiles(files);
  say('own-files', now.given.map(file => file.name.split('/').pop()).join(', '));
}
for (const project of PROJECTS) {
  const button = make('button', '', make('li', '', $('projects')));
  button.type = 'button';
  button.dataset.id = project.id;
  make('b', project.name, button);
  make('small', project.chip + (project.needsRom ? ', needs the start file' : ''), button);
  button.addEventListener('click', () => { back = false; session.choose(project); library.shut(); });
}
$('own').addEventListener('change', async event => {
  const files = await Promise.all([...event.target.files].map(file => read(file, file.webkitRelativePath || file.name)));
  // The same file can be chosen again after a new build.
  event.target.value = '';
  library.shut();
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
  // The list is empty as soon as this function waits for something.
  const entries = [...event.dataTransfer.items].map(item => item.webkitGetAsEntry?.()).filter(Boolean);
  try {
    takeFiles((await Promise.all(entries.map(entry => walk(entry)))).flat());
  } catch (error) {
    $('trouble').textContent = `The dropped files could not be read: ${error.message}`;
    $('trouble').hidden = false;
  }
});

/** Keys that the diagram gives to its buttons work anywhere on the page. */
const down = new Set();
const typing = target => target.closest?.('input, textarea, select, [contenteditable]');
addEventListener('keydown', event => {
  const id = keys.get(event.key.toLowerCase());
  if (!id || event.repeat || event.ctrlKey || event.metaKey || event.altKey || typing(event.target)) return;
  event.preventDefault();
  down.add(id);
  act(id, 'press');
});
addEventListener('keyup', event => {
  const id = keys.get(event.key.toLowerCase());
  if (down.delete(id)) act(id, 'release');
});
addEventListener('blur', () => {
  for (const id of down) act(id, 'release');
  down.clear();
});

setMode(remembered('simple-view') === 'advanced' ? 'advanced' : 'simple');
tab('serial');
fold();
now.rom = await keptRom() ?? null;
if (!now.project) session.choose(PROJECTS[0]);
