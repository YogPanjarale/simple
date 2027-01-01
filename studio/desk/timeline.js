// A test script over time: button presses, supply ramps and checks as blocks that can be moved and
// written back, its text, and what a run recorded. Times are whole microseconds. No browser objects.

const TAP = 60_000, LEAST = 10_000;
/** How wide a check is drawn: it ends as soon as it is met, at the latest after "within". */
const CHECK = 200_000;
const UNITS = { s: 1e6, ms: 1e3, us: 1, 'µs': 1, ns: 1e-3, ps: 1e-6 };
const TIME = /^\s*([\d.]+)\s*(s|ms|us|µs|ns|ps)\s*$/;

/** A time of a script, "200ms" or a number of seconds, in microseconds. */
export function micros(time) {
  if (typeof time === 'number') return Math.round(time * 1e6);
  const [, number, unit] = TIME.exec(String(time)) ?? [];
  return number && Number.isFinite(Number(number)) ? Math.round(Number(number) * UNITS[unit]) : 0;
}
export const written = time => (time % 1e6 === 0 ? `${time / 1e6}s` : time % 1000 ? `${time}us` : `${time / 1000}ms`);

// ---------------------------------------------------------------- a script

const listed = value => (Array.isArray(value) ? value : [value]);
/** The presses and releases in a step, or null if it does something else. */
function hands([what, value]) {
  if (what === 'press' || what === 'release') return listed(value).map(part => ({ part, act: what }));
  if (what !== 'do') return null;
  const all = listed(value);
  if (!all.every(one => ['press', 'touch', 'release'].includes(one?.do) && Object.keys(one).every(key => ['part', 'do', 'value'].includes(key)))) return null;
  return all.map(one => ({ part: one.part, act: one.do, value: one.value }));
}

/** A step that sets a supply's voltage, over a time or at once. */
function supplyStep([what, value]) {
  if (what !== 'ramp' && what !== 'do') return null;
  const [level, keys] = what === 'ramp' ? ['to', ['part', 'do', 'to', 'over']] : ['value', ['part', 'do', 'value']];
  if (typeof value?.part !== 'string' || value.do !== 'volts' || typeof value[level] !== 'number' || !Object.keys(value).every(key => keys.includes(key))) return null;
  return { part: value.part, to: value[level], over: what === 'ramp' ? micros(value.over) : 0, how: what };
}

/**
 * A script as blocks (a button is down from `from` to `to`; null: it stays down), ramps of supplies
 * and points (every other step). `n` keeps the order of what happens at the same time. `took[i]` is
 * how long step `i` waited in a run; a check without its own time is drawn that long.
 */
export function readScript(script, took = []) {
  const blocks = [], ramps = [], points = [];
  let t = 0, n = 0, quiet = 0;
  for (const step of script.steps) {
    const entry = Object.entries(step)[0] ?? [], [what, value] = entry;
    n += 1;
    if (what === 'wait') { t += micros(value); continue; }
    if (what === 'expect' && value?.at !== undefined) { points.push({ t: micros(value.at), wide: 0, step, n, at: true }); continue; }
    quiet = t;
    if (what === 'tap') {
      for (const part of listed(value)) blocks.push({ part, act: 'press', from: t, to: t + TAP, n, end: n });
      t += TAP;
      quiet = t;
      continue;
    }
    const supply = supplyStep(entry);
    if (supply) { ramps.push({ ...supply, from: t, n }); continue; }
    const found = hands(entry);
    const open = ({ part, value }) => blocks.findLast(block => block.part === part && block.value === value && block.to === null);
    if (found?.every(hand => hand.act !== 'release' || open(hand))) {
      for (const { part, act, value } of found) {
        if (act === 'release') Object.assign(open({ part, value }), { to: t, end: n });
        else blocks.push({ part, act, ...(value !== undefined && { value }), from: t, to: null, n, end: null });
      }
      continue;
    }
    const wide = what === 'expect' ? took[n - 1] ?? Math.min(CHECK, micros(value.within ?? 0)) : 0;
    points.push({ t, wide, step, n });
    t += wide;
    quiet = t;
  }
  // A wait at the very end is kept.
  return { blocks, ramps, points, end: t, tail: t - quiet };
}

