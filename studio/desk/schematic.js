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

const split = end => [end.slice(0, end.indexOf(':')), end.slice(end.indexOf(':') + 1)];
/** Pins that are one inside the part, such as GND.1 and GND.2, or the two legs of one side of a button. */
const plain = pin => pin.replace(/\.(\d+|[lr])$/, '');

/** What to say of a pin or a hole: `{ name, net }`, such as "esp.5 (GPIO5)" and what it is joined to. */
export function pinText(diagram, end) {
  const [id, pin] = split(end), part = diagram.parts.find(part => part.id === id), gpio = part && isBoard(part.type) && /^(GP)?(\d+)$/.exec(pin);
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
    else if (source && /^(3V3|5V|VBUS|VSYS|VIN)$/i.test(pin)) group.supply ||= pin.toUpperCase();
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

/** `{ items, box: { x, y, w, h }, nets }`. Lines, names and signs carry the name of their net. */
export function schematic(diagram) {
  const nets = netsOf(diagram), at = new Map(nets.flatMap(net => net.pins.map(({ id, pin }) => [`${id}:${pin}`, net])));
  const items = [], done = new Set(), places = new Map();
  const shown = diagram.parts.filter(part => !isBreadboard(part.type) && !NOTHING.has(part.type));
  const small = new Map(shown.filter(part => TWO[part.type]).map(part => [part.id, part])), large = shown.filter(part => !small.has(part.id));
  const main = large.find(part => isBoard(part.type)) ?? large[0];
  const isLarge = ({ id }) => !small.has(id);
  const shared = new Set(nets.filter(net => net.kind === 'signal' && net.pins.filter(isLarge).length > 1));

  const line = (net, ...points) => { if (points.some(([x, y]) => x !== points[0][0] || y !== points[0][1])) items.push({ kind: 'wire', net: net.name, points }); };
  const dot = (net, x, y) => items.push({ kind: 'dot', net: net.name, x, y });
  /** One place where a net is drawn; it gets the name if there are more. */
  const place = (net, x, y, way, end) => { if (!places.has(net)) places.set(net, []); places.get(net).push({ x, y, way, end }); };
  const value = part => (part.type === 'wokwi-resistor' ? `${part.attrs.value ?? '1000'} Ω` : part.type === 'simple-capacitor' ? `${part.attrs.value ?? '100n'}F` : part.type === 'simple-diode' ? part.attrs.model ?? '1N4148' : part.type === 'wokwi-led' ? part.attrs.color ?? 'red' : '');
  /** A small part from `(x, y)`, where pin `from` is; `way` is 1 to the right, -1 to the left, 0 down. */
  function two(part, from, x, y, way) {
    const [symbol, a, b] = TWO[part.type], to = from === a ? b : a, far = [x + way * LONG, way ? y : y + LONG];
    done.add(part.id);
    items.push({ kind: 'two', symbol, id: part.id, value: value(part), x, y, turn: way ? (way > 0 ? 0 : 180) : 90, flipped: from !== a, pins: [[`${part.id}:${from}`, x, y], [`${part.id}:${to}`, ...far]] });
    return { to, far };
  }

  const tall = id => (small.get(id).type === 'wokwi-resistor' || small.get(id).type === 'wokwi-buzzer' ? 50 : 60);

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
    const named = net.pins.filter(isLarge).length > 1 || !net.pins.some(isLarge), knee = x + way * (STUB + (named ? net.name.length * WIDE : 0));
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
    const known = Object.keys(lookOf(part.type, part.attrs)?.pins ?? {}).map(plain), used = nets.flatMap(net => net.pins.filter(({ id }) => id === part.id).map(({ pin }) => pin));
    let pins = [...new Set([...known, ...used])];
    const unused = pins.length > ALL ? pins.length - new Set(used).size : 0;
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
    const symbol = THREE[part.type], width = Math.max(symbol ? 110 : 90, 34 + WIDE * (Math.max(0, ...inner.map(pin => pin.length)) + Math.max(0, ...outer.map(pin => pin.length))));
    const legs = [], spot = (pin, on, row) => { const edge = on > 0 ? x + width : x; legs.push({ pin, x: edge, y: row, way: on }); return [edge + on * 10, row]; };
    let left = y + ROW, right = y + ROW;
    const channel = inner.map(pin => { const [px, py] = spot(pin, side, left); left += ROW; return { pin, net: net(pin), x: px, y: py }; });
    for (let i = 0; i < outer.length; i++) {
      const pin = outer[i], bridge = bridges.get(pin), [px, py] = spot(pin, -side, right);
      if (!bridge) { right += chain(net(pin), px, py, -side); continue; }
      const [qx, qy] = spot(bridge.twin, -side, right + LONG), far = px - side * STUB;
      line(net(pin), [px, py], [far, py]);
      line(net(bridge.twin), [qx, qy], [far, qy]);
      two(bridge.part, bridge.from, far, py, 0);
      right += LONG + 2 * ROW;
      i++;
    }
    const least = symbol ? 56 : 0, high = Math.max(left, right, y + 2 * ROW, y + least) - y, h = Math.max(least, Math.max(y, ...legs.map(leg => leg.y)) + ROW - y);
    items.push({ kind: 'block', id: part.id, name: `${entryOf(part.type)?.name ?? part.type}${part.attrs.model ? `, ${part.attrs.model}` : ''}`, x, y, w: width, h, legs, unused, symbol, pins: legs.map(leg => [`${part.id}:${leg.pin}`, leg.x + leg.way * 10, leg.y]) });
    return { channel, width, high };
  }

  let bottom = 0;
  if (main) {
    const others = large.filter(part => part !== main);
    for (const { id, type, attrs } of others) {
      const pins = Object.keys(lookOf(type, attrs)?.pins ?? {}).map(plain), own = [...shared].flatMap(net => net.pins.filter(pin => pin.id === id).map(({ pin }) => [pins.indexOf(pin), net]));
      for (const [, net] of own.sort((a, b) => a[0] - b[0])) if (!order.includes(net)) order.push(net);
    }
    const { channel, width, high } = block(main, 0, 0, 1);
    const lanes = [...shared], from = width + 10 + STUB + 10 * WIDE, right = from + (lanes.length + 2) * 10, ends = [...channel];
    // Half a step lower than the pins of the first part, so that no two lines lie on each other.
    let y = 5;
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
  let y = bottom + 60;
  for (const part of small.values()) {
    if (done.has(part.id)) continue;
    const [, a, b] = TWO[part.type], of = pin => at.get(`${part.id}:${pin}`), start = [a, b].find(pin => of(pin)?.kind === 'signal') ?? a, net = of(start);
    if (net?.kind === 'signal') { y += chain(net, 0, y, 1) + ROW; continue; }
    if (net) { line(net, [0, y], [STUB, y]); items.push({ kind: net.kind, net: net.name, x: 0, y }); } else items.push({ kind: 'open', x: STUB, y });
    const { to, far } = two(part, start, STUB, y, 1);
    y += Math.max(tall(part.id), chain(of(to), ...far, 1)) + ROW;
  }

  for (const [net, all] of places) if (all.length > 1) for (const { x, y, way, end } of all) items.push({ kind: 'name', net: net.name, x, y, way, end });
  const xs = [], ys = [], reach = (x, y) => { xs.push(x); ys.push(y); };
  for (const item of items) {
    for (const [x, y] of item.points ?? (item.pins ?? []).map(([, x, y]) => [x, y])) reach(x, y);
    if (item.kind === 'two' && item.turn === 90) reach(item.x + 24 + WIDE * Math.max(item.id.length, item.value.length), item.y);
    if (item.kind === 'block') { reach(item.x, item.y - 30); reach(item.x + Math.max(item.w, item.name.length * WIDE, item.unused ? 150 : 0), item.y + item.h + 14); }
    else if (item.kind === 'name') { reach(item.x + item.way * (14 + item.net.length * WIDE), item.y); } else if (item.x !== undefined) { reach(item.x - 24, item.y - 24); reach(item.x + 24, item.y + 24); }
  }
  const [x0, y0] = xs.length ? [Math.min(...xs) - 20, Math.min(...ys) - 20] : [0, 0];
  return { items, nets, box: { x: x0, y: y0, w: xs.length ? Math.max(...xs) + 20 - x0 : 100, h: ys.length ? Math.max(...ys) + 20 - y0 : 60 } };
}
