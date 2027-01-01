// The time view of a test script: the panel "Script" with its lanes, blocks, step list, inspector
// and text, and the button presses under the waveforms. What a block does is in timeline.js.
import { remember, remembered } from './files.js';
import {
  checkName, checked, createRecord, createTrace, dipped, formatScript, laneName, lastTime, lightCheck, lightWord,
  micros, moved, movedPoint, movedRamp, parseScript, plannedVolts, pressed, ramped, readScript, reason, rowsOf, signals,
  stepTimes, stepsPath, stretched, withLight, without, withoutPoint, withoutRamp, writeScript,
} from './timeline.js';
import { stepStates, stepText } from '../steps.js';

const KEPT = 'simple-inputs', RULER = 20, LABELS = 128;
const HIGH = { in: 24, supply: 38, out: 22, row: 19 };
const ARROWS = { ArrowLeft: -1, ArrowRight: 1 };
const seconds = t => Number((t / 1e6).toFixed(3));
const cut = (text, most) => (text.length > most ? `${text.slice(0, Math.max(1, most - 1))}…` : text);
const shortNumber = value => (typeof value === 'number' ? Number(value.toFixed(3)) : String(value));

/**
 * `functions()` are the presses this board knows, `supplies()` its supplies `{ name, volts }`,
 * `leds()` the names of its LEDs, `script()` the open test script or null, `save(script)` keeps
 * another one with the project, `redraw()` draws the waveforms again, `record()` starts the
 * circuit from the beginning and `held(name)` says whether a button is down now.
 */
