// A circuit that is being drawn: every change can be taken back. No browser objects.
import { PITCH, hole, holes, lookOf, turned } from '../wokwi.js';
import { entryOf, isBreadboard, startOf } from './catalog.js';
import { arrange } from './circuit-text.js';

const HISTORY = 200;
/** Colours for new wires; a supply and ground have their own. */
export const WIRES = ['green', 'gold', 'blue', 'orange', 'purple', 'white', 'gray', 'red', 'black'];
const split = end => { const at = end.indexOf(':'); return [end.slice(0, at), end.slice(at + 1)]; };
const sizeOf = part => lookOf(part.type, part.attrs)?.size ?? [80, 60];
const NAMES = { 'wokwi-led': 'led', 'wokwi-resistor': 'r', 'wokwi-pushbutton': 'btn', 'wokwi-pushbutton-6mm': 'btn' };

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
  /** Puts the pins of a part into the holes below them, if all of them meet one board. */
  function plug(id) {
    const own = part(id), look = own && lookOf(own.type, own.attrs);
    now.wires = now.wires.filter(wire => !plugs(id).includes(wire));
    if (!look || isBreadboard(own.type) || !Object.keys(look.pins).length) return;
    const body = { ...place(own), size: sizeOf(own) };
    for (const board of now.parts.filter(({ type }) => isBreadboard(type))) {
      const base = { ...place(board), size: sizeOf(board) }, free = holeNames(board.type).map(({ name, at }) => ({ name, at: turned(base, at) }));
      const pairs = Object.entries(look.pins).map(([pin, at]) => {
        const [x, y] = turned(body, at), near = free.map(({ name, at }) => [name, at[0] - x, at[1] - y]).sort((a, b) => Math.hypot(a[1], a[2]) - Math.hypot(b[1], b[2]))[0];
        return [pin, ...near];
      });
      if (pairs.some(([, , dx, dy]) => Math.hypot(dx, dy) > PITCH * 0.75) || new Set(pairs.map(pair => pair[1])).size < pairs.length) continue;
      const mean = i => pairs.reduce((sum, pair) => sum + pair[i], 0) / pairs.length;
      own.left += mean(2);
      own.top += mean(3);
      for (const [pin, name] of pairs) now.wires.push({ from: `${id}:${pin}`, to: `${board.id}:${name}`, color: '', path: ['$bb'] });
      return;
    }
  }

  function freeName(type) {
    const stem = NAMES[type] ?? (entryOf(type)?.group === 'Boards' ? 'esp' : (entryOf(type)?.word ?? 'part').toLowerCase().replace(/[^a-z0-9]+/g, '-'));
    if (stem === 'esp' && !part('esp')) return /pico/.test(type) ? 'pico' : 'esp';
    let n = 1;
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
        if (at) { Object.assign(fresh, { left: at.x - w / 2, top: at.y - h / 2 }); plug(id); } else arrange(now.parts, new Set(now.parts.map(part => part.id).filter(other => other !== id)));
        return id;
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
    turn(id) {
      const own = part(id);
      if (!own || (isBreadboard(own.type) && plugs(id).length)) return false;
      return change('', () => { own.rotate = (own.rotate + 90) % 360; if (!isBreadboard(own.type)) plug(id); });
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
      if (!/^[\p{L}\p{N}_-]+$/u.test(name)) return 'Use letters, digits, - and _.';
      if (part(name)) return `There is a part called ${name} already.`;
      change('', () => {
        part(id).id = name;
        const other = end => (split(end)[0] === id ? `${name}:${split(end)[1]}` : end);
        for (const wire of now.wires) Object.assign(wire, { from: other(wire.from), to: other(wire.to) });
      });
      return '';
    },
    /** A wire between two ends. Answers false if there is one, or if both are the same. */
    connect(from, to, color) {
      if (from === to || now.wires.some(wire => (wire.from === from && wire.to === to) || (wire.from === to && wire.to === from))) return false;
      return change('', () => {
        const pins = [from, to].map(end => split(end)[1]), used = now.wires.filter(({ path }) => !path.includes('$bb')).length;
        const own = pins.some(pin => /^(gnd|vss|[tb]n\b)/i.test(pin)) ? 'black' : pins.some(pin => /^(3v3|5v|vcc|vdd|vin|vbus|v\+|[tb]p\b)/i.test(pin)) ? 'red' : WIRES[used % 5];
        now.wires.push({ from, to, color: color ?? own, path: [] });
      });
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