/** An expectation that gets its own time: the run then looks at it there, beside the steps. */
function fixed(step, t) {
  const { at, within, ...rest } = step.expect;
  return { expect: { at: written(t), ...(within !== undefined && { within }), ...rest } };
}

/** The steps that do this, with everything else of the script as it was. */
export function writeScript(script, { blocks, ramps = [], points, tail = 0 }) {
  const events = [];
  for (const block of blocks) {
    const { part, act, value, from, to, n, end } = block;
    events.push({ t: from, n, act, part, value, block });
    if (to !== null) events.push({ t: to, n: end, act: 'release', part, value, block });
  }
  for (const ramp of ramps) events.push({ t: ramp.from, n: ramp.n, ramp });
  // Something that now happens while a check waits would come too late: that check gets its time.
  for (const { t, n, step, wide, at } of points) {
    const meant = !at && wide > 0 && events.some(event => (event.t > t || (event.t === t && event.n > n)) && event.t < t + wide);
    events.push(meant ? { t, n, step: fixed(step, t), wide: 0, at: true } : { t, n, step, wide, at });
  }
  events.sort((a, b) => a.t - b.t || a.n - b.n);
  const steps = [], short = ({ value, from, to }) => value === undefined && to !== null && to - from === TAP;
  let now = 0;
  const goto = t => { if (t > now) { steps.push({ wait: written(t - now) }); now = t; } };
  while (events.length) {
    const event = events.shift();
    // A check with its own time does not hold up the steps.
    if (event.at) { steps.push(event.step); continue; }
    goto(event.t);
    if (event.step) { steps.push(event.step); now += event.wide; continue; }
    if (event.ramp) {
      const { part, to, over, how } = event.ramp;
      steps.push(over === 0 && how !== 'ramp' ? { do: { part, do: 'volts', value: to } } : { ramp: { part, do: 'volts', to, over: written(over) } });
      continue;
    }
    // A short press alone, or several at once, is a tap.
    if (event.act === 'press' && short(event.block)) {
      const { from, to } = event.block, during = events.filter(({ t, at }) => !at && t <= to), mine = during.filter(({ block }) => block && block.act === 'press' && short(block) && block.from === from);
      if (during.every(other => mine.includes(other) || (other.t === to && other.n > event.block.end))) {
        const parts = [event.part, ...mine.filter(({ act }) => act !== 'release').map(({ part }) => part)];
        steps.push({ tap: parts.length > 1 ? parts : event.part });
        for (const other of mine) events.splice(events.indexOf(other), 1);
        now = to;
        continue;
      }
    }
    if (event.value !== undefined || event.act === 'touch') { steps.push({ do: { part: event.part, do: event.act, ...(event.value !== undefined && { value: event.value }) } }); continue; }
    const last = steps.at(-1);
    if (last?.[event.act]) last[event.act] = [...listed(last[event.act]), event.part];
    else steps.push({ [event.act]: event.part });
  }
  if (tail > 0) steps.push({ wait: written(tail) });
  return { ...script, steps };
}

const same = (a, b) => a.part === b.part && a.value === b.value;
const late = ({ blocks, ramps = [], points }) => Math.max(0, ...blocks.flatMap(({ n, end }) => [n, end ?? 0]), ...ramps.map(({ n }) => n), ...points.map(({ n }) => n));
const round = time => Math.round(time / LEAST) * LEAST;
const put = (list, i, one) => list.map((old, at) => (at === i ? one : old));
const drop = (list, i) => list.filter((_, at) => at !== i);

