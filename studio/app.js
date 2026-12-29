// The page: puts what view.js and circuit.js work out on the screen.
import { createEngine } from './engine.js';
import { createSound, tones } from './sound.js';
import { PROJECTS, missing } from './projects.js';
import { applySnapshot, cause, createView, echoes, findingText, formatMilliamps, gaps, ledLight, plainText, rgbToRgba, timeText } from './view.js';
import { layout } from './circuit.js';
import { drawBench } from './bench.js';
import { drawPcb, supplyOf, withSupply } from './pcb.js';
import { coverageText, playText, stepStates, stepText } from './steps.js';
import { cardFiles, clockStarts, needsRom, pickBoard, pickFiles, wanted, scriptFiles } from './wokwi.js';

const $ = id => document.getElementById(id);
const make = (tag, text, parent) => {
  const element = document.createElement(tag);
  if (text) element.textContent = text;
  parent?.append(element);
  return element;
};
const draw = (tag, attributes, parent, text) => {
  const element = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  if (text !== undefined) element.textContent = text;
  parent.append(element);
  return element;
};

const narrow = matchMedia('(max-width: 760px)');
let view = createView();
let describe = { parts: [] };
let chosen = null, loaded = null, rom = null, open = false, running = false;
/** The Wokwi drawing on screen: `diagram`, `bench` and the board's names of its parts. */
let imported = null;
/** Shows the state of the KiCad board on screen, and which side it is seen from. */
let updatePcb = null, back = false;
/** The run-through starts as soon as the fresh board is there. */
let playNext = false;
/** Pictures of the displays, for when the board is turned over. */
let pictures = new Map();
/** Files the person gave, so that a forgotten one can be added later. */
let given = [];
/** Serial boxes in which the reader has scrolled up. */
const left = new WeakSet();
const drawn = new Map(), canvases = new Map(), serialBoxes = new Map(), findingItems = new Map();
/** Findings with one cause, which are shown as one. */
const causes = new Map();

const sound = createSound(() => new AudioContext({ sampleRate: 48000 }));
const engine = createEngine(new Worker('worker.js', { type: 'module' }), {
  opened(message) {
    $('demo').hidden = message.demo !== true;
    describe = message.describe;
    open = true;
    build(message.snapshot);
    show(message);
    for (const [id, time] of imported ? clockStarts(imported.diagram, new Date()) : []) act(id, 'time', time);
    setRunning(false, 'Ready. Press Run.');
    if (chosen.needsRom && rom) keepRom(rom);
    if (playNext) {
      engine.command(undefined, 'play');
      engine.run();
    }
    playNext = false;
  },
  snapshot: show,
  state(message) {
    setRunning(message.running);
    if (!message.running) sound.quiet();
  },
  error(message) {
    $('error').textContent = message.fatal ? `The board stopped: ${message.message} (Reset tries again.)` : message.message;
    $('error').hidden = false;
    if (message.fatal) {
      open = false;
      // Perhaps it was the wrong file: another one can be chosen.
      if (chosen?.needsRom) $('rom').hidden = false;
      setRunning(false, 'Stopped.');
    }
  },
});

function setRunning(now, words) {
  running = now;
  $('circuit').classList.toggle('running', running);
  $('run').disabled = !open || running;
  $('pause').disabled = !open || !running;
  swap(running);
  $('reset').disabled = !loaded || loaded !== chosen;
  $('status').textContent = words ?? (running ? 'Running.' : 'Paused.');
}

/** Run and Pause share one place in the bar; the focus goes along. */
function swap(now) {
  const [shown, gone] = now ? [$('pause'), $('run')] : [$('run'), $('pause')];
  const focused = document.activeElement === gone;
  shown.hidden = false;
  if (focused) {
    shown.disabled = false;
    shown.focus();
  }
  gone.hidden = true;
}

