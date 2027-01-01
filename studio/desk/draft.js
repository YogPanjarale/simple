// A circuit that is being drawn: every change can be taken back. No browser objects.
import { PITCH, hole, holes, lookOf, turned } from '../wokwi.js';
import { entryOf, isBreadboard, startOf } from './catalog.js';
import { arrange } from './circuit-text.js';
import { movesOf } from './lay.js';

const HISTORY = 200;
/** Colours for new wires; a supply and ground have their own. */
export const WIRES = ['green', 'gold', 'blue', 'orange', 'purple', 'white', 'gray', 'red', 'black'];
const split = end => { const at = end.indexOf(':'); return [end.slice(0, at), end.slice(at + 1)]; };
const sizeOf = part => lookOf(part.type, part.attrs)?.size ?? [80, 60];
const NAMES = { 'wokwi-led': 'led', 'wokwi-resistor': 'r', 'simple-capacitor': 'c', 'simple-ne555': 'u', 'simple-diode': 'd', 'simple-npn': 'q', 'simple-pnp': 'q', 'simple-nmos': 'q', 'simple-dip8': 'u', 'simple-cd4017': 'u', 'simple-lm393': 'u', 'wokwi-pushbutton': 'btn', 'wokwi-pushbutton-6mm': 'btn', 'simple-sn65hvd230': 'can', 'simple-mcp2515': 'can' };

/** Where else a part is tried, in holes: a board that is a row off still goes in. */
const BESIDE = [[0, 0], [0, 1], [0, -1], [1, 0], [-1, 0], [0, 2], [0, -2]];

/** The names of the holes of a breadboard, in the order of `holes`. */
const named = new Map();
function holeNames(type) {
  if (!named.has(type)) {
    const list = [], at = new Set(holes(type).filter(Boolean).map(String));
    const columns = lookOf(type).columns;
    for (let c = 1; c <= columns; c++) for (const row of 'abcdefghij') list.push(`${c}${row < 'f' ? 't' : 'b'}.${row}`);
    for (const rail of ['tp', 'tn', 'bp', 'bn']) for (let n = 1; hole(type, `${rail}.${n}`); n++) list.push(`${rail}.${n}`);
    named.set(type, list.map(name => ({ name, at: hole(type, name) })).filter(({ at: spot }) => spot && at.has(String(spot))));
  }
  return named.get(type);
}