/** Moves a block by `from` and `to` (the same for both keeps its length). It never passes a press of the same button. */
export function moved(model, i, from, to) {
  const block = model.blocks[i], others = model.blocks.filter(one => one !== block && same(one, block));
  const before = Math.max(0, ...others.filter(one => one.from < block.from).map(one => one.to ?? Infinity)), after = Math.min(Infinity, ...others.filter(one => one.from > block.from).map(one => one.from));
  const stop = block.to ?? block.from;
  let start = round(block.from + from), last = round(stop + to);
  if (from === to) {
    const length = stop - block.from;
    start = Math.max(before, Math.min(start, after - length));
    last = start + length;
  } else {
    start = Math.max(before, Math.min(start, stop - LEAST));
    last = Math.min(after, Math.max(last, block.from + LEAST));
    if (from) last = stop; else start = block.from;
  }
  // What was moved comes after what already happens at that time.
  const n = late(model) + 1;
  return { ...model, blocks: put(model.blocks, i, { ...block, from: start, to: block.to === null ? null : last, n, end: block.to === null ? null : n + 1 }) };
}

/** Moves a check or another step. A check then has its own time. */
export function movedPoint(model, i, by) {
  const point = model.points[i], t = Math.max(0, round(point.t + by)), n = late(model) + 1;
  const next = 'expect' in point.step ? { t, n, step: fixed(point.step, t), wide: 0, at: true } : { ...point, t, n };
  return { ...model, points: put(model.points, i, next) };
}

/** Another window for a check, `by` longer. */
export function stretched(model, i, by) {
  const point = model.points[i], length = Math.max(0, round(micros(point.step.expect.within ?? 0) + by));
  const { within, ...rest } = point.step.expect;
  return { ...model, points: put(model.points, i, { ...point, wide: 0, at: true, step: fixed({ expect: { ...rest, ...(length && { within: written(length) }) } }, point.t) }) };
}

/** Moves a ramp (`from` and `to` the same) or one of its ends. */
export function movedRamp(model, i, from, to) {
  const ramp = model.ramps[i], stop = ramp.from + ramp.over;
  let start = Math.max(0, round(ramp.from + from)), over = ramp.over;
  if (from !== to) {
    if (from) { start = Math.min(start, stop); over = stop - start; }
    else { start = ramp.from; over = Math.max(0, round(stop + to) - start); }
  }
  return { ...model, ramps: put(model.ramps, i, { ...ramp, from: start, over, n: late(model) + 1 }) };
}

export const without = (model, i) => ({ ...model, blocks: drop(model.blocks, i) });
export const withoutRamp = (model, i) => ({ ...model, ramps: drop(model.ramps, i) });
export const withoutPoint = (model, i) => ({ ...model, points: drop(model.points, i) });

/** A press from `from` for `length`, which ends before the next one of the same button. */
export function pressed(model, { part, do: act, value }, from, length = 200_000) {
  const start = round(from), one = { part, value }, mine = model.blocks.filter(block => same(block, one));
  if (mine.some(block => start >= block.from && start < (block.to ?? Infinity))) return model;
  const next = Math.min(start + Math.max(LEAST, round(length)), ...mine.filter(block => block.from > start).map(block => block.from)), n = late(model) + 1;
  return { ...model, blocks: [...model.blocks, { part, act, ...(value !== undefined && { value }), from: start, to: next, n, end: n + 1 }] };
}

/** One more press, half a second after everything else. */
export const added = (model, one) => pressed(model, one, round(model.end + (model.end ? 500_000 : 100_000)));

export const ramped = (model, part, from, to, over = 300_000) => ({ ...model, ramps: [...model.ramps, { part, to, over: round(over), how: 'ramp', from: round(from), n: late(model) + 1 }] });

/** The supply goes down to `low` volts, stays and comes back to `back`. */
export const dipped = (model, part, from, low, back) => ramped(ramped(model, part, from, low, 50_000), part, from + 250_000, back, 50_000);

export function checked(model, from, state, length = 200_000) {
  const t = round(from), step = fixed({ expect: { ...(length && { within: written(length) }), state } }, t);
  return { ...model, points: [...model.points, { t, wide: 0, step, n: late(model) + 1, at: true }] };
}

export const laneName = ({ part, value }) => (value === undefined ? part : `${part} ${value}`);

/** The time at which the last thing of a script is over. */
export const lastTime = ({ blocks, ramps, points, end }) => Math.max(end, ...blocks.map(({ from, to }) => to ?? from), ...ramps.map(({ from, over }) => from + over), ...points.map(({ t, step }) => t + micros(step.expect?.within ?? 0)));