function clear() {
  view = createView();
  sound.clear();
  $('sound').hidden = true;
  open = false;
  for (const map of [drawn, canvases, serialBoxes, findingItems, causes]) map.clear();
  for (const id of ['circuit', 'sensors', 'displays', 'serial', 'findings', 'notes']) $(id).replaceChildren();
  make('p', 'Nothing yet.', $('serial')).className = 'quiet';
  $('display-section').hidden = true;
  $('no-findings').hidden = false;
  $('finding-count').hidden = true;
  $('error').hidden = true;
  $('text-section').hidden = true;
  $('note-section').hidden = true;
  $('script-section').hidden = true;
  $('circuit').classList.remove('bench', 'kicad');
  $('board-bar').hidden = true;
  updatePcb = null;
  pictures = new Map();
  for (const id of ['t-simulated', 't-real', 't-speed']) $(id).textContent = '-';
}

function complain(words, status) {
  $('error').textContent = words;
  $('error').hidden = false;
  setRunning(false, status);
}

async function choose(project) {
  chosen = project;
  loaded = null;
  playNext = false;
  engine.drop();
  for (const button of $('projects').querySelectorAll('button')) button.setAttribute('aria-current', button.dataset.id === project.id);
  $('rom').hidden = !project.needsRom || rom !== null;
  $('h-circuit').textContent = project.name;
  $('hint').textContent = project.hint ?? '';
  if (narrow.matches && project !== PROJECTS[0]) $('library').open = false;
  imported = null;
  clear();
  setRunning(false, 'Opening the board...');
  try {
    let files = project.given ?? await Promise.all(project.files.map(async name => {
      const answer = await fetch(name);
      if (!answer.ok) throw new Error(`${name} could not be loaded (${answer.status})`);
      return { name, bytes: new Uint8Array(await answer.arrayBuffer()) };
    }));
    // Another project may have been chosen while the files were on their way.
    if (chosen !== project) return;
    if (project.wokwi) {
      const { diagram, drawing, program, problem } = pickFiles(files);
      // The drawing is shown even when something is still missing.
      if (diagram) {
        imported = { diagram };
        showBench();
      }
      if (problem) {
        complain(problem, 'Not opened.');
        return;
      }
      // The script may also be one of the files on the card.
      files = [...new Set([drawing, program, ...scriptFiles(files, drawing), ...cardFiles(files, diagram, drawing, program)])];
    }
    if (project.kicad) files = pickBoard(files).files;
    const why = missing(project, rom);
    if (why) {
      setRunning(false, why);
      return;
    }
    loaded = project;
    engine.open({ id: project.id, files, rom: project.needsRom ? rom : null });
  } catch (error) {
    if (chosen !== project) return;
    complain(error.message, 'Not opened.');
  }
}

/** A part of the diagram, by its id there, is operated under its name on the board. */
function act(id, action, value) {
  if (open) engine.command(describe.imported.names[id], action, value);
}

function showBench() {
  const svg = $('circuit');
  svg.replaceChildren();
  svg.classList.add('bench');
  imported.bench = drawBench(svg, imported.diagram, act);
  $('sensors').replaceChildren();
  showSliders(imported.bench);
}

/** A slider below the drawing for each thing that a sensor measures. */
function showSliders({ sliders, updates }) {
  for (const { id, do: action, label, min, max, step, unit, value, powers } of sliders) {
    // The place of the handle for a value, and back.
    const place = powers ? v => Math.log10(Math.max(min, v)) : v => v;
    const worth = powers ? at => Number((10 ** at).toPrecision(2)) : Number;
    const row = make('label', '', $('sensors'));
    make('span', `${id}, ${label}`, row);
    const input = make('input', '', row);
    Object.assign(input, { type: 'range', min: place(min), max: place(max), step, value: place(value) });
    const read = make('output', `${value} ${unit}`, row);
    let waiting = false, held = false;
    // Not every browser gives the focus to a slider that a finger moves.
    input.addEventListener('pointerdown', () => { held = true; });
    for (const name of ['pointerup', 'pointercancel']) input.addEventListener(name, () => { held = false; });
    input.addEventListener('input', () => {
      read.textContent = `${worth(input.value)} ${unit}`;
      // The hand is faster than the board: one value per picture is enough.
      if (waiting) return;
      waiting = true;
      requestAnimationFrame(() => { waiting = false; act(id, action, worth(input.value)); });
    });
    const drawing = updates.get(id);
    updates.set(id, now => {
      drawing(now);
      row.classList.toggle('absent', !now.state);
      // A value that the board or a run-through changed; not while the slider is in use.
      const measured = now.state?.[action];
      if (!Number.isFinite(measured) || waiting || held || document.activeElement === input) return;
      input.value = place(measured);
      read.textContent = `${measured} ${unit}`;
    });
  }
}

