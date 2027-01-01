// A circuit as a schematic: where each symbol, line and name goes. No browser objects.
// The first board stands at the left. What several larger parts share runs in a channel between them, one
// upright line for each net; small parts hang on the pins as chains; the rest stands below. A net that
// is drawn in several places has its name at each of them.
import { hole, lookOf } from '../wokwi.js';
import { entryOf, isBoard, isBreadboard } from './catalog.js';

/** Parts with two pins that have a symbol of their own. */
const TWO = { 'wokwi-resistor': ['resistor', '1', '2'], 'wokwi-led': ['led', 'A', 'C'], 'wokwi-pushbutton': ['button', '1', '2'], 'wokwi-pushbutton-6mm': ['button', '1', '2'], 'wokwi-buzzer': ['buzzer', '1', '2'], 'simple-speaker': ['speaker', '1', '2'], 'simple-capacitor': ['capacitor', '1', '2'], 'simple-diode': ['diode', 'A', 'K'] };
/** Parts with three pins: a box that carries the symbol. */
const THREE = { 'simple-npn': 'npn', 'simple-pnp': 'pnp', 'simple-nmos': 'nmos' };
const NOTHING = new Set(['wokwi-text', 'wokwi-junction', 'wokwi-gnd', 'wokwi-vcc']);
const ROW = 20, LONG = 60, STUB = 20, WIDE = 6.2;
/** With more pins than this, only those in use are drawn. */
const ALL = 16;
/** Boards whose numbers are Arduino's, not the chip's. */
const NUMBERED = new Set(['board-arduino-zero', 'wokwi-arduino-uno', 'wokwi-arduino-nano']);

const split = end => [end.slice(0, end.indexOf(':')), end.slice(end.indexOf(':') + 1)];
/** Pins that are one inside the part, such as GND.1 and GND.2, or the two legs of one side of a button. */
const plain = pin => pin.replace(/\.(\d+|[lr])$/, '');

/** What to say of a pin or a hole: `{ name, net }`, such as "esp.5 (GPIO5)" and what it is joined to. */
export function pinText(diagram, end) {
  const [id, pin] = split(end), part = diagram.parts.find(part => part.id === id), gpio = part && isBoard(part.type) && !NUMBERED.has(part.type) && /^(GP)?(\d+)$/.exec(pin);
  const name = `${id}.${pin}${gpio ? ` (GPIO${gpio[2]})` : ''}`;
  // A wire from a hole to itself changes nothing, and puts its strip among the nets.
  const probe = { id: '\0', type: 'probe' }, nets = netsOf({ ...diagram, parts: [...diagram.parts, probe], wires: [...diagram.wires, { from: '\0:0', to: end, path: [] }] });
  const net = nets.find(({ pins }) => pins.some(({ id }) => id === '\0'));
  const others = (net?.pins ?? []).filter(other => other.id !== '\0' && !(other.id === id && other.pin === plain(pin))).map(other => `${other.id}.${other.pin}`);
  return { name, net: others.length ? `Net: ${others.slice(0, 5).join(', ')}${others.length > 5 ? `, ${others.length - 5} more` : ''}` : 'Not connected' };
}