/** What a supply is set to at this time by the script's ramps, from `start` volts. */
export function plannedVolts(ramps, part, t, start) {
  const mine = ramps.filter(ramp => ramp.part === part).sort((a, b) => a.from - b.from || a.n - b.n);
  let volts = start;
  for (let i = 0; i < mine.length && mine[i].from <= t; i++) {
    const { from, over, to } = mine[i], next = mine[i + 1], until = next && next.from <= t ? next.from : t;
    volts += (to - volts) * (over ? Math.min(1, (until - from) / over) : 1);
  }
  return volts;
}

// ---------------------------------------------------------------- checks

export const ON = [0.1, 1], OFF = [0, 0.02];

/** The script time of each step: when it begins, or the time a check has of its own. */
export function stepTimes(script, took = []) {
  let t = 0;
  return script.steps.map((step, i) => {
    const [what, value] = Object.entries(step)[0] ?? [];
    if (what === 'expect' && value?.at !== undefined) return micros(value.at);
    const from = t;
    if (what === 'wait') t += micros(value);
    else if (what === 'tap') t += TAP;
    else if (what === 'expect') t += took[i] ?? Math.min(CHECK, micros(value.within ?? 0));
    return from;
  });
}

/** A check that the timeline can draw and change: only the light of LEDs. */
export function lightCheck(step) {
  const expect = step?.expect;
  return Boolean(expect?.state) && Object.keys(expect).every(key => ['at', 'within', 'state'].includes(key))
    && Object.values(expect.state).every(want => Object.keys(want ?? {}).join() === 'light');
}

export const lightWord = range => (`${range}` === `${ON}` ? 'on' : `${range}` === `${OFF}` ? 'off' : 'range');

/** A short name for the block of a check. */
export function checkName(step) {
  if (lightCheck(step)) return Object.entries(step.expect.state).map(([part, { light }]) => `${part} ${lightWord(light) === 'range' ? [].concat(light).join(' to ') : lightWord(light)}`).join(', ') || 'nothing';
  const { at, within, ...rest } = step.expect;
  return Object.entries(rest).map(([key, value]) => (typeof value === 'object' && value !== null ? `${key} ${Object.keys(value).join(', ')}` : `${key} ${value}`)).join('; ');
}

/** The same check for another state of one LED: `on`, `off` or null for not looked at. */
export function withLight(step, part, word) {
  const state = { ...step.expect.state };
  if (word === null) delete state[part];
  else state[part] = { light: [...(word === 'on' ? ON : OFF)] };
  return { expect: { ...step.expect, state } };
}

/** Why a check failed, in short: what the board had against what was expected. */
export function reason(done) {
  const said = [], span = want => (Array.isArray(want) ? `${want[0] ?? ''} to ${want[1] ?? ''}` : `${want}`);
  const compare = (name, have, want, unit = '') => {
    const [low, high] = Array.isArray(want) ? want : [want - 0.01 * Math.abs(want), want + 0.01 * Math.abs(want)];
    if (typeof have === 'number' && ((low !== null && have < low) || (high !== null && have > high))) said.push(`${name} ${Number(have.toFixed(3))}${unit}, expected ${span(want)}${unit}`);
  };
  const want = done.step.expect ?? {};
  for (const [part, values] of Object.entries(done.have?.state ?? {})) for (const [key, value] of Object.entries(values)) compare(`${part} ${key}`, value, want.state?.[part]?.[key]);
  for (const [net, value] of Object.entries(done.have?.volts ?? {})) compare(net, value, want.volts?.[net], ' V');
  // What cannot be told from these says it in the engine's words.
  return said.length === done.why.length ? said.join('; ') : done.why.join('; ');
}

/** The signals that the checks of a script look at: `{ name, part, key }` or `{ name, net }`. */
export function signals(script) {
  const all = new Map();
  for (const { expect } of script?.steps ?? []) {
    for (const [part, want] of Object.entries(expect?.state ?? {})) {
      for (const key of Object.keys(want ?? {})) {
        const name = key === 'light' ? part : `${part} ${key}`;
        all.set(name, { name, part, key });
      }
    }
    for (const net of Object.keys(expect?.volts ?? {})) all.set(`${net} V`, { name: `${net} V`, net });
  }
  return [...all.values()];
}