function showPcb() {
  const { pcb } = describe;
  const svg = $('circuit');
  svg.classList.add('kicad');
  updatePcb = drawPcb(svg, pcb, view.parts, back, (name, action, value) => { if (open) engine.command(name, action, value); });
  updatePcb(view.parts, [...pictures.values()]);
  $('board-bar').hidden = false;
  $('turn').textContent = back ? 'Show the front' : 'Show the back';
  const supply = supplyOf(pcb.settings);
  $('supply-net').replaceChildren(new Option('its own battery or socket', ''), ...pcb.nets.map(net => new Option(net, net)));
  $('supply-net').value = supply?.net ?? '';
  $('supply-volts').value = supply?.volts ?? 5;
  $('supply-volts').disabled = !supply;
}

/** Opens the same board again with power at another place. */
function supply() {
  const net = $('supply-net').value, volts = Number($('supply-volts').value);
  if (!open || !describe.pcb || !Number.isFinite(volts)) return;
  const bytes = new TextEncoder().encode(JSON.stringify(withSupply(describe.pcb.settings, net, volts), null, 2));
  const project = { ...chosen, given: [{ name: 'project.json', bytes }, ...chosen.given.filter(file => file.name.split('/').pop() !== 'project.json')] };
  given = project.given;
  choose(project);
}

/** What an own project is called: its board file, or the folder of its diagram. */
function titleOf(files, ending, other) {
  const path = files.find(file => file.name.endsWith(ending))?.name.split('/') ?? [];
  return (ending.startsWith('.') ? path.at(-1)?.slice(0, -ending.length) : path.at(-2)) || other;
}

/** Opens what was chosen or dropped; files given before stay unless a new diagram came. */
function take(files) {
  if (!files.length) return;
  const fresh = files.some(file => file.name.split('/').pop() === 'diagram.json') || pickBoard(files);
  given = fresh ? files : [...files, ...given.filter(old => !files.some(file => file.name === old.name))];
  const board = pickBoard(given);
  const { diagram } = board ? {} : pickFiles(given);
  $('own-files').textContent = given.map(file => file.name.split('/').pop()).join(', ');
  if (board) {
    back = false;
    choose({ id: 'own', name: titleOf(given, '.kicad_pcb', 'Your board'), given, kicad: true, needsRom: board.needsRom });
    return;
  }
  choose({ id: 'own', name: titleOf(given, 'diagram.json', 'Your project'), given, wokwi: true, needsRom: diagram ? needsRom(diagram) : false });
}

const read = async (file, name) => ({ name, bytes: new Uint8Array(await file.arrayBuffer()) });

