// The page: puts what view.js and circuit.js work out on the screen.
import { createEngine } from './engine.js';
import { PROJECTS, missing } from './projects.js';
import { applySnapshot, createView, findingText, formatMilliamps, gaps, ledLight, plainText, rgbToRgba, timeText } from './view.js';
import { layout } from './circuit.js';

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

let view = createView();
let describe = { parts: [] };
let chosen = null, loaded = null, rom = null, open = false, running = false;
const drawn = new Map(), canvases = new Map(), serialBoxes = new Map(), findingItems = new Map();

const engine = createEngine(new Worker('worker.js', { type: 'module' }), {
  opened(message) {
    // The line stays unless a real engine says it is one.
    $('demo').hidden = message.demo === false;
    describe = message.describe;
    open = true;
    build(message.snapshot);
    show(message);
    setRunning(false, 'Ready. Press Run.');
  },
  snapshot: show,
  state(message) { setRunning(message.running); },
  error(message) {
    $('error').textContent = message.fatal ? `The board stopped: ${message.message} (Reset tries again.)` : message.message;
    $('error').hidden = false;
    if (message.fatal) {
      open = false;
      setRunning(false, 'Stopped.');
    }
  },
});

function setRunning(now, words) {
  running = now;
  $('run').disabled = !open || running;
  $('pause').disabled = !open || !running;
  $('reset').disabled = !loaded || loaded !== chosen;
  $('status').textContent = words ?? (running ? 'Running.' : 'Paused.');
}

function clear() {
  view = createView();
  open = false;
  for (const map of [drawn, canvases, serialBoxes, findingItems]) map.clear();
  for (const id of ['circuit', 'displays', 'serial', 'findings']) $(id).replaceChildren();
  make('p', 'Nothing yet.', $('serial')).className = 'quiet';
  $('display-section').hidden = true;
  $('no-findings').hidden = false;
  $('error').hidden = true;
  for (const id of ['t-simulated', 't-real', 't-speed']) $(id).textContent = '-';
}

async function choose(project) {
  chosen = project;
  loaded = null;
  engine.drop();
  for (const button of $('projects').querySelectorAll('button')) button.setAttribute('aria-current', button.dataset.id === project.id);
  $('rom').hidden = !project.needsRom;
  clear();
  const why = missing(project, rom);
  if (why) {
    setRunning(false, why);
    return;
  }
  setRunning(false, 'Opening the board...');
  try {
    const files = await Promise.all(project.files.map(async name => {
      const answer = await fetch(name);
      if (!answer.ok) throw new Error(`${name} could not be loaded (${answer.status})`);
      return { name, bytes: new Uint8Array(await answer.arrayBuffer()) };
    }));
    // Another project may have been chosen while the files were on their way.
    if (chosen !== project) return;
    loaded = project;
    engine.open({ id: project.id, files, rom: project.needsRom ? rom : null });
  } catch (error) {
    if (chosen !== project) return;
    $('error').textContent = error.message;
    $('error').hidden = false;
    setRunning(false, 'Not opened.');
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
  const plan = layout(describe);
  const svg = $('circuit');
  svg.setAttribute('viewBox', `0 0 ${plan.width} ${plan.height}`);
  for (const wire of plan.wires) draw('title', {}, draw('path', { class: 'wire', d: wire.d }, svg), `net ${wire.net}`);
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

function addFinding(key, { severity, text, where }) {
  let item = findingItems.get(key);
  if (!item) {
    item = make('li', '', $('findings'));
    findingItems.set(key, item);
  }
  item.className = severity;
  item.replaceChildren();
  make('strong', `${severity}: `, item);
  item.append(text);
  if (where) make('small', where, item);
  $('no-findings').hidden = true;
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

function show({ snapshot, screens, pace }) {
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
  screens.forEach(paint);
  // Serial text comes byte by byte: each box is drawn once, however much has arrived.
  const changed = new Set((snapshot.serial ?? []).map(({ part, port }) => `${part} ${port}`));
  for (const key of changed) {
    let box = serialBoxes.get(key);
    if (!box) {
      if (!serialBoxes.size) $('serial').replaceChildren();
      make('h3', key, $('serial'));
      box = make('pre', '', $('serial'));
      box.tabIndex = 0;
      serialBoxes.set(key, box);
    }
    // Follow the end only while the reader is there.
    const atEnd = box.scrollTop + box.clientHeight >= box.scrollHeight - 4;
    box.textContent = plainText(view.serial.get(key));
    if (atEnd) box.scrollTop = box.scrollHeight;
  }
  for (const finding of snapshot.findings ?? []) addFinding(finding.id, findingText(finding));
  for (const note of snapshot.notes ?? []) addFinding(note, { severity: 'Note', text: note, where: '' });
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
  make('small', project.summary, button);
  button.addEventListener('click', () => choose(project));
}
$('rom-file').addEventListener('change', async event => {
  const file = event.target.files[0];
  rom = file ? new Uint8Array(await file.arrayBuffer()) : null;
  if (chosen) choose(chosen);
});
$('run').addEventListener('click', () => { engine.run(); $('pause').disabled = false; $('pause').focus(); });
$('pause').addEventListener('click', () => { engine.pause(); $('run').disabled = false; $('run').focus(); });
$('reset').addEventListener('click', () => {
  if (!loaded) return;
  clear();
  setRunning(false, 'Opening the board...');
  engine.reset();
});