/** The row of each block, so that none lies on another: `[from, to]` in, rows from 0 out. */
export function rowsOf(spans) {
  const ends = [], rows = [];
  for (const i of spans.map((_, i) => i).sort((a, b) => spans[a][0] - spans[b][0])) {
    let row = ends.findIndex(end => end <= spans[i][0]);
    if (row < 0) row = ends.length;
    ends[row] = spans[i][1];
    rows[i] = row;
  }
  return rows;
}

// ---------------------------------------------------------------- the text

const WORDS = ['wait', 'expect', 'press', 'release', 'tap', 'set', 'send', 'do', 'fault', 'ramp', 'stop'];
const isTime = time => (typeof time === 'number' ? time >= 0 && Number.isFinite(time) : TIME.test(String(time)) && Number.isFinite(Number(TIME.exec(String(time))[1])));

/** The line on which each element of the "steps" list begins. */
function stepLines(text) {
  const lines = [], start = text.search(/"steps"\s*:\s*\[/);
  let depth = 0, inside = 0, quoted = false, line = 1;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (c === '\n') line++;
    if (quoted) { if (c === '\\') i++; else if (c === '"') quoted = false; continue; }
    if (c === '"') quoted = true;
    else if (c === '{' || c === '[') {
      if (c === '{' && inside && depth === inside) lines.push(line);
      depth++;
      if (c === '[' && !inside && i > start) inside = depth;
    } else if (c === '}' || c === ']') { depth--; if (inside && depth < inside) break; }
  }
  return lines;
}

function wrong(step) {
  const keys = step && typeof step === 'object' && !Array.isArray(step) ? Object.keys(step) : [];
  if (keys.length !== 1) return 'a step is one word with its value';
  const [what] = keys, value = step[what];
  if (!WORDS.includes(what)) return `unknown step "${what}"`;
  if (what === 'wait' && !isTime(value)) return `wait: ${JSON.stringify(value)} is not a time, for example "200ms" or "1.5s"`;
  if (what === 'expect') {
    if (!value || typeof value !== 'object') return 'expect: it needs conditions';
    for (const key of ['at', 'within']) if (value[key] !== undefined && !isTime(value[key])) return `expect: ${key} ${JSON.stringify(value[key])} is not a time`;
    const unknown = Object.keys(value).find(key => !['at', 'within', 'serial', 'volts', 'state', 'screen', 'findings'].includes(key));
    if (unknown) return `expect: unknown key "${unknown}"`;
  }
  if (what === 'ramp') {
    if (typeof value?.part !== 'string') return 'ramp: it needs the "part" that is a supply';
    if (value.do !== 'volts') return 'ramp: "do" has to be "volts"';
    if (typeof value.to !== 'number' || !(value.to >= 0 && value.to <= 60)) return 'ramp: "to" is a number of volts from 0 to 60';
    if (!isTime(value.over)) return `ramp: over ${JSON.stringify(value.over)} is not a time`;
  }
  return '';
}

/** Text as `{ script }`, or `{ error, line }`. */
export function parseScript(text) {
  let script;
  try { script = JSON.parse(text); } catch (error) {
    const at = /position (\d+)/.exec(error.message), given = /line (\d+)/.exec(error.message);
    const line = given ? Number(given[1]) : at ? text.slice(0, Number(at[1])).split('\n').length : text.trimEnd().split('\n').length;
    return { error: `JSON: ${error.message.replace(/^JSON\.parse: /, '').replace(/ in JSON.*$| at position.*$|, ".*$/s, '')}`, line };
  }
  if (!Array.isArray(script?.steps)) return { error: 'a script needs "steps", a list', line: 1 };
  for (const [i, step] of script.steps.entries()) {
    const why = wrong(step);
    if (why) return { error: `step ${i + 1}: ${why}`, line: stepLines(text)[i] ?? 1 };
  }
  return { script };
}