/** All useful files of dropped folders; build folders hold thousands of others. */
async function walk(entry, depth = 0) {
  if (entry.isFile) {
    const name = entry.fullPath.replace(/^\//, '');
    if (!wanted(name)) return [];
    return [await read(await new Promise((done, fail) => entry.file(done, fail)), name)];
  }
  if (depth > 6 || /^(\.git|node_modules|libdeps|managed_components|esp-idf|CMakeFiles)$/.test(entry.name)) return [];
  const reader = entry.createReader(), found = [];
  for (;;) {
    const some = await new Promise((done, fail) => reader.readEntries(done, fail));
    if (!some.length) return found;
    for (const inner of some) found.push(...await walk(inner, depth + 1));
  }
}

/** Press and release with mouse, finger or keyboard. */
function operate(group, id) {
  const down = () => group.classList.contains('down') || view.parts[id]?.closed;
  const set = value => {
    if (!open) return;
    group.classList.toggle('down', value);
    group.setAttribute('aria-pressed', value);
    engine.command(id, value ? 'press' : 'release');
  };
  // A switch stays where it is put; a button only while it is held.
  if (view.parts[id]?.kind === 'switch') {
    group.addEventListener('click', () => set(!down()));
    group.addEventListener('keydown', event => {
      if (event.key !== ' ' && event.key !== 'Enter') return;
      event.preventDefault();
      if (!event.repeat) set(!down());
    });
    return;
  }
  let held = false;
  const hold = value => { if (held !== value) { held = value; set(value); } };
  group.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    group.focus();
    group.setPointerCapture(event.pointerId);
    hold(true);
  });
  for (const name of ['pointerup', 'pointercancel', 'lostpointercapture', 'blur']) group.addEventListener(name, () => hold(false));
  group.addEventListener('keydown', event => {
    if (event.key !== ' ' && event.key !== 'Enter') return;
    event.preventDefault();
    if (!event.repeat) hold(true);
  });
  group.addEventListener('keyup', event => { if (event.key === ' ' || event.key === 'Enter') hold(false); });
  group.addEventListener('contextmenu', event => event.preventDefault());
}

function build(snapshot) {
  applySnapshot(view, { parts: snapshot.parts });
  $('sound').hidden = !tones(view.parts).length;
  if (describe.script) showScript();
  if (imported) {
    showBench();
    $('board-text').textContent = describe.imported.board;
    $('text-section').hidden = false;
    for (const words of describe.imported.missing) addFinding(words, { severity: 'Warning', text: `${words} cannot be simulated yet and does nothing here.`, where: '' });
    for (const words of describe.imported.notes) addFinding(words, { severity: 'Note', text: words, where: '' });
    return;
  }
  if (describe.pcb) {
    showPcb();
    const { settings, chips, cut_off_at: line } = describe.pcb;
    if (chips.length && !settings?.firmware) addFinding('program', { severity: 'Note', text: `${chips.join(', ')} has no program yet. Add the compiled .bin, .elf or .uf2 file.`, where: '' });
    if (line) addFinding('cut', { severity: 'Warning', text: `The board file ends early: from line ${line} on it was not read.`, where: '' });
    for (const words of gaps(describe)) addFinding(words, { severity: 'Note', text: words, where: '' }, 'notes');
    return;
  }
  const plan = layout(describe);
  const svg = $('circuit');
  svg.setAttribute('viewBox', `0 0 ${plan.width} ${plan.height}`);
  for (const wire of plan.wires) {
    draw('title', {}, draw('path', { class: 'wire', d: wire.d }, svg), `net ${wire.net}`);
    for (const [cx, cy] of wire.dots) draw('circle', { class: 'joint', cx, cy, r: 2.8 }, svg);
  }
  for (const box of plan.boxes) {
    const kind = view.parts[box.id]?.kind ?? box.kind;
    const control = kind === 'button' || kind === 'switch';
    const classes = ['part', box.status === 'chip' ? 'chip' : '', box.status === 'not simulated' ? 'skipped' : '', control ? 'control' : ''];
    const group = draw('g', { class: classes.join(' ').trim() }, svg);
    draw('rect', { class: 'body', x: box.x, y: box.y, width: box.w, height: box.h, rx: 6 }, group);
    draw('text', { class: 'id', x: box.x + 8, y: box.y + 16 }, group, box.id);
    draw('text', { class: 'small', x: box.x + 8, y: box.y + 29 }, group, box.value.slice(0, 18));
    for (const pin of box.pins) {
      draw('line', { class: 'stub', x1: pin.x, y1: pin.y, x2: pin.x + (pin.side ? -5 : 5), y2: pin.y }, group);
      draw('text', { class: 'small', x: pin.x + (pin.side ? -8 : 8), y: pin.y + 4, 'text-anchor': pin.side ? 'end' : 'start' }, group, pin.name);
    }
    const parts = { group };
    if (kind === 'led') {
      parts.lamp = draw('circle', { class: 'lamp', cx: box.x + box.w - 18, cy: box.y + 18, r: 11 }, group);
      parts.amps = draw('text', { x: box.x + box.w / 2 + 10, y: box.y + box.h - 6, 'text-anchor': 'middle' }, group);
    }
    if (control) {
      group.setAttribute('tabindex', '0');
      group.setAttribute('role', 'button');
      group.setAttribute('aria-pressed', 'false');
      group.setAttribute('aria-label', `${box.id}, ${box.value}`);
      operate(group, box.id);
    }
    drawn.set(box.id, parts);
  }
  for (const tag of plan.tags) {
    const out = tag.side ? 1 : -1;
    draw('line', { class: 'stub', x1: tag.x, y1: tag.y, x2: tag.x + 6 * out, y2: tag.y }, svg);
    draw('text', { class: 'small', x: tag.x + 8 * out, y: tag.y + 4, 'text-anchor': tag.side ? 'start' : 'end' }, svg, tag.text);
  }
  for (const words of gaps(describe)) addFinding(words, { severity: 'Note', text: words, where: '' });
}