/** The nets of a diagram: `{ name, kind, pins: [{ id, pin }] }`, kind is ground, supply or signal. */
export function netsOf(diagram) {
  const parts = new Map(diagram.parts.map(part => [part.id, part])), above = new Map();
  const root = key => { while (above.has(key) && above.get(key) !== key) key = above.get(key); return key; };
  const key = end => {
    const [id, pin] = split(end), part = parts.get(id);
    return part && isBreadboard(part.type) ? `${id}:${hole(part.type, pin) ? pin.split('.')[0] : pin}` : `${id}:${plain(pin)}`;
  };
  for (const { from, to } of diagram.wires) {
    // The serial monitor is a window of the page, not a part.
    if (from.startsWith('$') || to.startsWith('$')) continue;
    for (const end of [from, to]) if (!above.has(key(end))) above.set(key(end), key(end));
    above.set(root(key(from)), root(key(to)));
  }
  const groups = new Map();
  for (const end of above.keys()) {
    const [id, pin] = split(end), part = parts.get(id);
    if (!part) continue;
    if (!groups.has(root(end))) groups.set(root(end), { pins: [], ground: false, supply: '' });
    const group = groups.get(root(end)), source = isBoard(part.type);
    if (part.type === 'wokwi-gnd' || (source && /^A?GND$/i.test(pin))) group.ground = true;
    else if (part.type === 'wokwi-vcc') group.supply ||= '5V';
    else if (source && /^(3V3|3\.3V|IOREF|5V|VBUS|VSYS|VIN)$/i.test(pin)) group.supply ||= pin.toUpperCase();
    if (!isBreadboard(part.type) && !NOTHING.has(part.type)) group.pins.push({ id, pin });
  }
  const boards = diagram.parts.filter(part => isBoard(part.type)), used = new Set(), nets = [];
  for (const { pins, ground, supply } of groups.values()) {
    if (!pins.length) continue;
    const onBoard = pins.find(({ id }) => id === boards[0]?.id), first = onBoard ?? pins[0];
    let name = ground ? 'GND' : supply || (onBoard ? (/^\d+$/.test(first.pin) ? `IO${first.pin}` : first.pin) : `${first.id}.${first.pin}`);
    // Two grounds that no wire joins are two nets.
    if (used.has(name)) name = `${name} ${first.id}`;
    for (let n = 2; used.has(name); n++) name = `${name.replace(/ #\d+$/, '')} #${n}`;
    used.add(name);
    nets.push({ name, kind: ground ? 'ground' : supply ? 'supply' : 'signal', pins });
  }
  return nets;
}

const valueOf = part => (part.type === 'wokwi-resistor' ? `${part.attrs.value ?? '1000'} Ω` : part.type === 'simple-capacitor' ? `${part.attrs.value ?? '100n'}F` : part.type === 'simple-diode' ? part.attrs.model ?? '1N4148' : part.type === 'wokwi-led' ? part.attrs.color ?? 'red' : '');

/**
 * What the layout needs of a circuit: its parts with their pins, and its nets. A part with `two`
 * is small and has a symbol of its own; `three` names the symbol in a box.
 */
export function modelOf(diagram) {
  const parts = diagram.parts.filter(part => !isBreadboard(part.type) && !NOTHING.has(part.type)).map(part => {
    const { id, type, attrs = {} } = part, two = TWO[type];
    return {
      id, type, attrs, board: isBoard(type), value: valueOf({ type, attrs }),
      name: `${entryOf(type)?.name ?? type}${attrs.model ? `, ${attrs.model}` : ''}`,
      two: two && { symbol: two[0], a: two[1], b: two[2] }, three: THREE[type],
      pins: Object.keys(lookOf(type, attrs)?.pins ?? {}).map(plain),
    };
  });
  return { parts, nets: netsOf(diagram) };
}

/** `{ items, box: { x, y, w, h }, nets }`. Lines, names and signs carry the name of their net. */
export const schematic = (diagram, options) => layout(modelOf(diagram), options);

/**
 * Lays a model out. With `grid` every end is a multiple of 10, with `all` no unused pin is left out.
 * A model that is `packed` has no lines between its large parts: they stand in columns, with names.
 */