const json = value => (Array.isArray(value) ? `[${value.map(json).join(', ')}]` : value && typeof value === 'object' ? `{${Object.entries(value).map(([key, one]) => `${JSON.stringify(key)}: ${json(one)}`).join(', ')}}` : JSON.stringify(value));

/** The script as text, one step on a line. */
export function formatScript({ steps, ...rest }) {
  const head = Object.entries(rest).map(([key, value]) => `  ${JSON.stringify(key)}: ${json(value)},\n`).join('');
  return `{\n${head}  "steps": [\n${steps.map(step => `    ${json(step)}`).join(',\n')}\n  ]\n}\n`;
}

// ---------------------------------------------------------------- a run

const KEEP = 500;
/** What is held down now, by the name of its lane. Only what a hand operates. */
function held(states) {
  const all = new Map();
  for (const [part, state] of Object.entries(states)) {
    if (state?.kind === 'button' || state?.kind === 'switch') all.set(part, state.closed === true);
    else if (state?.kind === 'encoder') all.set(part, state.pressed === true);
    else if (state?.kind === 'touchpads') for (const pad of state.pads ?? []) all.set(`${part} ${pad}`, state.touched?.includes(pad) === true);
  }
  return all;
}

/** Remembers since when each button is down. A button that was never used has no lane. */
export function createRecord() {
  let lanes = new Map(), last = 0;
  return {
    clear() { lanes = new Map(); last = 0; },
    see(t, states) {
      if (t < last) this.clear();
      for (const [name, down] of held(states)) {
        const lane = lanes.get(name) ?? lanes.set(name, { down, used: false, spans: down ? [[t, null]] : [] }).get(name);
        if (lane.down === down) continue;
        Object.assign(lane, { down, used: true });
        if (down) lane.spans.push([t, null]); else lane.spans.at(-1)[1] = t;
        if (lane.spans.length > KEEP) lane.spans.shift();
      }
      last = t;
    },
    /** The lanes with what of them lies between two times, as shares of that time. */
    shown(from, to) {
      const share = t => Math.min(1, Math.max(0, (t - from) / (to - from)));
      return [...lanes].filter(([, { used }]) => used).map(([name, { spans }]) => ({
        name, spans: spans.filter(([a, b]) => a < to && (b ?? last) > from).map(([a, b]) => [share(a), share(b ?? last)]),
      }));
    },
  };
}

/** The values of signals as a run gave them: only the changes are kept, and how far the run got. */
export function createTrace(most = 4000) {
  let lanes = new Map(), last = 0;
  return {
    clear() { lanes = new Map(); last = 0; },
    see(t, values) {
      if (t < last) this.clear();
      for (const [name, value] of Object.entries(values)) {
        let points = lanes.get(name);
        if (!points) lanes.set(name, points = []);
        const old = points.at(-1)?.[1];
        if (points.length && (old === value || (typeof old === 'number' && typeof value === 'number' && Math.abs(old - value) <= 0.002 * Math.max(0.05, Math.abs(old))))) continue;
        points.push([t, value]);
        if (points.length > most) points.shift();
      }
      last = t;
    },
    /** How far the run got. Nothing is known after it. */
    now: () => last,
    points: name => lanes.get(name) ?? [],
    at(name, t) {
      if (t > last) return undefined;
      return lanes.get(name)?.findLast(([from]) => from <= t)?.[1];
    },
  };
}

/** A lane as a line that goes up while the button is down. `x` places a share, `top` is up. */
export function stepsPath(spans, x, top, low) {
  let path = `M${x(0)} ${low}`;
  for (const [from, to] of spans) path += `H${x(from).toFixed(1)}V${top}H${x(to).toFixed(1)}V${low}`;
  return `${path}H${x(1)}`;
}

/** Marks of a time axis, at most ten: 0.5 s, 1 s ... */
export function marks(end) {
  const step = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 50, 100, 200, 500, 1000].find(step => end / 1e6 / step <= 10) ?? 5000;
  return Array.from({ length: Math.floor(end / 1e6 / step + 1e-9) + 1 }, (_, i) => Number((i * step).toFixed(3)));
}