function showScript() {
  $('script-section').hidden = false;
  $('script-name').textContent = describe.script.name ?? '';
  $('play-text').textContent = '';
  $('coverage').hidden = true;
  $('coverage').open = false;
  $('steps').replaceChildren(...describe.script.steps.map(step => make('li', stepText(step))));
}

function showPlay(play) {
  const left = coverageText(play.coverage);
  if (left && $('coverage').hidden) {
    $('coverage-summary').textContent = left.summary;
    $('coverage-lines').replaceChildren(...left.lines.map(line => make('li', line)));
    $('coverage').hidden = false;
  }
  const words = playText(play);
  if ($('play-text').textContent !== words) $('play-text').textContent = words;
  stepStates(describe.script, play).forEach(({ mark, why }, index) => {
    const item = $('steps').children[index];
    if (item.className === mark) return;
    item.className = mark;
    if (why) make('small', why, item);
  });
}

/** A line to send to the program, as the serial monitor of a computer does. */
function typeInto(part, holder) {
  const form = make('form', '', holder);
  form.className = 'send';
  const input = make('input', '', form);
  input.setAttribute('aria-label', `Text for ${part}`);
  input.placeholder = 'Type and press Enter';
  make('button', 'Send', form);
  form.addEventListener('submit', event => {
    event.preventDefault();
    if (open) engine.command(part, 'send', `${input.value}\n`);
    input.value = '';
  });
}

/** `list` is `notes` for remarks of the engine about registers and the like: folded away. */
function addFinding(key, { severity, text, where }, list = 'findings') {
  let item = findingItems.get(key);
  if (!item) {
    item = make('li', '', $(list));
    findingItems.set(key, item);
  }
  item.className = severity;
  item.replaceChildren();
  make('strong', `${severity}: `, item);
  item.append(text);
  if (where) make('small', where, item);
  const notes = $('notes').childElementCount;
  $('note-section').hidden = !notes;
  $('note-count').textContent = notes === 1 ? '1 note about the chip' : `${notes} notes about the chip`;
  $('no-findings').hidden = $('findings').childElementCount > 0;
  const count = $('findings').querySelectorAll('.Error, .Warning').length;
  $('finding-count').hidden = !count;
  $('finding-count').textContent = count;
}

