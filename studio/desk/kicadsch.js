// A drawn circuit as a KiCad schematic (the format of KiCad 8). No browser objects.
// Symbols are our own and stand in the file; places and lines are those of `schematic.js`, at 10 to 1.27 mm.
// Breadboards are left out, what they join is one net. The same circuit gives the same text.
import { lookOf } from '../wokwi.js';
import { entryOf } from './catalog.js';
import { layout, modelOf } from './schematic.js';

const MM = 0.127, MARGIN = 25.4, FONT = 1.27;

const FOOTPRINTS = {
  'wokwi-resistor': 'Resistor_THT:R_Axial_DIN0207_L6.3mm_D2.5mm_P10.16mm_Horizontal',
  'wokwi-led': 'LED_THT:LED_D5.0mm',
  'simple-capacitor': 'Capacitor_THT:C_Disc_D5.0mm_W2.5mm_P5.00mm',
  'simple-ne555': 'Package_DIP:DIP-8_W7.62mm',
  'simple-lm393': 'Package_DIP:DIP-8_W7.62mm',
  'simple-dip8': 'Package_DIP:DIP-8_W7.62mm',
  'simple-cd4017': 'Package_DIP:DIP-16_W7.62mm',
  'wokwi-74hc595': 'Package_DIP:DIP-16_W7.62mm',
};
const DIODES = [[/^1N4148$/i, 'Diode_THT:D_DO-35_SOD27_P7.62mm_Horizontal'], [/^1N400[1-7]$/i, 'Diode_THT:D_DO-41_SOD81_P10.16mm_Horizontal']];
const DIP = new Set(['simple-ne555', 'simple-lm393', 'simple-dip8', 'simple-cd4017', 'wokwi-74hc595']);
/** The cathode of a diode is its pin 1 in KiCad. */
const NUMBERS = { A: '2', C: '1', K: '1' };

/** The small parts, lying from 0 to 60 with the first pin at the left: their lines, and how long the two pins are. */
const TWO = {
  resistor: { name: 'R', lead: 12, lines: [[[12, 0], [15, -6], [21, 6], [27, -6], [33, 6], [39, -6], [45, 6], [48, 0]]] },
  capacitor: { name: 'C', lead: 26, lines: [[[26, -10], [26, 10]], [[34, -10], [34, 10]]] },
  diode: { name: 'D', lead: 22, lines: [[[22, -9], [22, 9], [38, 0], [22, -9]], [[38, -9], [38, 9]]] },
  led: { name: 'LED', lead: 22, lines: [[[22, -9], [22, 9], [38, 0], [22, -9]], [[38, -9], [38, 9]], [[30, -12], [36, -19]], [[33, -19], [36, -19], [36, -16]], [[37, -10], [43, -17]], [[40, -17], [43, -17], [43, -14]]] },
  button: { name: 'SW', lead: 18, lines: [[[18, -9], [42, -9]], [[30, -9], [30, -16]], [[24, -16], [36, -16]], [[18, 0], [21, 0]], [[39, 0], [42, 0]]] },
  buzzer: { name: 'BZ', lead: 20, lines: [[[20, 8], [20, -2], [24, -8], [30, -10], [36, -8], [40, -2], [40, 8], [20, 8]]] },
  speaker: { name: 'LS', lead: 22, lines: [[[22, -6], [38, -6], [38, 6], [22, 6], [22, -6], [15, -15], [45, -15], [38, -6]]] },
};
/** Transistors, around their own middle. */
const BIPOLAR = [[[-18, 0], [-6, 0]], [[-6, -11], [-6, 11]], [[-6, -4], [10, -15], [10, -20]], [[-6, 4], [10, 15], [10, 20]]];
const MOS = [[[-18, 8], [-8, 8]], [[-8, -10], [-8, 10]], [[-3, -13], [-3, -7]], [[-3, -3], [-3, 3]], [[-3, 7], [-3, 13]], [[-3, -10], [10, -10], [10, -20]], [[-3, 10], [10, 10], [10, 20]], [[-3, 0], [10, 0], [10, 10]]];
const THREE = {
  npn: [...BIPOLAR, [[9, 14], [1, 12], [5, 7], [9, 14]]],
  pnp: [...BIPOLAR, [[-5, 5], [3, 7], [-1, 12], [-5, 5]]],
  nmos: [...MOS, [[-2, 0], [5, -3.5], [5, 3.5], [-2, 0]]],
};
/** Signs at the pin: ground hangs below, a supply stands above. */
const SIGNS = {
  ground: [[[0, 0], [0, 7]], [[-9, 7], [9, 7]], [[-6, 11], [6, 11]], [[-2, 14], [2, 14]]],
  supply: [[[0, 0], [0, -7]], [[-8, -7], [8, -7]]],
  flag: [[[0, 0], [12, 0], [16, -4], [20, 0], [16, 4], [12, 0]]],
};

