// A circuit as text that people and programs can write. See README.md, "A circuit as text".
// Inside the page a circuit is what a diagram is: `{ name, parts, wires, tools }`, as readDiagram gives it.
import { hole, lookOf } from '../wokwi.js';
import { CATALOG, entryOf, isBoard, isBreadboard, startOf, typeOf } from './catalog.js';

export const ENDING = '.simple';
const MONITOR = '$serialMonitor';
export const SECTIONS = ['parts', 'wires', 'tools', 'picture'];
const ID = /^[\p{L}\p{N}_-]+$/u;
export const TOOLS = { scope: null, i2c: ['sda', 'scl'], spi: ['clock', 'out', 'back', 'select', 'mode'], serial: ['line', 'baud'], onewire: ['line'], can: ['line', 'baud'] };

/* Reading */

/** Words of a line; quotes keep spaces together. A `#` between spaces begins a remark. */
function words(line) {
  const found = [];
  for (const [all, quoted, , plain] of line.matchAll(/((?:[^\s"=]+=)?"(\\.|[^"\\])*")|(\S+)/g)) {
    if (all === '#') break;
    if (!quoted) { found.push(plain); continue; }
    const at = quoted.indexOf('"');
    try { found.push(quoted.slice(0, at) + JSON.parse(quoted.slice(at))); } catch { found.push(quoted); }
  }
  return found;
}

/** How many signs have to be changed to make one word of another. */
function distance(a, b) {
  let row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const next = [i];
    for (let j = 1; j <= b.length; j++) next[j] = Math.min(next[j - 1] + 1, row[j] + 1, row[j - 1] + (a[i - 1] === b[j - 1] ? 0 : 1));
    row = next;
  }
  return row[b.length];
}
export function nearest(word, choices) {
  const low = word.toLowerCase();
  const [best] = choices.map(choice => [choice, distance(low, choice.toLowerCase())]).sort((a, b) => a[1] - b[1]);
  return best && best[1] <= Math.max(1, Math.floor(word.length / 3)) ? best[0] : null;
}
const maybe = (word, choices) => { const near = nearest(word, choices); return near ? `Did you mean ${near}?` : ''; };

const split = end => { const at = end.indexOf('.'); return at < 0 ? [end, ''] : [end.slice(0, at), end.slice(at + 1)]; };
const inner = end => split(end).join(':');
const outer = end => end.replace(':', '.');

/** What is wrong with an end such as `led1.A`, or null. Used for drawn and written circuits alike. */
export function wrongEnd(end, parts) {
  const [id, pin] = split(end), part = parts.get(id);
  if (!part) return { text: `Unknown part: ${id}.`, advice: maybe(id, [...parts.keys()]) };
  const look = lookOf(part.type, part.attrs);
  // A part without a drawing: its pins are not known here, the engine says so.
  if (!look) return null;
  if (isBreadboard(part.type)) return hole(part.type, pin) ? null : { text: `${id} has no hole ${pin || '(none)'}.`, advice: 'Hole format: 12t.a, or 12b.f; rail: tp.3.' };
  if (Object.hasOwn(look.pins, pin)) return null;
  const all = Object.keys(look.pins), like = all.filter(name => name.replace(/\.\w+$/, '') === pin);
  if (like.length) return null;
  return { text: pin ? `${id} has no pin ${pin}.` : `Which pin of ${id}?`, advice: maybe(pin || '?', all) || (all.length > 24 ? '' : `It has ${all.join(', ')}.`) };
}
/** `esp.GND` is the first of several pins with that name. */
function exactPin(end, parts) {
  const [id, pin] = split(end), part = parts.get(id), look = part && lookOf(part.type, part.attrs);
  if (!look || isBreadboard(part.type) || Object.hasOwn(look.pins, pin)) return end;
  return `${id}.${Object.keys(look.pins).find(name => name.replace(/\.\w+$/, '') === pin) ?? pin}`;
}

/**
 * Reads a circuit. Answers `{ circuit, problems }`; each problem has the number of its line, what is
 * wrong and what may help. What could be read is there in any case.
 */
export function readCircuit(text) {
  const circuit = { name: '', parts: [], wires: [], tools: [] }, problems = [], parts = new Map(), placed = new Set();
  let section = '';
  const lines = text.replace(/^\uFEFF/, '').split(/\r?\n/).map((line, i) => ({ n: i + 1, all: words(line), raw: line }));
  const wrong = (n, text, advice = '') => problems.push({ line: n, text, advice });
  const later = [];

  for (const { n, all, raw } of lines) {
    if (!all.length || all[0].startsWith('#')) continue;
    if (all[0] === 'circuit' && !section) { circuit.name = raw.trim().slice(7).trim(); continue; }
    if (all.length === 1 && SECTIONS.includes(all[0].replace(/:$/, ''))) { section = all[0].replace(/:$/, ''); continue; }
    if (!section) { wrong(n, `"${all[0]}" is outside a block.`, 'Start with the line "parts".'); section = ''; continue; }
    if (section === 'parts') {
      const [id, word, ...rest] = all;
      if (!ID.test(id)) { wrong(n, `"${id}" is not a valid name.`, 'Allowed: letters, digits, - and _.'); continue; }
      if (parts.has(id)) { wrong(n, `Duplicate name: ${id}.`, 'Names must be unique.'); continue; }
      if (!word) { wrong(n, `${id} has no type.`, `Format: ${id} LED red`); continue; }
      const type = typeOf(word);
      if (!type) wrong(n, `"${word}" is not in the library.`, maybe(word, CATALOG.map(entry => entry.word)));
      const attrs = type ? startOf(type) : {}, main = [];
      for (const piece of rest) {
        const at = piece.search('=');
        if (at > 0) attrs[piece.slice(0, at)] = piece.slice(at + 1); else main.push(piece);
      }
      const setting = entryOf(type)?.settings.find(({ main }) => main);
      if (main.length && setting) attrs[setting.key] = main.filter(piece => !(type === 'wokwi-resistor' && /^(ohms?|Ω)$/i.test(piece))).join(' ');
      else if (main.length && type) wrong(n, `${word} takes no value such as "${main.join(' ')}".`, 'Format: key=value.');
      if (setting?.choose && setting.key !== 'color' && attrs[setting.key] !== '' && !setting.choose.includes(attrs[setting.key])) wrong(n, `${setting.name} of ${id} cannot be "${attrs[setting.key]}".`, `It can be ${setting.choose.join(' or ')}.`);
      const part = { id, type: type ?? word, left: 0, top: 0, rotate: 0, attrs };
      parts.set(id, part);
      circuit.parts.push(part);
    } else later.push({ n, all, section });
  }

  const pairs = [];
  for (const { n, all, section } of later) {
    if (section === 'wires') {
      const [from, sign, to, color = ''] = all;
      if (!to || !['-', '--', 'in'].includes(sign)) { wrong(n, 'Invalid wire.', 'Format: esp.5 - led1.A'); continue; }
      const bad = [from, to].map(end => wrongEnd(end, parts)).filter(Boolean);
      for (const { text, advice } of bad) wrong(n, text, advice);
      if (bad.length) continue;
      const wire = { from: inner(exactPin(from, parts)), to: inner(exactPin(to, parts)), color, path: sign === 'in' ? ['$bb'] : [] };
      if (sign === 'in' && !isBreadboard(parts.get(split(to)[0]).type)) wrong(n, `${split(to)[0]} is not a breadboard.`, 'Write "-" for a wire.');
      circuit.wires.push(wire);
      pairs.push({ names: [from, to], wire });
    } else if (section === 'tools') {
      const [tool, ...rest] = all;
      if (!Object.hasOwn(TOOLS, tool)) { wrong(n, `"${tool}" is not a tool.`, `Available: ${Object.keys(TOOLS).join(', ')}.`); continue; }
      if (tool === 'scope') {
        const pins = rest.filter(end => { const bad = wrongEnd(end, parts); if (bad) wrong(n, bad.text, bad.advice); return !bad; });
        circuit.tools.push({ tool, pins: pins.map(end => inner(exactPin(end, parts))) });
        continue;
      }
      const lines = {};
      for (const piece of rest) {
        const [key, value = ''] = piece.split('=');
        if (!TOOLS[tool].includes(key)) { wrong(n, `${tool} has no "${key}".`, `It has ${TOOLS[tool].join(', ')}.`); continue; }
        if (key === 'mode' || key === 'baud') { lines[key] = Number(value) || 0; continue; }
        const bad = wrongEnd(value, parts);
        if (bad) wrong(n, bad.text, bad.advice); else lines[key] = inner(exactPin(value, parts));
      }
      circuit.tools.push({ tool, lines });
    } else {
      const via = all.indexOf('via');
      if (via === 3) {
        const known = pairs.find(({ names: [a, b], wire }) => !wire.path.length && ((a === all[0] && b === all[2]) || (a === all[2] && b === all[0])));
        // A wire that is gone from the circuit is no mistake: its way is just not needed.
        if (known) known.wire.path = all.slice(4);
        continue;
      }
      const [id, at, x, y, turn, angle] = all, part = parts.get(id);
      if (!part) continue;
      if (at !== 'at' || !Number.isFinite(Number(x)) || !Number.isFinite(Number(y)) || (turn && (turn !== 'turn' || !Number.isFinite(Number(angle))))) { wrong(n, 'Invalid position.', `Format: ${id} at 10 20`); continue; }
      Object.assign(part, { left: Number(x), top: Number(y), rotate: Number(angle) || 0 });
      placed.add(id);
    }
  }
  arrange(circuit.parts, placed);
  return { circuit, problems };
}

/** Places for the parts that have none: boards first, the others in columns at their right. */
export function arrange(parts, placed) {
  const size = part => (lookOf(part.type, part.attrs)?.size ?? [80, 60]);
  const there = parts.filter(part => placed.has(part.id)), loose = parts.filter(part => !placed.has(part.id));
  let x = there.length ? Math.max(...there.map(part => part.left + size(part)[0])) + 60 : 0, y = 0, wide = 0;
  const rank = part => (isBoard(part.type) ? 0 : isBreadboard(part.type) ? 1 : 2);
  let last = -1;
  for (const part of [...loose].sort((a, b) => rank(a) - rank(b))) {
    const [w, h] = size(part), own = rank(part) < 2;
    if (y && (own || rank(part) !== last || y + h > 330)) { x += wide + 60; y = wide = 0; }
    Object.assign(part, { left: Math.round(x), top: Math.round(y) });
    wide = Math.max(wide, w);
    y += h + 34;
    last = rank(part);
  }
}

/* Writing */

const quoted = text => (/^[^\s"#=]+$/.test(text) ? text : JSON.stringify(text));
const tidy = value => String(Math.round(value * 10) / 10);

/** Names that a file can hold, by those of the diagram. */
function names(parts) {
  const given = new Map(), taken = new Set();
  for (const { id } of parts) {
    const plain = id.replace(/[^\p{L}\p{N}_-]/gu, '_') || 'part';
    let name = plain;
    for (let n = 2; taken.has(name); n++) name = `${plain}_${n}`;
    taken.add(name);
    given.set(id, name);
  }
  return given;
}

/** The text of a circuit. Read again it gives the same circuit. */
export function writeCircuit({ name = '', parts, wires, tools = [] }) {
  const given = names(parts), wide = Math.max(0, ...[...given.values()].map(id => id.length));
  const end = pin => { const at = pin.indexOf(':'); return quoted(`${given.get(pin.slice(0, at)) ?? pin.slice(0, at)}.${pin.slice(at + 1)}`); };
  const lines = [`circuit ${name || 'My circuit'}`, 'parts'];
  for (const { id, type, attrs } of parts) {
    const entry = entryOf(type), exact = entry?.type === type, main = exact && entry.settings.find(({ main }) => main), start = exact ? startOf(type) : {};
    const words = [exact ? entry.word : type];
    if (main && (attrs[main.key] ?? '') !== '') words.push(quoted(String(attrs[main.key])) + (type === 'wokwi-resistor' ? ' ohm' : ''));
    for (const [key, value] of Object.entries(attrs)) if (key !== main?.key && String(value) !== String(start[key] ?? '') && value !== '') words.push(`${key}=${quoted(String(value))}`);
    // A setting that is not there differs from one that a new part starts with.
    for (const key in start) if ((attrs[key] ?? '') === '') words.push(`${key}=""`);
    lines.push(`  ${given.get(id).padEnd(wide)}  ${words.join(' ')}`);
  }
  const shown = wires.filter(({ from, to }) => !from.startsWith('$') && !to.startsWith('$'));
  if (shown.length) lines.push('wires');
  for (const { from, to, color, path } of shown) {
    const plugged = path.includes('$bb'), turned = plugged && isBreadboard(parts.find(({ id }) => id === from.split(':')[0])?.type ?? '');
    lines.push(`  ${end(turned ? to : from)} ${plugged ? 'in' : '-'} ${end(turned ? from : to)}${color && !plugged ? ` ${color}` : ''}`);
  }
  if (tools.length) lines.push('tools');
  for (const { tool, pins = [], lines: ends = {} } of tools) {
    lines.push(`  ${[tool, ...pins.map(end), ...Object.entries(ends).filter(([, value]) => value !== '' && value !== undefined).map(([key, value]) => `${key}=${key === 'mode' || key === 'baud' ? value : end(value)}`)].join(' ')}`);
  }
  lines.push('picture');
  for (const { id, left, top, rotate } of parts) lines.push(`  ${given.get(id).padEnd(wide)}  at ${tidy(left)} ${tidy(top)}${rotate ? ` turn ${tidy(rotate)}` : ''}`);
  for (const { from, to, path } of shown) if (path.length && !path.includes('$bb')) lines.push(`  ${end(from)} - ${end(to)} via ${path.join(' ')}`);
  return `${lines.join('\n')}\n`;
}

/* For the engine */

/** The files with a circuit file turned into the diagram it stands for, and what is wrong in it. */
export function asDiagram(files) {
  const file = files.find(({ name }) => name.toLowerCase().endsWith(ENDING));
  if (!file) return { files, circuit: null, problems: [] };
  const { circuit, problems } = readCircuit(new TextDecoder().decode(file.bytes));
  const folder = file.name.slice(0, file.name.lastIndexOf('/') + 1);
  const diagram = { name: `${folder}diagram.json`, bytes: new TextEncoder().encode(JSON.stringify(toDiagram(circuit))) };
  return { files: [diagram, ...files.filter(other => other !== file && !/(^|\/)(diagram\.json|wokwi\.toml)$/.test(other.name))], circuit, problems };
}
export const circuitFile = circuit => ({ name: `${(circuit.name || 'circuit').replace(/[^\p{L}\p{N} _-]/gu, '').trim() || 'circuit'}${ENDING}`, bytes: new TextEncoder().encode(writeCircuit(circuit)) });

/** The pins of a board that its text comes from and goes to. */
const SERIAL = [['TX', 'RX'], ['TX0', 'RX0'], ['GP0', 'GP1']];
/** Boards that name the two by number. */
const NUMBERED = { 'board-arduino-zero': ['1', '0'], 'wokwi-arduino-uno': ['1', '0'], 'wokwi-arduino-nano': ['1', '0'] };

/** The circuit as the diagram that the engine reads. The serial monitor is added if its pins are free. */
export function toDiagram({ parts, wires }) {
  const connections = wires.map(({ from, to, color, path }) => [from, to, color, path]);
  const board = parts.find(part => isBoard(part.type)), pins = board ? lookOf(board.type, board.attrs)?.pins ?? {} : {};
  const pair = NUMBERED[board?.type] ?? SERIAL.find(([tx]) => Object.hasOwn(pins, tx));
  const used = new Set(wires.flatMap(({ from, to }) => [from, to]));
  if (pair && !pair.some(pin => used.has(`${board.id}:${pin}`))) {
    connections.push([`${board.id}:${pair[0]}`, `${MONITOR}:RX`, '', []], [`${board.id}:${pair[1]}`, `${MONITOR}:TX`, '', []]);
  }
  return {
    version: 1, editor: 'simple',
    parts: parts.map(({ id, type, left, top, rotate, attrs }) => ({ type, id, top, left, ...(rotate ? { rotate } : {}), attrs: Object.fromEntries(Object.entries(attrs).filter(([, value]) => value !== '').map(([key, value]) => [key, String(value)])) })),
    connections,
  };
}