export function createDraft(circuit) {
  let now = structuredClone(circuit), past = [], future = [], last = '';
  const part = id => now.parts.find(part => part.id === id);

  /** Makes a change. Changes with the same `what` that follow each other are taken back together. */
  function change(what, act) {
    const before = structuredClone(now), result = act();
    if (result === false) return false;
    if (!what || what !== last) past = [...past.slice(1 - HISTORY), before];
    last = what;
    future = [];
    return result ?? true;
  }
  const step = (from, to) => {
    if (!from.length) return false;
    to.push(now);
    now = from.pop();
    last = '';
    return true;
  };

  /** Every place where a wire can begin or end, as `{ end, at }`. */
  function spots() {
    return now.parts.flatMap(part => {
      if (isBreadboard(part.type)) return holeNames(part.type).map(({ name, at }) => ({ end: `${part.id}:${name}`, at: turned({ ...place(part), size: sizeOf(part) }, at), hole: true }));
      return Object.entries(lookOf(part.type, part.attrs)?.pins ?? {}).map(([pin, at]) => ({ end: `${part.id}:${pin}`, at: turned({ ...place(part), size: sizeOf(part) }, at), hole: false }));
    });
  }
  const place = part => ({ x: part.left, y: part.top, rotate: part.rotate });
  /** The nearest of them within `reach`; the pin of a part counts more than the hole below it. */
  function spotAt({ x, y }, reach, all = spots()) {
    let best = null, least = reach;
    for (const spot of all) {
      const far = Math.hypot(spot.at[0] - x, spot.at[1] - y) + (spot.hole ? 0.5 : 0);
      if (far < least) { best = spot; least = far; }
    }
    return best;
  }

  const plugs = id => now.wires.filter(({ from, to, path }) => path.includes('$bb') && [from, to].some(end => split(end)[0] === id));
  const strip = name => name.split('.')[0];
  /** The holes that pins of other parts are in. */
  const takenBut = id => new Set(now.wires.filter(({ from, to, path }) => path.includes('$bb') && ![from, to].some(end => split(end)[0] === id)).flatMap(({ from, to }) => [from, to]));
  /** The holes for all pins of a part as it lies, or a hole or two beside it: `{ board, pairs, dx, dy }`, or null. */
  function fit(own, beside = BESIDE) {
    const look = lookOf(own.type, own.attrs);
    if (!look || isBreadboard(own.type) || !Object.keys(look.pins).length) return null;
    const body = { ...place(own), size: sizeOf(own) }, pins = Object.entries(look.pins).map(([pin, at]) => [pin, ...turned(body, at)]);
    const taken = takenBut(own.id);
    for (const board of now.parts.filter(({ type }) => isBreadboard(type))) {
      const base = { ...place(board), size: sizeOf(board) }, free = holeNames(board.type).filter(({ name }) => !taken.has(`${board.id}:${name}`)).map(({ name, at }) => ({ name, at: turned(base, at) }));
      for (const [sx, sy] of beside) {
        const pairs = [];
        // Of holes at one distance the first counts, so that all pins of a part between them choose alike.
        for (const [pin, x, y] of pins) {
          let best = null, least = PITCH * 0.75;
          for (const { name, at } of free) {
            const far = Math.hypot(at[0] - x - sx * PITCH, at[1] - y - sy * PITCH);
            if (best ? far < least - 0.01 : far <= least) { least = far; best = [pin, name, at[0] - x, at[1] - y]; }
          }
          if (!best) break;
          pairs.push(best);
        }
        if (pairs.length < pins.length || new Set(pairs.map(pair => pair[1])).size < pairs.length) continue;
        const mean = i => pairs.reduce((sum, pair) => sum + pair[i], 0) / pairs.length;
        return { board, pairs, dx: mean(2), dy: mean(3) };
      }
    }
    return null;
  }
  /** Puts the pins of a part into the holes below them, if all of them meet one board. */
  function plug(id) {
    const own = part(id), old = plugs(id);
    now.wires = now.wires.filter(wire => !old.includes(wire));
    const found = own && fit(own);
    if (!found) return;
    own.left += found.dx;
    own.top += found.dy;
    for (const [pin, name] of found.pairs) now.wires.push({ from: `${id}:${pin}`, to: `${found.board.id}:${name}`, color: '', path: ['$bb'] });
  }
  const quarter = own => { own.rotate = (own.rotate + 90) % 360; };
  /** The nearest place on a breadboard where every pin has a hole on a strip of its own, as `{ left, top, rotate }`. */
  function nearest(own) {
    const pins = Object.values(lookOf(own.type, own.attrs)?.pins ?? {}), tries = [];
    if (!pins.length || isBreadboard(own.type)) return null;
    for (const board of now.parts.filter(({ type }) => isBreadboard(type))) {
      const base = { ...place(board), size: sizeOf(board) };
      for (const more of [0, 90]) {
        const rotate = (own.rotate + more) % 360, [x, y] = turned({ ...place(own), rotate, size: sizeOf(own) }, pins[0]);
        for (const { at } of holeNames(board.type)) {
          const [hx, hy] = turned(base, at);
          // A turn costs a little, so that a part that fits as it lies stays so.
          tries.push({ rotate, left: own.left + hx - x, top: own.top + hy - y, far: Math.hypot(hx - x, hy - y) + (more ? 3 * PITCH : 0) });
        }
      }
    }
    for (const { rotate, left, top } of tries.sort((a, b) => a.far - b.far)) {
      const found = fit({ ...own, rotate, left, top }, [[0, 0]]);
      if (found && new Set(found.pairs.map(([, name]) => strip(name))).size === found.pairs.length) return { rotate, left, top };
    }
    return null;
  }

  function quarterTurn(own, last) {
    const { id } = own;
    quarter(own);
    if (!isBreadboard(own.type)) { if (last) plug(id); return; }
    // What is plugged in turns with the board, around its middle. Wires laid by hand find a new way.
    const [w, h] = sizeOf(own), x = own.left + w / 2, y = own.top + h / 2, carried = new Set([id]);
    for (const end of plugs(id).flatMap(({ from, to }) => [from, to])) carried.add(split(end)[0]);
    for (const other of carried) {
      if (other === id) continue;
      const it = part(other), [wide, high] = sizeOf(it), dx = it.left + wide / 2 - x, dy = it.top + high / 2 - y;
      Object.assign(it, { left: x - dy - wide / 2, top: y + dx - high / 2 });
      quarter(it);
    }
    for (const wire of now.wires) if (!wire.path.includes('$bb') && [wire.from, wire.to].some(end => carried.has(split(end)[0]))) wire.path = [];
  }

  function freeName(type) {
    const stem = NAMES[type] ?? (entryOf(type)?.group === 'Boards' ? 'esp' : (entryOf(type)?.word ?? 'part').toLowerCase().replace(/[^a-z0-9]+/g, '-'));
    if (stem === 'esp' && !part('esp')) return /pico/.test(type) ? 'pico' : 'esp';
    // A second board is esp2.
    let n = stem === 'esp' && part('esp') ? 2 : 1;
    while (part(`${stem}${n}`)) n += 1;
    return `${stem}${n}`;
  }

  return {
    get circuit() { return now; },
    part, spots, spotAt, plugs,
    canUndo: () => past.length > 0,
    canRedo: () => future.length > 0,
    undo: () => step(past, future),
    redo: () => step(future, past),
    /** Another circuit in its place, as from the text. */
    replace(circuit) { return change('text', () => { now = structuredClone(circuit); }); },
    /** Ends a row of changes that belong together. */
    rest() { last = ''; },

    /** A new part with its middle at `at`, or beside the others. Answers its name. */
    add(type, at) {
      return change('', () => {
        const id = freeName(type), fresh = { id, type, left: 0, top: 0, rotate: 0, attrs: startOf(type) }, [w, h] = sizeOf(fresh);
        now.parts.push(fresh);
        if (at) { Object.assign(fresh, { left: at.x - w / 2, top: at.y - h / 2 }); if (!fit(fresh)) { quarter(fresh); if (!fit(fresh)) fresh.rotate = 0; } plug(id); } else arrange(now.parts, new Set(now.parts.map(part => part.id).filter(other => other !== id)));
        return id;
      });
    },
    /** A part under the pointer, at `left` and `top`. With `snap` it jumps into the holes below; answers their places. */
    carry(id, left, top, snap = true) {
      const own = part(id);
      if (!own) return [];
      let at = [];
      change(`move ${id}`, () => {
        const old = plugs(id);
        now.wires = now.wires.filter(wire => !old.includes(wire));
        Object.assign(own, { left, top });
        const found = snap ? fit(own, [[0, 0]]) : null;
        if (!found) return;
        own.left += found.dx;
        own.top += found.dy;
        const body = { ...place(own), size: sizeOf(own) }, { pins } = lookOf(own.type, own.attrs);
        at = found.pairs.map(([pin]) => turned(body, pins[pin]));
      });
      return at;
    },
    /** Puts a part into the nearest free place on a breadboard. */
    plugIn(id) {
      const own = part(id), found = own && nearest(own);
      if (!found) return false;
      return change('', () => { Object.assign(own, found); plug(id); });
    },
    /** The pins of a part that a breadboard joins, as a text such as "A, C", or an empty one. */
    shorted(id) {
      const strips = new Map();
      for (const { from, to } of plugs(id)) {
        const [mine, other] = split(from)[0] === id ? [from, to] : [to, from], key = strip(split(other)[1]);
        strips.set(key, [...strips.get(key) ?? [], split(mine)[1]]);
      }
      return [...strips.values()].find(pins => new Set(pins.map(pin => pin.replace(/\.(\d+|[lr])$/, ''))).size > 1)?.join(', ') ?? '';
    },
    copy(id) {
      const own = part(id);
      if (!own) return false;
      return change('', () => {
        const fresh = { ...structuredClone(own), id: freeName(own.type), left: own.left + 2 * PITCH, top: own.top + 2 * PITCH };
        now.parts.push(fresh);
        return fresh.id;
      });
    },
    move(id, dx, dy, dropped = true) {
      const own = part(id);
      if (!own) return false;
      return change(`move ${id}`, () => {
        own.left += dx;
        own.top += dy;
        if (isBreadboard(own.type)) {
          // What is plugged in goes with it.
          for (const other of new Set(plugs(id).flatMap(({ from, to }) => [from, to]).map(end => split(end)[0]))) if (other !== id) Object.assign(part(other), { left: part(other).left + dx, top: part(other).top + dy });
        } else if (dropped) plug(id);
        else now.wires = now.wires.filter(wire => !plugs(id).includes(wire));
      });
    },
    /** A quarter turn, or three of them for one back. */
    turn(id, times = 1) {
      const own = part(id);
      if (!own) return false;
      return change('', () => { for (let i = 0; i < times; i++) quarterTurn(own, i === times - 1); });
    },
    /** Whether a part that is not plugged in would be after a quarter turn. */
    fitsTurned(id) {
      const own = part(id);
      return Boolean(own) && !isBreadboard(own.type) && !plugs(id).length && fit({ ...own, rotate: (own.rotate + 90) % 360 }) !== null;
    },
    remove(id) {
      if (!part(id)) return false;
      return change('', () => {
        now.parts = now.parts.filter(part => part.id !== id);
        now.wires = now.wires.filter(({ from, to }) => ![from, to].some(end => split(end)[0] === id));
      });
    },
    set(id, key, value) {
      const own = part(id);
      if (!own || String(own.attrs[key] ?? '') === value) return false;
      return change(`set ${id} ${key}`, () => {
        if (value === '') delete own.attrs[key]; else own.attrs[key] = value;
        // Another form of the part may have other pins.
        const pins = lookOf(own.type, own.attrs)?.pins;
        if (pins && !isBreadboard(own.type)) now.wires = now.wires.filter(wire => [wire.from, wire.to].every(end => split(end)[0] !== id || Object.hasOwn(pins, split(end)[1])));
      });
    },
    /** Answers what is wrong with the new name, or an empty text. */
    rename(id, name) {
      if (name === id) return '';
      if (!/^[\p{L}\p{N}_-]+$/u.test(name)) return 'Allowed: letters, digits, - and _.';
      if (part(name)) return `${name} is already in use.`;
      change('', () => {
        part(id).id = name;
        const other = end => (split(end)[0] === id ? `${name}:${split(end)[1]}` : end);
        for (const wire of now.wires) Object.assign(wire, { from: other(wire.from), to: other(wire.to) });
      });
      return '';
    },
    /** A wire between two ends. Answers false if there is one, or if both are the same. */
    connect(from, to, color, points = null) {
      if (from === to || now.wires.some(wire => (wire.from === from && wire.to === to) || (wire.from === to && wire.to === from))) return false;
      return change('', () => {
        const pins = [from, to].map(end => split(end)[1]), used = now.wires.filter(({ path }) => !path.includes('$bb')).length;
        const own = pins.some(pin => /^(gnd|vss|[tb]n\b)/i.test(pin)) ? 'black' : pins.some(pin => /^(3v3|5v|vcc|vdd|vin|vbus|v\+|[tb]p\b)/i.test(pin)) ? 'red' : WIRES[used % 5];
        now.wires.push({ from, to, color: color ?? own, path: points ? movesOf(points) : [] });
      });
    },
    /** Lays a wire along these points. */
    lay(n, points) {
      if (!now.wires[n] || points.length < 2) return false;
      return change(`lay ${n}`, () => { now.wires[n].path = movesOf(points); });
    },
    /** Takes one end of a wire to another pin; the wire finds a new way. */
    rewire(n, which, end) {
      const own = now.wires[n], other = own?.[which === 'from' ? 'to' : 'from'];
      if (!own || own[which] === end || other === end || now.wires.some(wire => [wire.from, wire.to].includes(end) && [wire.from, wire.to].includes(other))) return false;
      return change('', () => { own[which] = end; own.path = []; });
    },
    cut(n) {
      if (!now.wires[n]) return false;
      return change('', () => { now.wires.splice(n, 1); });
    },
    paint(n, color) {
      if (!now.wires[n]) return false;
      return change('', () => { now.wires[n].color = color; });
    },
    name(text) { return change('name', () => { now.name = text; }); },
  };
}