const num = value => String(Math.round(value * 10000) / 10000);
const quote = text => `"${String(text).replaceAll('\\', '\\\\').replaceAll('"', '\\"').replaceAll('\n', '\\n')}"`;
const word = text => String(text).replace(/[^A-Za-z0-9_+-]+/g, '_');

/** 128 bits out of a text, written as a UUID. */
function uuid(text) {
  let hex = '';
  for (let part = 0; part < 4; part++) {
    let hash = (0x811c9dc5 ^ Math.imul(part + 1, 0x9e3779b9)) >>> 0;
    for (let i = 0; i < text.length; i++) hash = Math.imul(hash ^ text.charCodeAt(i), 0x01000193) >>> 0;
    hash = Math.imul(hash ^ (hash >>> 16), 0x85ebca6b) >>> 0;
    hex += ((hash ^ (hash >>> 13)) >>> 0).toString(16).padStart(8, '0');
  }
  return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-4${hex.slice(13, 16)}-8${hex.slice(17, 20)}-${hex.slice(20)}`;
}

const font = (more = '') => `(effects (font (size ${FONT} ${FONT}))${more})`;
const property = (key, value, x, y, hidden, angle = 0, more = '') => `(property ${quote(key)} ${quote(value)} (at ${num(x)} ${num(y)} ${angle}) ${font(`${more}${hidden ? ' (hide yes)' : ''}`)})`;
/** A line of points of the layout, with `y` upwards as symbols have it. */
const poly = points => `(polyline (pts ${points.map(([x, y]) => `(xy ${num(x * MM)} ${num(-y * MM)})`).join(' ')}) (stroke (width 0.2)) (fill (type none)))`;
const pin = (type, x, y, angle, length, name, number) => `(pin ${type} line (at ${num(x)} ${num(y)} ${angle}) (length ${num(length)}) (name ${quote(name)} ${font()}) (number ${quote(number)} ${font()}))`;

/** A reference as KiCad takes it: it ends in a number, and no other has it. */
function references(ids) {
  const used = new Set(), out = new Map();
  const free = ref => !used.has(ref.toUpperCase());
  const keeps = ids.filter(id => /^[^\d#].*\d$/.test(id));
  for (const id of [...keeps, ...ids.filter(id => !keeps.includes(id))]) {
    let ref = keeps.includes(id) ? id : null;
    for (let n = 1; !ref || !free(ref); n++) ref = `${id.replace(/\d+$/, '').replace(/^#/, '') || 'U'}${n}`;
    used.add(ref.toUpperCase());
    out.set(id, ref);
  }
  return out;
}

/** The numbers of the pins of a part, by the names in the circuit. */
function numbersOf(part) {
  if (part.two) return Object.fromEntries([part.two.a, part.two.b].map(name => [name, NUMBERS[name] ?? name]));
  if (!DIP.has(part.type)) return {};
  const names = Object.keys(lookOf(part.type, part.attrs).pins), half = names.length / 2;
  // The lower row from the left, then the upper row, which is counted from the right.
  return Object.fromEntries(names.map((name, i) => [name, String(i < half ? i + 1 : names.length - (i - half))]));
}

function valueOf(part) {
  const { type, attrs } = part;
  if (type === 'wokwi-resistor') return String(attrs.value ?? '1000');
  if (type === 'simple-capacitor') return String(attrs.value ?? '100n');
  return String(attrs.model || (type === 'wokwi-led' ? attrs.color ?? 'red' : entryOf(type)?.word ?? type));
}
const footprintOf = part => (part.type === 'simple-diode' ? DIODES.find(([model]) => model.test(part.attrs.model ?? '1N4148'))?.[1] : FOOTPRINTS[part.type]) ?? '';

/**
 * `{ text, pins }` for a circuit `{ parts, wires }`. `pins` says for each pin of the circuit, as
 * `id:pin`, which reference and number it has in the file.
 */
export function kicadSchematic(diagram, { name = 'circuit' } = {}) {
  const model = modelOf(diagram), { items, box } = layout(model, { grid: true, all: true });
  const parts = new Map(model.parts.map(part => [part.id, part])), refs = references(model.parts.map(part => part.id));
  const numbers = new Map(model.parts.map(part => [part.id, numbersOf(part)])), pins = new Map();
  const seed = JSON.stringify([name, diagram.parts.map(({ id, type, attrs }) => [id, type, attrs]), diagram.wires.map(({ from, to }) => [from, to])]);
  const root = uuid(seed);
  let made = 0;
  const id = () => uuid(`${seed}#${made++}`);

  // The sheet is large enough for all of it, and the drawing starts on the grid.
  const grid = value => Math.ceil(value / (10 * MM) - 1e-9) * 10 * MM;
  const ox = grid(MARGIN - box.x * MM), oy = grid(MARGIN - box.y * MM);
  const X = x => x * MM + ox, Y = y => y * MM + oy, at = (x, y) => `${num(X(x))} ${num(Y(y))}`;
  const wide = box.w * MM + 2 * MARGIN, high = box.h * MM + 2 * MARGIN;
  const paper = [['A4', 297, 210], ['A3', 420, 297], ['A2', 594, 420], ['A1', 841, 594], ['A0', 1189, 841]].find(([, w, h]) => wide <= w && high <= h);

  const symbols = new Map(), drawn = [];
  const symbol = (key, make) => { if (!symbols.has(key)) symbols.set(key, make()); return `simple:${key}`; };
  const instance = (lib, ref, [x, y, angle], fields, { bom = true, numbered = ['1'], mirrored = false } = {}) => drawn.push(
    `(symbol (lib_id ${quote(lib)}) (at ${num(x)} ${num(y)} ${angle})${mirrored ? ' (mirror x)' : ''} (unit 1) (exclude_from_sim no) (in_bom ${bom ? 'yes' : 'no'}) (on_board ${bom ? 'yes' : 'no'}) (dnp no) (uuid ${quote(id())})\n    ${fields.join('\n    ')}\n    ${numbered.map(n => `(pin ${quote(n)} (uuid ${quote(id())}))`).join(' ')}\n    (instances (project ${quote(name)} (path ${quote(`/${root}`)} (reference ${quote(ref)}) (unit 1)))))`,
  );

  function two(item) {
    const part = parts.get(item.id), shape = TWO[item.symbol], ref = refs.get(item.id), number = numbers.get(item.id), { a, b } = part.two;
    const key = symbol(shape.name, () => `(symbol "simple:${shape.name}" (pin_numbers hide) (pin_names (offset 0) hide) (exclude_from_sim no) (in_bom yes) (on_board yes)
      ${property('Reference', shape.name, 0, 2.54)} ${property('Value', shape.name, 0, -2.54)} ${property('Footprint', '', 0, 0, true)}
      (symbol "${shape.name}_0_1" ${shape.lines.map(poly).join(' ')})
      (symbol "${shape.name}_1_1" ${pin('passive', 0, 0, 0, shape.lead * MM, '~', number[a])} ${pin('passive', 60 * MM, 0, 180, shape.lead * MM, '~', number[b])}))`);
    // Where the first pin of the symbol goes: at the other end if the part is the other way round.
    const [, first, second] = [null, ...item.pins], start = item.flipped ? second : first;
    const angle = ((item.turn === 90 ? 270 : item.turn) + (item.flipped ? 180 : 0)) % 360;
    const upright = item.turn === 90, [mx, my] = upright ? [item.x + 26, item.y + 26] : [item.x + (item.turn ? -30 : 30), item.y];
    const above = ['led', 'button', 'speaker'].includes(item.symbol) ? 24 : 14, turned = angle % 180 ? 90 : 0;
    instance(key, ref, [X(start[1]), Y(start[2]), angle], [
      property('Reference', ref, X(mx), Y(upright ? my : my - above), false, turned, upright ? ' (justify left)' : ''),
      property('Value', valueOf(part), X(mx), Y(my + 14), false, turned, upright ? ' (justify left)' : ''),
      property('Footprint', footprintOf(part), X(item.x), Y(item.y), true),
    // Turned round, arrows and caps would hang below the line: mirrored they stay above.
    ], { numbered: [number[a], number[b]], mirrored: angle === 180 });
    for (const name of [a, b]) pins.set(`${item.id}:${name}`, [ref, number[name]]);
  }

  function block(item) {
    const part = parts.get(item.id), ref = refs.get(item.id), number = numbers.get(item.id), own = word(ref), numbered = [];
    const legs = item.legs.map(leg => {
      const n = number[leg.pin] ?? leg.pin;
      numbered.push(n);
      pins.set(`${item.id}:${leg.pin}`, [ref, n]);
      return pin('passive', (leg.x + leg.way * 10 - item.x) * MM, -(leg.y - item.y) * MM, leg.way > 0 ? 180 : 0, 10 * MM, leg.pin, n);
    });
    // Where the number of a pin is its name, one of them is enough.
    const key = symbol(own, () => `(symbol "simple:${own}" ${DIP.has(part.type) ? '' : '(pin_numbers hide) '}(exclude_from_sim no) (in_bom yes) (on_board yes)
      ${property('Reference', ref, 0, 3.81)} ${property('Value', valueOf(part), 0, 1.27)} ${property('Footprint', '', 0, 0, true)}
      (symbol "${own}_0_1" (rectangle (start 0 0) (end ${num(item.w * MM)} ${num(-item.h * MM)}) (stroke (width 0.2)) (fill (type background))) ${(THREE[item.symbol] ?? []).map(line => poly(line.map(([x, y]) => [x + item.w / 2, y + item.h / 2]))).join(' ')})
      (symbol "${own}_1_1" ${legs.join(' ')}))`);
    instance(key, ref, [X(item.x), Y(item.y), 0], [
      property('Reference', ref, X(item.x), Y(item.y - 24), false, 0, ' (justify left)'),
      property('Value', valueOf(part), X(item.x), Y(item.y - 8), false, 0, ' (justify left)'),
      property('Footprint', footprintOf(part), X(item.x), Y(item.y), true),
    ], { numbered });
  }

  const flagged = new Set();
  let signs = 0, flags = 0;
  function sign(item) {
    const { kind, net, x, y } = item, own = `PWR_${word(net)}`, ref = `#PWR${++signs}`;
    const key = symbol(own, () => `(symbol "simple:${own}" (power) (pin_numbers hide) (pin_names (offset 0) hide) (exclude_from_sim no) (in_bom yes) (on_board yes)
      ${property('Reference', '#PWR', 0, 0, true)} ${property('Value', net, 0, kind === 'ground' ? -2.54 : 2.54)}
      (symbol "${own}_0_1" ${SIGNS[kind].map(poly).join(' ')})
      (symbol "${own}_1_1" ${pin('power_in', 0, 0, kind === 'ground' ? 270 : 90, 0, net, '1')}))`);
    instance(key, ref, [X(x), Y(y), 0], [property('Reference', ref, X(x), Y(y), true), property('Value', net, X(x), Y(kind === 'ground' ? y + 23 : y - 16))]);
    // KiCad wants to know that something feeds each supply: one flag says so.
    if (flagged.has(net)) return;
    flagged.add(net);
    const flag = symbol('PWR_FLAG', () => `(symbol "simple:PWR_FLAG" (pin_numbers hide) (pin_names (offset 0) hide) (exclude_from_sim no) (in_bom no) (on_board no)
      ${property('Reference', '#FLG', 0, 0, true)} ${property('Value', 'PWR_FLAG', 0, 0, true)}
      (symbol "PWR_FLAG_0_1" ${SIGNS.flag.map(poly).join(' ')})
      (symbol "PWR_FLAG_1_1" ${pin('power_out', 0, 0, 0, 0, 'pwr', '1')}))`);
    const mark = `#FLG${++flags}`;
    instance(flag, mark, [X(x), Y(y), 0], [property('Reference', mark, X(x), Y(y), true), property('Value', 'PWR_FLAG', X(x), Y(y), true)], { bom: false });
  }

  const lines = [], ends = [];
  for (const item of items) {
    if (item.kind === 'two') two(item);
    else if (item.kind === 'block') block(item);
    else if (item.kind === 'ground' || item.kind === 'supply') sign(item);
    else if (item.kind === 'open') drawn.push(`(no_connect (at ${at(item.x, item.y)}) (uuid ${quote(id())}))`);
    else if (item.kind === 'name') drawn.push(`(label ${quote(item.net.replaceAll('/', '{slash}'))} (at ${at(item.x, item.y)} ${item.way > 0 ? 0 : 180}) ${font(` (justify ${item.way > 0 ? 'left' : 'right'} bottom)`)} (uuid ${quote(id())}))`);
    else if (item.kind === 'wire') for (let i = 1; i < item.points.length; i++) lines.push([item.points[i - 1], item.points[i]]);
  }
  for (const item of items) for (const [, x, y] of item.pins ?? []) ends.push([x, y]);
  const within = ([x, y], [[ax, ay], [bx, by]]) => (ax === bx ? x === ax && y > Math.min(ay, by) && y < Math.max(ay, by) : y === ay && x > Math.min(ax, bx) && x < Math.max(ax, bx));
  // The page may draw a short end that leads nowhere; KiCad calls that an error, so it goes.
  const signed = new Set(items.filter(({ kind }) => ['ground', 'supply', 'name'].includes(kind)).map(({ x, y }) => String([x, y])));
  const held = new Set([...ends.map(String), ...signed]);
  const free = (point, own) => !held.has(String(point)) && !lines.some(other => other !== own && (within(point, other) || other.some(end => String(end) === String(point))));
  for (let i = 0; i < lines.length; i++) {
    if (!free(lines[i][0], lines[i]) && !free(lines[i][1], lines[i])) continue;
    lines.splice(i, 1);
    i = -1;
  }
  // A pin that is left alone gets the cross of KiCad.
  const open = new Set(items.filter(({ kind }) => kind === 'open').map(({ x, y }) => String([x, y])));
  for (const point of ends) {
    const key = String(point);
    if (signed.has(key) || open.has(key) || ends.filter(other => String(other) === key).length > 1 || lines.some(line => within(point, line) || line.some(end => String(end) === key))) continue;
    drawn.push(`(no_connect (at ${at(...point)}) (uuid ${quote(id())}))`);
  }
  for (const [a, b] of lines) drawn.push(`(wire (pts (xy ${at(...a)}) (xy ${at(...b)})) (stroke (width 0) (type default)) (uuid ${quote(id())}))`);
  // A junction where three meet, or where a line or a pin ends in the middle of a line.
  const met = new Map();
  for (const point of [...lines.flat(), ...ends]) met.set(String(point), { point, count: (met.get(String(point))?.count ?? 0) + 1 });
  for (const { point: [x, y], count } of met.values()) {
    const through = lines.filter(line => within([x, y], line)).length;
    if (count + 2 * through >= 3) drawn.push(`(junction (at ${at(x, y)}) (diameter 0) (color 0 0 0 0) (uuid ${quote(id())}))`);
  }

  const text = `(kicad_sch (version 20231120) (generator "simple") (generator_version "1.0")
  (uuid ${quote(root)})
  (paper ${paper ? quote(paper[0]) : `"User" ${num(Math.ceil(wide))} ${num(Math.ceil(high))}`})
  (title_block (title ${quote(name)}))
  (lib_symbols
  ${[...symbols.values()].join('\n  ')}
  )
  ${drawn.join('\n  ')}
  (sheet_instances (path "/" (page "1")))
)
`;
  return { text, pins };
}

/** The name of the file for a circuit of this name. */
export const fileName = name => `${String(name ?? '').replace(/[^\p{L}\p{N} _-]/gu, '').trim() || 'circuit'}.kicad_sch`;