function paint({ part, width, height, rgb }) {
  let canvas = canvases.get(part);
  if (!canvas) {
    const holder = make('div', '', $('displays'));
    make('h3', part, holder);
    canvas = make('canvas', '', holder);
    canvas.setAttribute('role', 'img');
    canvas.setAttribute('aria-label', `Picture of display ${part}`);
    canvases.set(part, canvas);
    $('display-section').hidden = false;
  }
  if (canvas.width !== width || canvas.height !== height) Object.assign(canvas, { width, height });
  canvas.getContext('2d').putImageData(new ImageData(rgbToRgba(rgb, width, height), width, height), 0, 0);
}

function show({ snapshot, screens, sounds, pace }) {
  applySnapshot(view, snapshot);
  for (const [id, { group, lamp, amps }] of drawn) {
    const state = view.parts[id];
    if (!state) continue;
    if (lamp) {
      const { milliamps, level, rgb } = ledLight(state);
      lamp.style.fill = `rgb(${rgb.join(' ')} / ${level.toFixed(3)})`;
      amps.textContent = formatMilliamps(milliamps);
    }
    if (group.classList.contains('control') && state.kind === 'switch') {
      group.classList.toggle('down', state.closed);
      group.setAttribute('aria-pressed', state.closed);
    }
  }
  if (running) sound.update(view.parts, sounds, pace?.factor);
  screens.forEach(paint);
  for (const screen of screens) pictures.set(screen.part, screen);
  updatePcb?.(view.parts, screens);
  if (imported && open) {
    const { names } = describe.imported;
    for (const [id, update] of imported.bench.updates) {
      const state = view.parts[names[id]], onboard = view.parts[names[`${id}:led`]];
      const piece = name => view.parts[names[`${id}:${name}`]] ?? {};
      update({ state, onboard, piece, screen: screens.find(screen => screen.part === names[id]) });
    }
  }
  // Serial text comes byte by byte: each box is drawn once, however much has arrived.
  const changed = new Set((snapshot.serial ?? []).map(({ part, port }) => `${part} ${port}`));
  for (const key of changed) {
    let box = serialBoxes.get(key);
    if (!box) {
      if (!serialBoxes.size) $('serial').replaceChildren();
      const holder = make('div', '', $('serial'));
      make('h3', key, holder);
      box = make('pre', '', holder);
      box.tabIndex = 0;
      // Follow the end only while the reader is there. A box that merely shrinks is not left.
      const pre = box;
      pre.addEventListener('scroll', () => {
        const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 4;
        if (atEnd) left.delete(pre); else left.add(pre);
      });
      if (key.endsWith(' console')) typeInto(key.slice(0, -' console'.length), holder);
      serialBoxes.set(key, box);
    }
    box.textContent = plainText(view.serial.get(key));
    if (!left.has(box)) box.scrollTop = box.scrollHeight;
  }
  if (changed.size && serialBoxes.size > 1) {
    const keys = [...serialBoxes.keys()];
    echoes(keys.map(key => view.serial.get(key))).forEach((echo, index) => { serialBoxes.get(keys[index]).parentElement.hidden = echo; });
  }
  for (const finding of snapshot.findings ?? []) {
    const words = findingText(finding);
    const { key, named } = cause(finding, view.parts);
    const group = causes.get(key) ?? { words, named: new Set(named), more: new Set() };
    causes.set(key, group);
    for (const part of named) if (!group.named.has(part)) group.more.add(part);
    const where = [group.words.where, group.more.size ? `the same for ${[...group.more].join(', ')}` : ''].filter(Boolean).join('; ');
    addFinding(key, { ...group.words, where }, words.severity === 'Note' ? 'notes' : 'findings');
  }
  for (const note of snapshot.notes ?? []) addFinding(note, { severity: 'Note', text: note, where: '' });
  if (snapshot.play) showPlay(snapshot.play);
  const times = timeText(view.t, pace);
  $('t-simulated').textContent = times.simulated;
  $('t-real').textContent = times.real;
  $('t-speed').textContent = times.speed;
}