export function layout(model, { grid = false, all = false } = {}) {
  const { nets, packed = false } = model, at = new Map(nets.flatMap(net => net.pins.map(({ id, pin }) => [`${id}:${pin}`, net])));
  const items = [], done = new Set(), places = new Map(), placed = [];
  const up = v => (grid ? Math.ceil(v / 10) * 10 : v);
  const small = new Map(model.parts.filter(part => part.two).map(part => [part.id, part])), large = model.parts.filter(part => !part.two);
  const main = large.find(part => part.board) ?? large[0];
  const isLarge = ({ id }) => !small.has(id);
  // A net with more pins than `lanes` is drawn by name instead of by lines.
  const shared = new Set(packed ? [] : nets.filter(net => net.kind === 'signal' && net.pins.filter(isLarge).length > 1 && net.pins.length <= (model.lanes ?? Infinity)));

  const line = (net, ...points) => { if (points.some(([x, y]) => x !== points[0][0] || y !== points[0][1])) items.push({ kind: 'wire', net: net.name, points }); };
  const dot = (net, x, y) => items.push({ kind: 'dot', net: net.name, x, y });
  /** One place where a net is drawn; it gets the name if there are more. */
  const place = (net, x, y, way, end) => {
    const spot = { net, x, y, way, end };
    if (!places.has(net)) places.set(net, []);
    places.get(net).push(spot);
    placed.push(spot);
  };
  /** A small part from `(x, y)`, where pin `from` is; `way` is 1 to the right, -1 to the left, 0 down. */
  function two(part, from, x, y, way) {
    const { symbol, a, b } = part.two, to = from === a ? b : a, far = [x + way * LONG, way ? y : y + LONG];
    done.add(part.id);
    items.push({ kind: 'two', symbol, id: part.id, value: part.value, x, y, turn: way ? (way > 0 ? 0 : 180) : 90, flipped: from !== a, pins: [[`${part.id}:${from}`, x, y], [`${part.id}:${to}`, ...far]] });
    return { to, far };
  }

  const tall = id => (['resistor', 'buzzer'].includes(small.get(id).two.symbol) ? 50 : 60);

  /** Draws what is on `net` from `(x, y)` on, and answers how high that is. */
  function chain(net, x, y, way) {
    if (!net) { items.push({ kind: 'open', x, y }); return ROW; }
    if (net.kind !== 'signal') {
      line(net, [x, y], [x + way * STUB, y]);
      items.push({ kind: net.kind, net: net.name, x: x + way * STUB, y });
      return 2 * ROW;
    }
    const next = [];
    for (const pin of net.pins) if (small.has(pin.id) && !done.has(pin.id)) { done.add(pin.id); next.push(pin); }
    place(net, x, y, way, !next.length);
    if (!next.length) {
      if (net.pins.length < 2) items.push({ kind: 'open', x, y });
      return ROW;
    }
    const named = net.pins.filter(isLarge).length > 1 || !net.pins.some(isLarge), knee = x + way * up(STUB + (named ? net.name.length * WIDE : 0));
    let high = 0, last = y;
    next.forEach(({ id, pin }, i) => {
      const row = y + high;
      if (!i) line(net, [x, y], [knee, y]);
      else { line(net, [knee, last], [knee, row]); dot(net, knee, last); last = row; }
      const { to, far } = two(small.get(id), pin, knee, row, way);
      high += Math.max(tall(id), chain(at.get(`${id}:${to}`), ...far, way));
    });
    return high;
  }

  // The first part has its pins in the order in which the others need them, so that lines cross less.
  const order = [];
  /** A larger part with the shared nets at `side`, everything else at the other one. */
  function block(part, x, y, side) {
    const known = part.pins, used = nets.flatMap(net => net.pins.filter(({ id }) => id === part.id).map(({ pin }) => pin));
    let pins = [...new Set([...known, ...used])];
    const unused = !all && pins.length > ALL ? pins.length - new Set(used).size : 0;
    if (unused) pins = pins.filter(pin => used.includes(pin));
    const net = pin => at.get(`${part.id}:${pin}`), inner = pins.filter(pin => shared.has(net(pin))).sort((a, b) => order.indexOf(net(a)) - order.indexOf(net(b))), outer = [], bridges = new Map();
    for (const pin of pins.filter(pin => !inner.includes(pin))) {
      if (outer.includes(pin)) continue;
      outer.push(pin);
      // A small part between two pins of this one, and nothing else on them, stands upright beside it.
      const across = other => { const pins = net(other)?.kind === 'signal' && net(other).pins; return pins?.length === 2 ? pins.find(({ id }) => small.has(id)) : null; };
      const here = across(pin), twin = here && pins.find(other => other !== pin && !outer.includes(other) && across(other)?.id === here.id);
      if (twin) { outer.push(twin); bridges.set(pin, { twin, part: small.get(here.id), from: here.pin }); }
    }
    // Without lines to other boxes, the pins of a chip stand at both sides of it.
    const symbol = part.three, label = pin => part.labels?.[pin] || pin;
    let cut = outer.length;
    if (packed && !symbol && outer.length > 6) {
      cut = Math.ceil(outer.length / 2);
      if (bridges.has(outer[cut - 1])) cut++;
    }
    const groups = [[outer.slice(0, cut), -side], [outer.slice(cut), side]], longest = list => Math.max(0, ...list.map(pin => label(pin).length));
    const names = cut < outer.length ? longest(groups[0][0]) + longest(groups[1][0]) : longest(inner) + longest(outer);
    const width = up(Math.max(symbol && symbol !== 'connector' ? 110 : 90, 34 + WIDE * names));
    const legs = [], rows = { [side]: y + ROW, [-side]: y + ROW };
    const spot = (pin, on, row) => {
      const edge = on > 0 ? x + width : x;
      legs.push({ pin, x: edge, y: row, way: on, ...(part.labels ? { label: label(pin), number: label(pin) === pin ? '' : pin } : {}) });
      return [edge + on * 10, row];
    };
    const channel = inner.map(pin => { const [px, py] = spot(pin, side, rows[side]); rows[side] += ROW; return { pin, net: net(pin), x: px, y: py }; });
    for (const [list, way] of groups) {
      let tight = false;
      for (let i = 0; i < list.length; i++) {
        // On a board, the sign of a supply must not reach into the name above it.
        if (part.labels && tight && net(list[i])?.kind === 'supply') rows[way] += ROW / 2;
        tight = net(list[i])?.kind === 'signal';
        const pin = list[i], bridge = bridges.get(pin), [px, py] = spot(pin, way, rows[way]);
        if (!bridge) { rows[way] += chain(net(pin), px, py, way); continue; }
        const [qx, qy] = spot(bridge.twin, way, rows[way] + LONG), far = px + way * STUB;
        line(net(pin), [px, py], [far, py]);
        line(net(bridge.twin), [qx, qy], [far, qy]);
        two(bridge.part, bridge.from, far, py, 0);
        rows[way] += LONG + 2 * ROW;
        i++;
      }
    }
    const least = symbol && symbol !== 'connector' ? up(56) : 0, high = Math.max(rows[1], rows[-1], y + 2 * ROW, y + least) - y, h = Math.max(least, Math.max(y, ...legs.map(leg => leg.y)) + ROW - y);
    items.push({ kind: 'block', id: part.id, name: part.name, x, y, w: width, h, legs, unused, symbol, pins: legs.map(leg => [`${part.id}:${leg.pin}`, leg.x + leg.way * 10, leg.y]) });
    return { channel, width, high };
  }

  /** A small part that hangs on no pin of a larger one, from `y` on; answers where the next may begin. */
  function loose(part, y) {
    const { a, b } = part.two, of = pin => at.get(`${part.id}:${pin}`), start = [a, b].find(pin => of(pin)?.kind === 'signal') ?? a, net = of(start);
    if (net?.kind === 'signal') return y + chain(net, 0, y, 1) + ROW;
    if (net) { line(net, [0, y], [STUB, y]); items.push({ kind: net.kind, net: net.name, x: 0, y }); } else items.push({ kind: 'open', x: STUB, y });
    const { to, far } = two(part, start, STUB, y, 1);
    return y + Math.max(tall(part.id), chain(of(to), ...far, 1)) + ROW;
  }

  /** The rectangle of these items, with room for the names at these places. */
  function extent(some, spots) {
    const xs = [], ys = [], reach = (x, y) => { xs.push(x); ys.push(y); };
    for (const item of some) {
      for (const [x, y] of item.points ?? (item.pins ?? []).map(([, x, y]) => [x, y])) reach(x, y);
      if (item.kind === 'two' && item.turn === 90) reach(item.x + 24 + WIDE * Math.max(item.id.length, item.value.length), item.y);
      if (item.kind === 'block') { reach(item.x, item.y - 30); reach(item.x + Math.max(item.w, item.name.length * WIDE, item.unused ? 150 : 0), item.y + item.h + 14); }
      else if (item.kind === 'name') { reach(item.x + item.way * (14 + item.net.length * WIDE), item.y); } else if (item.x !== undefined) { reach(item.x - 24, item.y - 24); reach(item.x + 24, item.y + 24); }
    }
    for (const { net, x, y, way } of spots) reach(x + way * (14 + net.name.length * WIDE), y - 12);
    return xs.length ? [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)] : null;
  }

  /** Every large part and every loose chain on its own, in columns from the top. */
  function columns() {
    const made = [];
    const cluster = draw => {
      const first = items.length, spot = placed.length;
      draw();
      const some = items.slice(first), spots = placed.slice(spot), box = extent(some, spots);
      if (box) made.push({ some, spots, box, w: up(box[2] - box[0]), h: up(box[3] - box[1]) });
    };
    for (const part of large) cluster(() => block(part, 0, 0, 1));
    for (const part of small.values()) if (!done.has(part.id)) cluster(() => loose(part, 0));
    const area = made.reduce((sum, { w, h }) => sum + (w + 40) * (h + 40), 0);
    const high = Math.max(Math.sqrt(area / 1.6), ...made.map(({ h }) => h));
    let x = 0, y = 0, wide = 0;
    for (const { some, spots, box, w, h } of made) {
      if (y && y + h > high) { x += wide + 40; y = 0; wide = 0; }
      const dx = up(x - box[0]), dy = up(y - box[1]);
      for (const item of some) {
        if (item.x !== undefined) { item.x += dx; item.y += dy; }
        if (item.points) item.points = item.points.map(([px, py]) => [px + dx, py + dy]);
        if (item.pins) item.pins = item.pins.map(([end, px, py]) => [end, px + dx, py + dy]);
        for (const leg of item.legs ?? []) { leg.x += dx; leg.y += dy; }
      }
      for (const spot of spots) { spot.x += dx; spot.y += dy; }
      y += h + 40;
      wide = Math.max(wide, w);
    }
  }

  let bottom = 0;
  if (main && !packed) {
    const others = large.filter(part => part !== main);
    for (const { id, pins } of others) {
      const own = [...shared].flatMap(net => net.pins.filter(pin => pin.id === id).map(({ pin }) => [pins.indexOf(pin), net]));
      for (const [, net] of own.sort((a, b) => a[0] - b[0])) if (!order.includes(net)) order.push(net);
    }
    const { channel, width, high } = block(main, 0, 0, 1);
    const lanes = [...shared], from = up(width + 10 + STUB + 10 * WIDE), right = from + (lanes.length + 2) * 10, ends = [...channel];
    // Half a step lower than the pins of the first part, so that no two lines lie on each other.
    let y = up(5);
    for (const part of others) {
      const made = block(part, right + 10, y, -1);
      ends.push(...made.channel);
      y += Math.ceil(made.high / 10) * 10 + 60;
    }
    bottom = Math.max(high, others.length ? y - 60 : 0);
    // Lines that go down take their places from the right, so that they cross less.
    const on = net => ends.filter(end => end.net === net), top = net => on(net)[0].y, down = net => on(net).at(-1).y >= top(net);
    lanes.sort((a, b) => Number(down(a)) - Number(down(b)) || (down(a) ? top(b) - top(a) : top(a) - top(b)));
    lanes.forEach((net, i) => {
      const x = from + i * 10, all = on(net), rows = all.map(end => end.y), [low, highest] = [Math.min(...rows), Math.max(...rows)];
      for (const end of all) {
        line(net, [end.x, end.y], [x, end.y]);
        if (end.y !== low && end.y !== highest) dot(net, x, end.y);
      }
      line(net, [x, low], [x, highest]);
      // Two pins at one height on both sides of the line.
      for (const row of [low, highest]) if (rows.filter(y => y === row).length > 1 && low !== highest) dot(net, x, row);
      const first = all[0];
      place(net, first.x, first.y, first.x < x ? 1 : -1, false);
    });
  }

  // Small parts that hang on no pin of a larger one, or on a net of the channel.
  if (packed) columns();
  else {
    let y = bottom + 60;
    for (const part of small.values()) if (!done.has(part.id)) y = loose(part, y);
  }

  for (const [net, all] of places) if (all.length > 1) for (const { x, y, way, end } of all) items.push({ kind: 'name', net: net.name, x, y, way, end });
  const [x0, y0, x1, y1] = extent(items, []) ?? [20, 20, 80, 40];
  return { items, nets, box: { x: x0 - 20, y: y0 - 20, w: x1 - x0 + 40, h: y1 - y0 + 40 } };
}