export function createTimeView({ $, make, functions, supplies, leds, script, save, redraw, record: startRun }) {
  const svg = $('times'), labels = $('sc-labels'), inputs = $('inputs'), panel = $('p-play'), scroll = $('sc-scroll'), area = $('sc-area');
  const record = createRecord(), trace = createTrace();
  let mode = ['blocks', 'lines', 'off'].includes(remembered(KEPT)) ? remembered(KEPT) : 'blocks';
  // Kept while the same project is opened again, as a run of its script does.
  let project = '', history = [], zoom = 1, head = null, tab = 'time', recording = null, invalid = false;
  const took = new Map();
  let model = null, view = null, sel = null, dragged = null, play = null, drawn = 0, waiting = 0, typing = 0;

  function shape(name, attributes, parent, text) {
    const element = document.createElementNS('http://www.w3.org/2000/svg', name);
    for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, value);
    if (text !== undefined) element.textContent = text;
    return parent.appendChild(element);
  }

  // ---- the presses under the waveforms

  function choose(next) {
    mode = next;
    remember(KEPT, mode);
    for (const button of document.querySelectorAll('[data-inputs]')) button.setAttribute('aria-pressed', button.dataset.inputs === mode);
    redraw();
  }
  for (const button of document.querySelectorAll('[data-inputs]')) button.addEventListener('click', () => choose(button.dataset.inputs));

  /** Under the waveforms, on the same time axis. */
  function under(from, to) {
    const lanes = mode === 'off' || !(to > from) ? [] : record.shown(from, to);
    inputs.toggleAttribute('hidden', !lanes.length);
    inputs.replaceChildren();
    if (!lanes.length) return;
    const width = Math.max(100, inputs.parentElement.clientWidth), height = lanes.length * 20, x = share => share * width;
    inputs.setAttribute('viewBox', `0 0 ${width} ${height}`);
    inputs.style.setProperty('height', `${height}px`);
    lanes.forEach(({ name, spans }, i) => {
      const top = i * 20;
      shape('path', { class: 'rule', d: `M0 ${top + 19.5}H${width}` }, inputs);
      if (mode === 'lines') shape('path', { class: 'press-line', d: stepsPath(spans, x, top + 4, top + 16) }, inputs);
      else for (const [a, b] of spans) shape('rect', { class: 'press', x: x(a), y: top + 3, width: Math.max(2, x(b) - x(a)), height: 13, rx: 1.5 }, inputs);
      shape('text', { x: 4, y: top + 14 }, inputs, name);
    });
  }

  // ---- the script as data

  const current = () => script() ?? { name: 'Script', steps: [] };
  const durations = steps => steps.map(step => took.get(JSON.stringify(step)));
  function read() {
    model = readScript(current(), durations(current().steps));
  }
  const listOf = kind => ({ b: model.blocks, r: model.ramps, p: model.points })[kind];
  const chosen = () => (sel && listOf(sel.kind)[sel.i] ? listOf(sel.kind)[sel.i] : null);
  const key = (kind, one) => (kind === 'b' ? `${laneName(one)} ${one.from}` : kind === 'r' ? `${one.part} ${one.from}` : `${checkName(one.step.expect ? one.step : { expect: one.step })} ${one.t}`);

  /** Keeps another script, and what was chosen stays chosen. */
  function commit(next, mark = sel && chosen() ? [sel.kind, key(sel.kind, chosen())] : null) {
    if (JSON.stringify(next) === JSON.stringify(script())) return;
    history.push(JSON.stringify(current()));
    if (history.length > 100) history.shift();
    store(next, mark);
  }
  function store(next, mark) {
    play = null;
    save(next);
    read();
    sel = null;
    if (mark) {
      const i = listOf(mark[0]).findIndex(one => key(mark[0], one) === mark[1]);
      if (i >= 0) sel = { kind: mark[0], i };
    }
    refresh();
  }
  /** A changed model, with the block `i` of `kind` still chosen. */
  function change(next, kind = sel?.kind, i = sel?.i) {
    const list = { b: next.blocks, r: next.ramps, p: next.points }[kind];
    commit(writeScript(current(), next), list?.[i] ? [kind, key(kind, list[i])] : null);
  }

  function undo() {
    if (!history.length) return;
    store(JSON.parse(history.pop()), null);
    if (tab === 'text') area.value = formatScript(current());
  }

  function remove() {
    if (!chosen()) return;
    const next = { b: without, r: withoutRamp, p: withoutPoint }[sel.kind](model, sel.i);
    sel = null;
    commit(writeScript(current(), next), null);
    $('check-add').focus();
  }

  // ---- drawing

  /** The supply that "Add ramp" and "Add dip" take. */
  const supply = () => supplies().find(({ name }) => name === $('sc-supply').value) ?? supplies()[0];
  const startVolts = name => trace.points(`volts of ${name}`)[0]?.[1] ?? supplies().find(one => one.name === name)?.volts ?? 5;

  function lanes() {
    const out = [], names = [...new Set(model.blocks.map(laneName))], all = functions().map(laneName);
    for (const name of [...new Set([...(all.length <= 6 ? all : []), ...names])]) out.push({ kind: 'in', name });
    const feeds = supplies().map(({ name }) => name), ramped = model.ramps.map(({ part }) => part);
    for (const name of new Set([...(feeds.length === 1 ? feeds : []), ...ramped])) out.push({ kind: 'supply', name });
    const wanted = signals(current()), lights = leds();
    const shown = new Set([...(lights.length <= 8 ? lights : []), ...wanted.map(({ name }) => name)]);
    for (const name of shown) out.push({ kind: 'out', name });
    return out;
  }

  function total() {
    const most = Math.max(1_500_000, lastTime(model), trace.now() * 1e6, head ?? 0);
    return Math.ceil((most * 1.04) / 500_000) * 500_000;
  }

  const verdict = point => {
    const done = play?.steps[point.n - 1];
    return done ? (done.ok ? 'pass' : 'fail') : 'grey';
  };

  function group(kind, i, parent, words, more = '') {
    const one = shape('g', { class: `mark ${more}${sel?.kind === kind && sel.i === i ? ' sel' : ''}`, tabindex: 0, role: 'button', 'data-sel': `${kind}:${i}`, 'aria-label': words }, parent);
    shape('title', {}, one, words);
    return one;
  }

  function draw() {
    clearTimeout(waiting);
    waiting = 0;
    if (!model || !panel.offsetParent || tab !== 'time') return;
    drawn = performance.now();
    const room = Math.max(160, scroll.clientWidth), width = Math.round(room * zoom), end = dragged?.end ?? total();
    const x = t => 4 + (t / end) * (width - 10), now = trace.now() * 1e6, at = head ?? now;
    view = { end, width, x, time: px => Math.min(end, Math.max(0, ((px - 4) / (width - 10)) * end)) };
    const all = lanes(), had = svg.contains(document.activeElement) && document.activeElement.dataset.sel;
    const checks = model.points.map((point, i) => [point, i]).filter(([{ step }]) => step.expect);
    const others = model.points.map((point, i) => [point, i]).filter(([{ step }]) => !step.expect);
    const span = ([{ t, step, wide }]) => [x(t), x(t) + Math.max(14, x(t + micros(step.expect?.within ?? 0) + (step.expect ? 0 : wide)) - x(t), Math.min(150, (step.expect ? checkName(step) : stepText(step)).length * 5.6 + 8)) + 2];
    const count = rows => Math.max(1, ...rows.map(row => row + 1));
    const checkRows = rowsOf(checks.map(span));
    let otherRows = rowsOf(others.map(span));
    // Too many to name, as a recorded flight: marks, with the words on pointing.
    const dense = count(otherRows) > 3;
    if (dense) otherRows = rowsOf(others.map(([point]) => [x(point.t), x(point.t) + 6]));
    if (checks.length) all.push({ kind: 'checks', name: 'Checks', rows: checks, places: checkRows, high: count(checkRows) * HIGH.row + 3 });
    if (others.length) all.push({ kind: 'checks', name: 'Other steps', rows: others, places: otherRows, high: count(otherRows) * HIGH.row + 3 });
    const height = RULER + all.reduce((sum, lane) => sum + (lane.high ?? HIGH[lane.kind]), 0) + 2;

    for (const [one, wide] of [[svg, width], [labels, LABELS]]) {
      one.replaceChildren();
      one.setAttribute('viewBox', `0 0 ${wide} ${height}`);
      one.setAttribute('width', wide);
      one.setAttribute('height', height);
    }
    shape('rect', { class: 'ruler', x: 0, y: 0, width, height: RULER }, svg);
    const step = [1e4, 2e4, 5e4, 1e5, 2e5, 5e5, 1e6, 2e6, 5e6, 1e7, 2e7, 5e7, 1e8, 2e8, 5e8, 1e9].find(step => x(step) - x(0) >= 46) ?? 1e9;
    for (let t = 0; t <= end; t += step) {
      shape('path', { class: 'tick', d: `M${x(t)} ${RULER - 6}V${height}` }, svg);
      shape('text', { class: 'small', x: x(t) + 3, y: 13 }, svg, `${seconds(t)} s`);
    }
    shape('text', { class: head !== null && head < now ? 'back' : 'small', x: 4, y: 13 }, labels, head !== null && head < now ? `Recorded ${seconds(head)} s` : `t ${seconds(at)} s`);

    let top = RULER;
    for (const lane of all) {
      const high = lane.high ?? HIGH[lane.kind], low = top + high - 4;
      shape('path', { class: 'rule', d: `M0 ${top + high - 0.5}H${width}` }, svg);
      shape('path', { class: 'rule', d: `M0 ${top + high - 0.5}H${LABELS}` }, labels);
      const name = shape('text', { x: 4, y: top + 14 }, labels, cut(lane.kind === 'supply' ? `Supply ${lane.name.replace(/:supply$/, '')}` : lane.name, lane.kind === 'checks' ? 19 : 13));
      shape('title', {}, name, lane.name);
      if (lane.kind === 'in') {
        model.blocks.forEach((block, i) => {
          if (laneName(block) !== lane.name) return;
          const to = block.to ?? end, words = `${lane.name}, at ${seconds(block.from)} s, ${block.to === null ? 'stays down' : `for ${(to - block.from) / 1000} ms`}`;
          const one = group('b', i, svg, words);
          shape('rect', { class: 'press', x: x(block.from), y: top + 3, width: Math.max(5, x(to) - x(block.from)), height: high - 7, rx: 1.5 }, one);
          if (block.to !== null) shape('rect', { class: 'grip', 'data-grip': 'end', x: x(to) - 2, y: top + 1, width: 8, height: high - 3 }, one);
        });
      } else if (lane.kind === 'supply') drawSupply(lane.name, top, low, high, at);
      else if (lane.kind === 'out') drawOutput(lane.name, top, low, now, at);
      else {
        lane.rows.forEach(([point, i], nth) => {
          const check = Boolean(point.step.expect), from = x(point.t), length = check ? micros(point.step.expect.within ?? 0) : point.wide;
          const said = check ? checkName(point.step) : stepText(point.step), y = top + 2 + lane.places[nth] * HIGH.row;
          const wide = Math.max(6, x(point.t + length) - from), [a, b] = dense && !check ? [from, from + 7] : span([point, i]), state = check ? verdict(point) : '';
          const one = group('p', i, svg, `${stepText(point.step)}, at ${seconds(point.t)} s${state === 'pass' ? ', passed' : state === 'fail' ? ', failed' : ''}`, check && lightCheck(point.step) ? 'move' : '');
          // The chip holds its words; the line under them is how long the check may take.
          shape('rect', { class: check ? `chk ${state}` : 'plain', x: from, y, width: Math.max(wide, b - a - 2), height: HIGH.row - 3, rx: 1.5 }, one);
          if (length) shape('path', { class: 'window', d: `M${from} ${y + HIGH.row - 4}H${from + wide}` }, one);
          if (!dense || check) shape('text', { class: 'said', x: from + 4, y: y + 12 }, one, cut(said, Math.floor((b - a - 6) / 5.6)));
          if (check && lightCheck(point.step)) shape('rect', { class: 'grip', 'data-grip': 'end', x: from + wide - 3, y, width: 7, height: HIGH.row - 3 }, one);
        });
      }
      top += high;
    }
    if (now > 0) shape('path', { class: 'now-line', d: `M${x(now)} ${RULER}V${height}` }, svg);
    shape('path', { class: 'head-line', d: `M${x(at)} 0V${height}` }, svg);
    shape('path', { class: 'head-grip', d: `M${x(at) - 6} 0H${x(at) + 6}V6L${x(at)} 13L${x(at) - 6} 6Z` }, svg);
    if (had) svg.querySelector(`[data-sel="${had}"]`)?.focus({ preventScroll: true });
  }

  /** What the supply is set to by the script, what the run gave, and the ramps. */
  function drawSupply(name, top, low, high, at) {
    const { x, end } = view, start = startVolts(name), mine = model.ramps.filter(ramp => ramp.part === name);
    const points = trace.points(`volts of ${name}`), most = Math.max(5.5, ...mine.map(({ to }) => to), ...points.map(([, v]) => v)) * 1.05;
    const y = volts => low - (Math.max(0, volts) / most) * (high - 8);
    const times = [...new Set([0, end, ...mine.flatMap(({ from, over }) => [from - 1, from, from + over])])].filter(t => t >= 0 && t <= end).sort((a, b) => a - b);
    shape('path', { class: 'plan', d: `M${times.map(t => `${x(t).toFixed(1)} ${y(plannedVolts(model.ramps, name, t, start)).toFixed(1)}`).join('L')}` }, svg);
    model.ramps.forEach((ramp, i) => {
      if (ramp.part !== name) return;
      const one = group('r', i, svg, `${name} to ${ramp.to} V, at ${seconds(ramp.from)} s, over ${ramp.over / 1000} ms`, 'move');
      const wide = Math.max(7, x(ramp.from + ramp.over) - x(ramp.from));
      shape('rect', { class: 'ramp', x: x(ramp.from), y: top + 3, width: wide, height: high - 7 }, one);
      shape('rect', { class: 'grip', 'data-grip': 'end', x: x(ramp.from) + wide - 2, y: top + 2, width: 7, height: high - 5 }, one);
    });
    wave(points, y, 'wave supply', trace.now() * 1e6);
    const value = trace.at(`volts of ${name}`, at / 1e6);
    shape('text', { class: 'value', x: LABELS - 5, y: top + 29, 'text-anchor': 'end' }, labels, value === undefined ? '' : `${value.toFixed(2)} V`);
  }

  /** A value that stays until it changes, drawn only as far as the run got. */
  function wave(points, y, kind, now) {
    let path = '';
    for (const [t, value] of points) path += path ? `H${view.x(t * 1e6).toFixed(1)}V${y(value).toFixed(1)}` : `M${view.x(t * 1e6).toFixed(1)} ${y(value).toFixed(1)}`;
    if (path) shape('path', { class: kind, d: `${path}H${view.x(now).toFixed(1)}` }, svg);
  }

  function drawOutput(name, top, low, now, at) {
    const signal = signals(current()).find(one => one.name === name), light = !signal || signal.key === 'light';
    const points = trace.points(name).map(([t, v]) => [t, typeof v === 'boolean' ? Number(v) : v]), numbers = points.map(([, v]) => v).filter(v => typeof v === 'number');
    if (numbers.length === points.length) {
      const most = light ? 1 : Math.max(1e-6, ...numbers), least = light ? 0 : Math.min(0, ...numbers);
      wave(points, value => low - ((value - least) / (most - least || 1)) * 15, 'wave', now);
    } else {
      // Texts: a mark at each change.
      for (const [t] of points) shape('path', { class: 'wave', d: `M${view.x(t * 1e6)} ${low - 15}V${low}` }, svg);
    }
    const value = trace.at(name, at / 1e6);
    shape('text', { class: 'value', x: LABELS - 5, y: top + 14, 'text-anchor': 'end' }, labels, value === undefined ? '' : cut(String(light ? Number(value).toFixed(2) : shortNumber(value)), 8));
  }

  // ---- the step list and the inspector

  function have(done) {
    const states = Object.entries(done.have?.state ?? {}).flatMap(([part, values]) => Object.entries(values).map(([name, value]) => `${part} ${name} ${value === null ? 'absent' : typeof value === 'object' ? JSON.stringify(value) : shortNumber(value)}`));
    const volts = Object.entries(done.have?.volts ?? {}).map(([net, value]) => `${net} ${value === null ? 'absent' : `${shortNumber(value)} V`}`);
    return [...states, ...volts].join(', ');
  }

  function list() {
    const now = current(), times = stepTimes(now, durations(now.steps));
    const states = play ? stepStates(now, play) : [];
    const items = now.steps.map((step, index) => {
      const done = play?.steps[index], mark = states[index]?.mark || (play?.finished ? 'skipped' : '');
      const item = document.createElement('li');
      item.className = mark;
      item.dataset.step = index;
      const row = make('button', '', item);
      row.type = 'button';
      make('time', `${(times[index] / 1e6).toFixed(2)} s`, row);
      make('span', step.expect?.at !== undefined || step.expect ? `Check ${checkName(step)}` : stepText(step), row);
      if (step.expect) {
        make('em', 'Expected', row);
        make('span', stepText(step).replace(/^Check[^:]*: /, '') + (step.expect.within ? `, within ${step.expect.within}` : ''), row);
        if (done && have(done)) { make('em', 'Actual', row); make('span', have(done), row); }
        else if (mark === 'skipped') { make('em', 'Actual', row); make('span', 'Not reached', row); }
      }
      if (done && !done.ok) make('small', reason(done), row);
      return item;
    });
    $('steps').replaceChildren(...items);
  }
  $('steps').addEventListener('click', event => {
    const item = event.target.closest('li[data-step]');
    if (!item) return;
    const n = Number(item.dataset.step) + 1;
    const found = [['p', model.points.findIndex(one => one.n === n)], ['r', model.ramps.findIndex(one => one.n === n)], ['b', model.blocks.findIndex(one => one.n === n || one.end === n)]].find(([, i]) => i >= 0);
    sel = found ? { kind: found[0], i: found[1] } : null;
    head = Math.round(stepTimes(current(), durations(current().steps))[n - 1]);
    inspect();
    draw();
  });

  function field(box, label, value, set, { step = 'any', min = 0 } = {}) {
    make('label', label, box).htmlFor = `sc-f-${box.childElementCount}`;
    const input = make('input', '', box);
    Object.assign(input, { type: 'number', id: `sc-f-${box.childElementCount - 1}`, step, min, value });
    input.addEventListener('change', () => { if (input.value !== '' && input.checkValidity()) set(Number(input.value)); else input.value = value; });
  }
  function select(box, label, value, options, set) {
    make('label', label, box).htmlFor = `sc-f-${box.childElementCount}`;
    const input = make('select', '', box);
    input.id = `sc-f-${box.childElementCount - 1}`;
    input.replaceChildren(...options.map(([key, words]) => new Option(words, key)));
    input.value = value;
    input.addEventListener('change', () => set(input.value));
  }

  function inspect() {
    const box = $('sc-fields'), one = model && chosen();
    const had = box.contains(document.activeElement) ? document.activeElement.id : '';
    $('sc-inspect').hidden = !one;
    $('press-gone').disabled = !one;
    box.replaceChildren();
    if (!one) return;
    const { kind, i } = sel, micro = (value, per) => Math.round(value * per);
    let what = 'Step';
    if (kind === 'b') {
      what = `Press ${laneName(one)}`;
      field(box, 'Start (s)', seconds(one.from), value => change(moved(model, i, micro(value, 1e6) - one.from, micro(value, 1e6) - one.from)));
      if (one.to !== null) field(box, 'Length (ms)', (one.to - one.from) / 1000, value => change(moved(model, i, 0, micro(value, 1000) - (one.to - one.from))), { min: 10 });
    } else if (kind === 'r') {
      what = `Ramp ${one.part}`;
      field(box, 'Start (s)', seconds(one.from), value => change(movedRamp(model, i, micro(value, 1e6) - one.from, micro(value, 1e6) - one.from)));
      field(box, 'Over (ms)', one.over / 1000, value => change(movedRamp(model, i, 0, micro(value, 1000) - one.over)));
      field(box, 'To (V)', one.to, value => change({ ...model, ramps: model.ramps.map((ramp, at) => (at === i ? { ...ramp, to: Math.min(60, value) } : ramp)) }));
    } else if (lightCheck(one.step)) {
      what = 'Check';
      field(box, 'Start (s)', seconds(one.t), value => change(movedPoint(model, i, micro(value, 1e6) - one.t)));
      field(box, 'Window (ms)', micros(one.step.expect.within ?? 0) / 1000, value => change(stretched(model, i, micro(value, 1000) - micros(one.step.expect.within ?? 0))));
      for (const part of new Set([...leds(), ...Object.keys(one.step.expect.state)])) {
        const range = one.step.expect.state[part]?.light, value = range ? lightWord(range) : 'none';
        const options = [['none', 'not checked'], ['on', 'on'], ['off', 'off'], ...(value === 'range' ? [['range', [].concat(range).join(' to ')]] : [])];
        select(box, part, value, options, word => {
          if (word === 'range') return;
          change({ ...model, points: model.points.map((point, at) => (at === i ? { ...point, step: withLight(point.step, part, word === 'none' ? null : word) } : point)) });
        });
      }
    } else {
      what = one.step.expect ? 'Check' : 'Step';
      make('code', JSON.stringify(one.step), box);
      make('p', 'Change it under Text.', box);
    }
    $('sc-kind').textContent = what;
    if (had) $(had)?.focus();
  }

  /** Everything after the script, the choice or the run has changed. */
  function refresh() {
    if (!model) return;
    const now = current(), any = Boolean(script()?.steps.length);
    $('no-play').hidden = any;
    $('play').disabled = !any || invalid;
    $('sc-undo').disabled = !history.length;
    $('sc-goon').checked = now.go_on === true;
    $('script-name').textContent = script()?.name ?? '';
    list();
    inspect();
    draw();
  }

  // ---- the pointer and the keys

  const pointTime = event => view.time(event.clientX - svg.getBoundingClientRect().left);
  const step = (kind, i, from, to, base) => (kind === 'b' ? moved(base, i, from, to) : kind === 'r' ? movedRamp(base, i, from, to) : from === to ? movedPoint(base, i, to) : stretched(base, i, to));
  const movable = (kind, i) => kind !== 'p' || (model.points[i].step.expect && lightCheck(model.points[i].step));

  svg.addEventListener('pointerdown', event => {
    if (event.button !== 0 || !view) return;
    const mark = event.target.closest('[data-sel]');
    event.preventDefault();
    if (mark) {
      const [kind, i] = mark.dataset.sel.split(':');
      sel = { kind, i: Number(i) };
      dragged = { start: event.clientX, model, end: view.end, kind, i: sel.i, grip: event.target.dataset.grip === 'end', fixed: !movable(kind, sel.i) };
    } else {
      // On empty room: the playhead goes there, and nothing is chosen.
      sel = null;
      dragged = { head: true };
      head = Math.round(pointTime(event) / 10_000) * 10_000;
    }
    svg.setPointerCapture(event.pointerId);
    inspect();
    draw();
    if (mark) svg.querySelector(`[data-sel="${mark.dataset.sel}"]`)?.focus({ preventScroll: true });
  });
  svg.addEventListener('pointermove', event => {
    if (!dragged) return;
    if (dragged.head) {
      head = Math.round(pointTime(event) / 10_000) * 10_000;
      return draw();
    }
    const { kind, i, grip, start } = dragged;
    // A click is not yet a move.
    if (dragged.fixed || (!dragged.far && Math.abs(event.clientX - start) < 3)) return;
    dragged.far = true;
    const by = ((event.clientX - start) * view.end) / (view.width - 10);
    model = step(kind, i, grip ? 0 : by, by, dragged.model);
    draw();
  });
  svg.addEventListener('pointerup', () => {
    const was = dragged;
    dragged = null;
    // At the end of what was run the playhead goes on with the run.
    if (was?.head && trace.now() > 0 && Math.abs(view.x(head) - view.x(trace.now() * 1e6)) < 6) head = null;
    if (was?.far) change(model, was.kind, was.i);
    else draw();
  });
  svg.addEventListener('pointercancel', () => {
    if (dragged?.model) model = dragged.model;
    dragged = null;
    draw();
  });
  svg.addEventListener('focusin', event => {
    const mark = event.target.closest('[data-sel]');
    if (!mark || dragged) return;
    const [kind, i] = mark.dataset.sel.split(':');
    if (sel?.kind === kind && sel.i === Number(i)) return;
    sel = { kind, i: Number(i) };
    inspect();
    draw();
  });
  svg.addEventListener('keydown', event => {
    if (!chosen()) return;
    if (event.key === 'Delete' || event.key === 'Backspace') { event.preventDefault(); return remove(); }
    const by = ARROWS[event.key] * (event.ctrlKey ? 100_000 : 10_000);
    if (!by || !movable(sel.kind, sel.i)) return;
    event.preventDefault();
    change(step(sel.kind, sel.i, event.shiftKey ? 0 : by, by, model));
    svg.querySelector(`[data-sel="${sel?.kind}:${sel?.i}"]`)?.focus({ preventScroll: true });
  });
  addEventListener('keydown', event => {
    if (!(event.ctrlKey || event.metaKey) || event.shiftKey || event.key.toLowerCase() !== 'z' || !panel.offsetParent) return;
    // A text box undoes its own typing; the editor of the circuit has its own too.
    if (event.target.closest?.('input, textarea, select') || document.body.classList.contains('drawing')) return;
    if (!panel.contains(event.target) && event.target !== document.body) return;
    event.preventDefault();
    undo();
  });

  // ---- the buttons

  /** Where something new goes: at the playhead, or half a second after everything else. */
  const here = () => head ?? (model.end || model.blocks.length || model.points.length ? Math.round((lastTime(model) + 500_000) / 10_000) * 10_000 : 100_000);
  function add(next, kind) {
    const list = { b: 'blocks', r: 'ramps', p: 'points' }[kind];
    if (next === model) return;
    change(next, kind, next[list].length - (next[list].length - model[list].length));
  }
  $('press-add').addEventListener('click', () => {
    const one = functions()[Number($('press-what').value)];
    if (one) add(pressed(model, one, here()), 'b');
  });
  $('ramp-add').addEventListener('click', () => {
    const feed = supply();
    if (!feed) return;
    const t = here(), was = plannedVolts(model.ramps, feed.name, t, startVolts(feed.name));
    add(ramped(model, feed.name, t, was > 2 ? 2 : startVolts(feed.name)), 'r');
  });
  $('dip-add').addEventListener('click', () => {
    const feed = supply();
    if (!feed) return;
    const t = here();
    add(dipped(model, feed.name, t, 2, plannedVolts(model.ramps, feed.name, t, startVolts(feed.name))), 'r');
  });
  $('check-add').addEventListener('click', () => {
    const t = here(), state = {};
    // As the run showed it at that time; without a run the first LED is on.
    for (const name of leds().slice(0, 8)) {
      const value = trace.at(name, t / 1e6);
      if (value !== undefined) state[name] = { light: value >= 0.05 ? [0.1, 1] : [0, 0.02] };
    }
    if (!Object.keys(state).length && leds().length) state[leds()[0]] = { light: [0.1, 1] };
    const next = Object.keys(state).length ? checked(model, t, state) : { ...model, points: [...model.points, { t, wide: 0, at: true, n: 1e9, step: { expect: { at: `${t / 1000}ms`, findings: 'none' } } }] };
    add(next, 'p');
  });
  $('press-gone').addEventListener('click', remove);
  $('sc-undo').addEventListener('click', undo);
  $('sc-goon').addEventListener('change', () => {
    const { go_on: old, ...rest } = current();
    commit($('sc-goon').checked ? { ...rest, go_on: true } : rest);
  });
  const zoomTo = next => {
    const middle = (scroll.scrollLeft + scroll.clientWidth / 2) / (scroll.clientWidth * zoom);
    zoom = Math.min(40, Math.max(1, next));
    draw();
    scroll.scrollLeft = middle * scroll.clientWidth * zoom - scroll.clientWidth / 2;
  };
  $('sc-in').addEventListener('click', () => zoomTo(zoom * 1.6));
  $('sc-out').addEventListener('click', () => zoomTo(zoom / 1.6));
  $('sc-fit').addEventListener('click', () => { zoomTo(1); scroll.scrollLeft = 0; });
  $('play').addEventListener('click', () => { flush(); head = null; stopRecording(); });

  // ---- the text

  function flush() {
    if (!typing) return;
    clearTimeout(typing);
    typing = 0;
    const { script: next, error, line } = parseScript(area.value);
    invalid = Boolean(error);
    $('sc-error').textContent = error ? `Line ${line}: ${error}` : 'Script valid';
    $('sc-error').classList.toggle('bad', invalid);
    if (next) { sel = null; commit(next, null); }
    $('play').disabled = invalid || !script()?.steps.length;
  }
  area.addEventListener('input', () => { clearTimeout(typing); typing = setTimeout(flush, 300); });
  area.addEventListener('blur', flush);

  function show(next) {
    flush();
    tab = next;
    for (const button of $('sc-tabs').children) button.setAttribute('aria-selected', button.dataset.view === tab);
    $('sc-time').hidden = tab !== 'time';
    $('sc-text').hidden = tab !== 'text';
    for (const id of ['sc-adds', 'sc-zoom']) $(id).hidden = tab !== 'time';
    if (tab === 'text') {
      // What was typed stays as typed while it says the same.
      const typed = parseScript(area.value).script;
      if (!invalid && JSON.stringify(typed) !== JSON.stringify(current())) area.value = formatScript(current());
      if (!invalid) $('sc-error').textContent = 'Script valid';
    } else draw();
  }
  $('sc-tabs').addEventListener('click', event => { const button = event.target.closest('[data-view]'); if (button) show(button.dataset.view); });

  // ---- recording what is pressed in the circuit

  const recordButton = $('sc-record');
  function stopRecording() {
    if (!recording) return;
    const held = [...recording.values()];
    recording = null;
    recordButton.setAttribute('aria-pressed', false);
    for (const one of held) keepPress(one, trace.now() * 1e6);
  }
  function keepPress({ part, act, value, from }, to) {
    const next = pressed(model, { part, do: act, value }, from, Math.max(10_000, to - from));
    if (next !== model) commit(writeScript(current(), next), null);
  }
  recordButton.addEventListener('click', () => {
    if (recording) return stopRecording();
    startRun();
    recording = new Map();
    recordButton.setAttribute('aria-pressed', true);
    head = null;
  });

  /** A button or a pad was operated in the circuit at this time of the run. */
  function operated(part, action, value) {
    if (!recording || !model) return;
    const pad = action === 'touch' || (action === 'release' && value !== undefined);
    const name = laneName({ part, value: pad ? value : undefined }), t = Math.round(trace.now() * 1e6), down = recording.get(name);
    if (action === 'press' || action === 'touch' || (action === 'toggle' && !down)) {
      if (!down) recording.set(name, { part, act: action === 'touch' ? 'touch' : 'press', value: pad ? value : undefined, from: t });
    } else if ((action === 'release' || action === 'toggle') && down) {
      recording.delete(name);
      keepPress(down, t);
    }
  }

  const later = () => {
    if (waiting || dragged || !panel.offsetParent) return;
    waiting = setTimeout(() => {
      draw();
      // A zoomed view goes along with the run.
      if (zoom > 1 && head === null && view) {
        const at = view.x(trace.now() * 1e6);
        if (at > scroll.scrollLeft + scroll.clientWidth - 20 || at < scroll.scrollLeft) scroll.scrollLeft = at - scroll.clientWidth / 2;
      }
    }, Math.max(0, 100 - (performance.now() - drawn)));
  };
  new ResizeObserver(() => draw()).observe($('sc-time'));

  choose(mode);
  return {
    under, draw: () => { draw(); },
    operated,
    see: (t, states) => record.see(t, states),
    /** What the lanes show of this moment of the run: `{ name: value }`. */
    sample(t, values) {
      trace.see(t, values);
      later();
    },
    /** The signals that should be sampled. */
    signals: () => (model ? signals(current()) : []),
    played(next) {
      const steps = current().steps;
      // How long the checks waited, so that they are drawn as long.
      let before = 0;
      steps.forEach((one, i) => {
        const done = next.steps[i];
        if (!done || one.expect?.at !== undefined) return;
        if (one.expect) took.set(JSON.stringify(one), Math.max(0, Math.round((done.t - before) * 1e6)));
        before = done.t;
      });
      const said = JSON.stringify([next.steps.map(done => done?.ok), next.step, next.finished]);
      const news = !play || said !== play.said;
      play = { ...next, said };
      if (!news) return;
      read();
      list();
      later();
    },
    clear() {
      record.clear();
      trace.clear();
      model = view = dragged = play = null;
      clearTimeout(waiting);
      waiting = 0;
      svg.replaceChildren();
      labels.replaceChildren();
      inputs.replaceChildren();
      inputs.setAttribute('hidden', '');
      $('steps').replaceChildren();
      $('sc-inspect').hidden = true;
      $('play').disabled = true;
    },
    opened(name) {
      if (name !== project) {
        project = name;
        history = [];
        zoom = 1;
        head = sel = recording = null;
        took.clear();
        clearTimeout(typing);
        typing = 0;
        invalid = false;
        area.value = '';
        $('sc-error').textContent = '';
        recordButton.setAttribute('aria-pressed', false);
      }
      read();
      if (sel && !chosen()) sel = null;
      const all = functions(), feeds = supplies();
      $('press-what').replaceChildren(...all.map((one, i) => new Option(laneName({ part: one.part, value: one.value }), i)));
      for (const id of ['press-what', 'press-add', 'sc-record']) $(id).hidden = !all.length;
      $('sc-supply').replaceChildren(...feeds.map(({ name }) => new Option(name.replace(/:supply$/, ''), name)));
      $('sc-supply').hidden = feeds.length < 2;
      for (const id of ['ramp-add', 'dip-add']) $(id).hidden = !feeds.length;
      show(tab);
      refresh();
    },
  };
}