for (const project of PROJECTS) {
  const button = make('button', '', make('li', '', $('projects')));
  button.type = 'button';
  button.dataset.id = project.id;
  make('strong', project.name, button);
  make('small', project.chip + (project.needsRom ? ', needs the boot ROM' : ''), button);
  button.addEventListener('click', () => choose(project));
}
$('own').addEventListener('change', async event => {
  const files = await Promise.all([...event.target.files].map(file => read(file, file.webkitRelativePath || file.name)));
  // The same file can be chosen again after a new build.
  event.target.value = '';
  take(files);
});
addEventListener('dragover', event => {
  event.preventDefault();
  document.body.classList.add('over');
});
for (const name of ['dragleave', 'drop', 'dragend']) addEventListener(name, event => {
  // Leaving one element for the next is not leaving the window.
  if (name !== 'dragleave' || !event.relatedTarget) document.body.classList.remove('over');
});
addEventListener('drop', async event => {
  event.preventDefault();
  // The list is empty as soon as this function waits for something.
  const entries = [...event.dataTransfer.items].map(item => item.webkitGetAsEntry?.()).filter(Boolean);
  try {
    take((await Promise.all(entries.map(entry => walk(entry)))).flat());
  } catch (error) {
    complain(`The dropped files could not be read: ${error.message}`, 'Not opened.');
  }
});

/** Keys that the diagram gives to its buttons work anywhere on the page. */
const down = new Set();
const typing = target => target.closest?.('input, textarea, select, [contenteditable]');
addEventListener('keydown', event => {
  const id = imported?.bench.keys.get(event.key.toLowerCase());
  if (!id || event.repeat || event.ctrlKey || event.metaKey || event.altKey || typing(event.target)) return;
  event.preventDefault();
  down.add(id);
  act(id, 'press');
});
addEventListener('keyup', event => {
  const id = imported?.bench.keys.get(event.key.toLowerCase());
  if (down.delete(id)) act(id, 'release');
});
addEventListener('blur', () => {
  for (const id of down) act(id, 'release');
  down.clear();
});
$('rom-file').addEventListener('change', async event => {
  const file = event.target.files[0];
  rom = file ? new Uint8Array(await file.arrayBuffer()) : null;
  if (chosen) choose(chosen);
});
$('turn').addEventListener('click', () => { back = !back; if (describe.pcb) showPcb(); });
for (const id of ['supply-net', 'supply-volts']) $(id).addEventListener('change', supply);
$('run').addEventListener('click', () => { sound.allow(); engine.run(); });
$('pause').addEventListener('click', () => engine.pause());
function reset(play) {
  if (!loaded) return;
  playNext = play;
  clear();
  setRunning(false, 'Opening the board...');
  engine.reset();
}
$('reset').addEventListener('click', () => reset(false));
$('play').addEventListener('click', () => { sound.allow(); reset(true); });
$('sound').addEventListener('click', event => {
  const on = event.target.textContent === 'Sound off';
  event.target.textContent = on ? 'Sound on' : 'Sound off';
  sound.mute(!on);
});

/** The boot ROM that worked last stays in this browser, and only here. */
const store = (mode, act) => new Promise((done, fail) => {
  const asked = indexedDB.open('simple-studio', 1);
  asked.onupgradeneeded = () => asked.result.createObjectStore('files');
  asked.onerror = () => fail(asked.error);
  asked.onsuccess = () => {
    const request = act(asked.result.transaction('files', mode).objectStore('files'));
    request.onsuccess = () => done(request.result);
    request.onerror = () => fail(request.error);
  };
});
// A private window may refuse to keep anything: then the file is asked for again.
const keepRom = bytes => store('readwrite', files => files.put(bytes, 'rom')).catch(() => {});

const fold = () => { $('library').open = !narrow.matches; };
narrow.addEventListener('change', fold);
fold();
const kept = await store('readonly', files => files.get('rom')).catch(() => null);
rom ??= kept ?? null;
if (!chosen) choose(PROJECTS[0]);
