// Button presses over time: those of a run, seen from the states of the parts, and those of a test
// script, which can be moved and written back. Times are whole microseconds. No browser objects.

const TAP = 60_000, LEAST = 10_000;
/** How wide a check is drawn: it ends as soon as it is met, at the latest after "within". */
const CHECK = 200_000;
const UNITS = { s: 1e6, ms: 1e3, us: 1, 'µs': 1 };

/** A time of a script, "200ms" or a number of seconds, in microseconds. */
export function micros(time) {
  if (typeof time === 'number') return Math.round(time * 1e6);
  const [, number, unit] = /^\s*([\d.]+)\s*(s|ms|us|µs)\s*$/.exec(String(time)) ?? [];
  return number && Number.isFinite(Number(number)) ? Math.round(Number(number) * UNITS[unit]) : 0;
}
const written = time => (time % 1e6 === 0 ? `${time / 1e6}s` : time % 1000 ? `${time}us` : `${time / 1000}ms`);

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

/**
 * A script as blocks (a button is down from `from` to `to`; null: it stays down) and points (every
 * other step). `n` keeps the order of what happens at the same time.
 */
export function readScript(script) {
  const blocks = [], points = [];
  let t = 0, n = 0;
  for (const step of script.steps) {
    const entry = Object.entries(step)[0] ?? [], [what, value] = entry;
    n += 1;
    if (what === 'wait') { t += micros(value); continue; }
    if (what === 'tap') {
      for (const part of listed(value)) blocks.push({ part, act: 'press', from: t, to: t + TAP, n, end: n });
      t += TAP;
      continue;
    }
    const found = hands(entry);
    const open = ({ part, value }) => blocks.findLast(block => block.part === part && block.value === value && block.to === null);
    if (found?.every(hand => hand.act !== 'release' || open(hand))) {
      for (const { part, act, value } of found) {
        if (act === 'release') Object.assign(open({ part, value }), { to: t, end: n });
        else blocks.push({ part, act, ...(value !== undefined && { value }), from: t, to: null, n, end: null });
      }
      continue;
    }
    const wide = what === 'expect' ? Math.min(CHECK, micros(value.within ?? 0)) : 0;
    points.push({ t, wide, step, n });
    t += wide;
  }
  return { blocks, points, end: t };
}

/** The steps that do this, with everything else of the script as it was. */
export function writeScript(script, { blocks, points }) {
  const events = [...points.map(({ t, n, step, wide }) => ({ t, n, step, wide }))];
  for (const block of blocks) {
    const { part, act, value, from, to, n, end } = block;
    events.push({ t: from, n, act, part, value, block });
    if (to !== null) events.push({ t: to, n: end, act: 'release', part, value, block });
  }
  events.sort((a, b) => a.t - b.t || a.n - b.n);
  const steps = [], short = ({ value, from, to }) => value === undefined && to !== null && to - from === TAP;
  let now = 0;
  const goto = t => { if (t > now) { steps.push({ wait: written(t - now) }); now = t; } };
  while (events.length) {
    const event = events.shift();
    goto(event.t);
    if (event.step) { steps.push(event.step); now += event.wide; continue; }
    // A short press alone, or several at once, is a tap.
    if (event.act === 'press' && short(event.block)) {
      const { from, to } = event.block, during = events.filter(({ t }) => t <= to), mine = during.filter(({ block }) => block && block.act === 'press' && short(block) && block.from === from);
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
  return { ...script, steps };
}

const same = (a, b) => a.part === b.part && a.value === b.value;
const late = blocks => Math.max(0, ...blocks.flatMap(({ n, end }) => [n, end ?? 0]));
const round = time => Math.round(time / LEAST) * LEAST;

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
  const n = late(model.blocks) + model.points.length + 1;
  return { ...model, blocks: model.blocks.map((one, at) => (at === i ? { ...one, from: start, to: one.to === null ? null : last, n, end: one.to === null ? null : n + 1 } : one)) };
}

/** Moves a check or another step. */
export const movedPoint = (model, i, by) => ({ ...model, points: model.points.map((one, at) => (at === i ? { ...one, t: Math.max(0, round(one.t + by)), n: late(model.blocks) + model.points.length + 1 } : one)) });

export const without = (model, i) => ({ ...model, blocks: model.blocks.filter((_, at) => at !== i) });

/** One more press, half a second after everything else. */
export function added(model, { part, do: act, value }) {
  const from = round(model.end + (model.end ? 500_000 : 100_000)), n = late(model.blocks) + model.points.length + 1;
  return { ...model, blocks: [...model.blocks, { part, act, ...(value !== undefined && { value }), from, to: from + 200_000, n, end: n + 1 }] };
}

export const laneName = ({ part, value }) => (value === undefined ? part : `${part} ${value}`);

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
