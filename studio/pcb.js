// Draws a KiCad board from both sides and keeps its parts up to date.
import { litPath } from './wokwi.js';
import { formatMilliamps, ledLight } from './view.js';
import { draw, shades } from './looks.js';
import { centre, extentOf, middle, mover, plan, sheens, strip, stripOf, transformOf, unknown } from './packages.js';

/** Parts of the board, by reference, and where their states are: a module's display is `M1`, its LED `U1.LED`. */
export function statesOf(id, states) {
  return Object.entries(states).filter(([name]) => name === id || name.startsWith(`${id}.`)).map(([name, state]) => ({ name, state }));
}

/** What a hand can do to a part of this kind, or null. */
export function handling(kind) {
  return { button: 'hold', switch: 'flip', pot: 'turn', encoder: 'step' }[kind] ?? null;
}

/** The power input of the settings, for the form; the first one if there are several. */
export function supplyOf(settings) {
  const [first] = settings?.power ?? [];
  return first ? { net: first.net, volts: first.volts } : null;
}

/** New settings with power at this net. Everything else stays. An empty net takes the supply away. */
export function withSupply(settings, net, volts) {
  return { ...settings, power: net ? [{ net, volts, type: 'bench' }] : [] };
}

const side = (pcb, back) => (back ? pcb.back : pcb.front);

/** The lines of the board's edge, joined into closed rings of points. */
export function rings(edges) {
  const open = edges.map(d => [...d.matchAll(/[ML](-?[\d.]+) (-?[\d.]+)/g)].map(m => [Number(m[1]), Number(m[2])])).filter(points => points.length > 1);
  const far = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1]);
  const closed = [];
  while (open.length) {
    const ring = open.shift();
    while (far(ring[0], ring[ring.length - 1]) > 0.05) {
      // The nearest end of another line goes on from here; KiCad leaves no gaps in a closed edge.
      const end = ring[ring.length - 1];
      let best = -1, gap = 0.5, turned = false;
      open.forEach((points, i) => {
        for (const [at, back] of [[points[0], false], [points[points.length - 1], true]]) if (far(end, at) < gap) [best, gap, turned] = [i, far(end, at), back];
      });
      if (best < 0) break;
      const [next] = open.splice(best, 1);
      ring.push(...(turned ? next.reverse() : next).slice(1));
    }
    if (ring.length > 2) closed.push(ring);
  }
  return closed;
}

const inside = ([x, y], ring) => ring.reduce((odd, [x1, y1], i) => {
  const [x2, y2] = ring[(i + 1) % ring.length];
  return (y1 > y) !== (y2 > y) && x < x1 + ((y - y1) / (y2 - y1)) * (x2 - x1) ? !odd : odd;
}, false);
const circle = (x, y, r) => `M${x - r} ${y}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0Z`;

/** The board as one path: its outline, with every cut-out and hole left open (even-odd). */
export function shapeOf(pcb) {
  const [x, y, w, h] = pcb.box;
  let loops = rings(pcb.edges);
  const size = ring => (Math.max(...ring.map(p => p[0])) - Math.min(...ring.map(p => p[0]))) * (Math.max(...ring.map(p => p[1])) - Math.min(...ring.map(p => p[1])));
  loops.sort((a, b) => size(b) - size(a));
  if (!loops.length || size(loops[0]) < 0.5 * w * h) loops = [[[x, y], [x + w, y], [x + w, y + h], [x, y + h]]];
  const cuts = loops.slice(1);
  const holes = pcb.holes.filter(([cx, cy]) => !cuts.some(ring => inside([cx, cy], ring)));
  return loops.map(ring => `M${ring.map(point => point.join(' ')).join('L')}Z`).join('') + holes.map(([cx, cy, d]) => circle(cx, cy, d / 2)).join('');
}

/** One line of writing on the silkscreen. */
function writing(g, [text, x, y, angle, size, h, v], back) {
  let turn = ((angle % 360) + 360) % 360;
  // KiCad never writes upside down.
  if (turn > 90 && turn <= 270) [turn, h, v] = [turn - 180, -h, -v];
  const lines = String(text).split(/\\n|\n/);
  const element = draw('text', { class: 'print', transform: `translate(${x} ${y}) rotate(${-turn})${back ? ' scale(-1 1)' : ''}`, 'text-anchor': ['start', 'middle', 'end'][h + 1] }, g);
  element.style.fontSize = `${(size * 1.25).toFixed(2)}px`;
  lines.forEach((line, i) => draw('tspan', { x: 0, y: (size * (0.95 - 0.55 * (v + 1) + 1.5 * (i - ((lines.length - 1) * (v + 1)) / 2))).toFixed(2) }, element, line));
}

/** What lies flat on the board: lacquer, copper below it, and the silkscreen. */
function lacquer(board, pcb, back) {
  const [x, y, w, h] = pcb.box, copper = side(pcb, back), outline = shapeOf(pcb);
  const cut = draw('clipPath', { id: 'pcb-cut' }, draw('defs', {}, board));
  draw('path', { d: outline, 'clip-rule': 'evenodd' }, cut);
  const base = draw('g', { 'clip-path': 'url(#pcb-cut)' }, board);
  draw('rect', { class: 'mask', x: x - 0.2, y: y - 0.2, width: w + 0.4, height: h + 0.4 }, base);
  draw('path', { class: 'plane', d: copper.fills, 'fill-rule': 'evenodd' }, base);
  for (const [width, d] of Object.entries(copper.lines)) draw('path', { class: 'track', d, 'stroke-width': width }, base);
  draw('path', { class: 'via', d: (pcb.vias ?? []).map(([cx, cy, d]) => circle(cx, cy, d / 2 + 0.05)).join('') }, base);
  if (copper.silk) {
    const silk = draw('g', { class: 'silk' }, base);
    if (copper.silk.fills) draw('path', { class: 'inked', d: copper.silk.fills }, silk);
    for (const [width, d] of Object.entries(copper.silk.lines)) draw('path', { d, 'stroke-width': Math.max(0.1, Number(width)) }, silk);
    for (const text of copper.silk.texts) writing(silk, text, back);
  }
  draw('path', { class: 'rim', d: rings(pcb.edges).map(ring => `M${ring.map(point => point.join(' ')).join('L')}Z`).join('') }, board);
  draw('path', { class: 'drills', d: pcb.holes.map(([cx, cy, d]) => circle(cx, cy, d / 2)).join('') }, board);
  return base;
}

/** Plates of copper that a finger touches, where the program reads them. */
function plates(base, pcb, states, back, updates, act) {
  for (const area of pcb.areas ?? []) {
    const touch = Object.entries(states).find(([, state]) => state.kind === 'touchpads');
    const part = touch && pcb.parts.find(({ id }) => id === touch[0]);
    const pad = part?.pads.find(pad => pad.net === area.net);
    if (!pad || area.back !== back || area.net.endsWith('GND')) continue;
    const shape = draw('path', { class: 'land skin area', d: area.d, 'stroke-width': area.width, 'data-net': area.net }, base);
    draw('title', {}, shape, `touch area, net ${area.net}`);
    // The pin of the connector has the keyboard; this is for the mouse and the finger.
    press(shape, touch[0], (name, action) => act(name, action === 'press' ? 'touch' : 'release', pad.name), false);
    updates.push(now => shape.classList.toggle('down', now[touch[0]]?.touched?.includes(area.net) === true));
  }
}

/**
 * Draws one side into `svg`. `act(name, action, value)` operates a part. Answers `update(states, screens)`.
 */
export function drawPcb(svg, pcb, states, back, act) {
  svg.replaceChildren();
  const strips = pcb.parts.map(part => ({ part, count: lampsOf(part, states).length })).filter(({ part, count }) => count > 1 && !plan(part)?.spots?.[lampsOf(part, states)[0].sub]);
  for (const one of strips) one.place = stripOf(one.part, one.count, pcb);
  const [x, y, w, h] = pcb.box, edge = 2;
  const ends = strips.flatMap(({ place }) => [place.from, place.to]);
  const low = Math.min(x, ...ends.map(p => p[0] - 6)), top = Math.min(y, ...ends.map(p => p[1] - 6));
  const right = Math.max(x + w, ...ends.map(p => p[0] + 6)), bottom = Math.max(y + h, ...ends.map(p => p[1] + 6));
  const left = back ? 2 * x + w - right : low;
  svg.setAttribute('viewBox', `${left - edge} ${top - edge} ${right - low + 2 * edge} ${bottom - top + 2 * edge}`);
  shades(svg);
  sheens(svg);
  // The back is seen from behind.
  const board = draw('g', back ? { transform: `translate(${2 * x + w} 0) scale(-1 1)` } : {}, svg);
  const updates = [];
  plates(lacquer(board, pcb, back), pcb, states, back, updates, act);
  const parts = draw('g', {}, board), over = draw('g', { class: 'strips' }, board), names = { layer: draw('g', {}, board), taken: [] };
  // Low parts first, so that tall ones stand over them.
  const list = pcb.parts.map(part => ({ part, shape: plan(part) ?? unknown(part) })).sort((a, b) => a.shape.high - b.shape.high);
  for (const one of list) one.area = one.shape.ext ? extentOf(one.part, one.shape.ext) : one.part.box;
  for (const { part, shape, area } of list) {
    const pads = part.pads.filter(pad => (back ? pad.back : pad.front));
    if (!pads.length && part.back !== back) continue;
    const group = draw('g', { class: 'item', 'data-part': part.id }, parts);
    const touch = statesOf(part.id, states).find(({ state }) => state.kind === 'touchpads');
    const lands = draw('g', pads.some(pad => pad.hole) ? { 'clip-path': 'url(#pcb-cut)' } : {}, group);
    const skins = [];
    for (const pad of pads) {
      const skin = touch && pad.net !== 'GND';
      const land = draw('path', { class: 'land', d: pad.d, 'stroke-width': pad.width, ...(pad.net ? { 'data-net': pad.net } : {}), ...(pad.filled ? {} : { fill: 'none' }) }, lands);
      draw('title', {}, land, `${part.id} pin ${pad.name}${pad.net ? `, net ${pad.net}` : ''}`);
      if (skin) skins.push([land, pad]);
      // The other side of a part that goes through the board: tin and the tip of the pin.
      else if (pad.hole && part.back !== back) joint(group, pad);
    }
    if (part.back === back) {
      updates.push(body(part, shape, area, group, states, back, act));
      // A name must not lie on a neighbour.
      const others = list.filter(one => one.part !== part && one.part.back === back && one.shape.ext !== null).map(one => one.area);
      label(names, part, shape, area, others, pcb, back, statesOf(part.id, states).some(({ state }) => handling(state.kind) || state.kind === 'led' || state.kind === 'rgb'));
    }
    // Pins that a finger can lie on stay above their connector.
    for (const [land, pad] of skins) {
      group.append(land);
      touchable(land, touch.name, pad, updates, act);
    }
  }
  for (const { part, count, place } of strips) {
    if (part.back !== back) continue;
    const g = draw('g', {}, over);
    draw('title', {}, g, `${part.id} ${part.value}`);
    strip(g, place, count, part).forEach((at, i) => updates.push(lamp(g, lampsOf(part, states)[i].name, at, 2)));
  }
  return (now, screens = []) => updates.forEach(update => update(now, screens));
}

function joint(group, pad) {
  const [x, y] = centre(pad), r = Math.min(1.3, pad.hole * 0.8);
  draw('circle', { class: 'tinned', cx: x, cy: y, r, fill: 'url(#metal)', stroke: '#8c9297', 'stroke-width': 0.1 }, group);
  draw('rect', { class: 'tinned', x: x - r * 0.35, y: y - r * 0.35, width: r * 0.7, height: r * 0.7, rx: r * 0.1, fill: '#eef0f1', stroke: '#8c9297', 'stroke-width': 0.06 }, group);
}

/** A pad that a finger can lie on. */
function touchable(shape, name, pad, updates, act) {
  shape.classList.add('skin');
  shape.setAttribute('tabindex', '0');
  shape.setAttribute('role', 'button');
  shape.setAttribute('aria-label', `touch pad ${pad.net || pad.name}`);
  press(shape, name, (part, action) => act(part, action === 'press' ? 'touch' : 'release', pad.name));
  updates.push(now => shape.classList.toggle('down', now[name]?.touched?.includes(pad.net) === true));
}

/** The lamps of a part, each with its name within the part: '' for the part itself. */
const lampsOf = (part, states) => statesOf(part.id, states).filter(({ state }) => state.kind === 'led' || state.kind === 'rgb')
  .map(({ name, state }) => ({ name, state, sub: name.slice(part.id.length + 1) }));

let glows = 0;
/** The light of an LED over its drawing: the lit lens and a soft glow around it. */
function lamp(g, name, [cx, cy], r) {
  const id = `glow${glows += 1}`, fade = draw('radialGradient', { id }, g);
  const stops = [[0, 0.75], [0.35, 0.5], [0.65, 0.16], [1, 0]].map(([offset, opacity]) => draw('stop', { offset, 'stop-opacity': opacity }, fade));
  const glow = draw('circle', { class: 'shine', cx, cy, r: r * 3.2, fill: `url(#${id})`, opacity: 0 }, g);
  const lens = draw('circle', { class: 'lens', cx, cy, r, opacity: 0 }, g);
  const title = draw('title', {}, lens, name);
  let last = '';
  return now => {
    if (!now[name]) return;
    const { milliamps, level, rgb } = ledLight(now[name]);
    const text = milliamps === null ? name : `${name}: ${formatMilliamps(milliamps)}`;
    const next = `${rgb.join(' ')} ${level.toFixed(2)}`;
    if (title.textContent !== text) title.textContent = text;
    if (next === last) return;
    last = next;
    lens.style.fill = `rgb(${rgb.join(' ')})`;
    for (const stop of stops) stop.style.stopColor = lens.style.fill;
    glow.setAttribute('opacity', level.toFixed(2));
    lens.setAttribute('opacity', level > 0.02 ? (0.45 + 0.5 * level).toFixed(2) : 0);
  };
}

/** The part itself: its drawing with its name, and whatever moves, shines or can be pressed. */
function body(part, shape, area, group, states, back, act) {
  const [x, y, w, h] = part.box, small = Math.min(w, h);
  const mine = statesOf(part.id, states).map(({ name, state }) => ({ name, state, sub: name.slice(part.id.length + 1) }));
  const lamps = lampsOf(part, states);
  const screen = mine.find(({ state }) => state.kind === 'display' || (state.version !== undefined && state.kind !== 'rgb'));
  const main = mine.find(({ state, sub }) => handling(state.kind) && !shape.spots[sub]?.at && (sub === '' || !mine.some(one => one.sub === '' && handling(one.state.kind))));
  const own = mine.find(({ state, sub }) => sub === '' && handling(state.kind));
  group.classList.add('part');
  const [ax, ay, aw, ah] = area;
  const placing = shape.box ? {} : { transform: transformOf(part) };
  const art = draw('g', { class: 'pkg', ...(shape.through ? { 'pointer-events': 'none' } : {}), ...placing }, group);
  if (shape.paint && shape.ext !== null) shape.paint(art);
  if (art.firstChild) draw('title', {}, art, `${part.id} ${part.value}`);
  const updates = [];
  // What moves: the part's own switch or knob, and those of a module where they sit on it.
  const moving = draw('g', { class: 'pkg', ...placing }, group);
  const spots = { ...shape.spots };
  const whole = own ?? (spots['']?.at ? null : main);
  if (whole && !spots['']?.at) spots[''] = whole.state.estop ? { kind: 'mushroom', at: middle(part), r: Math.max(3, small * 0.45) } : defaultSpot(part, handling(whole.state.kind), small);
  for (const [sub, spot] of Object.entries(spots)) {
    if (spot.kind === 'led' || spot.kind === 'screen') continue;
    const one = sub === '' ? whole : mine.find(entry => entry.sub === sub && handling(entry.state.kind));
    // Solder belongs to the bare board and stays when the parts are hidden.
    const holder = draw('g', spot.kind === 'solder' ? placing : {}, spot.kind === 'solder' ? group : moving);
    const follow = mover(holder, spot, part);
    if (!one) {
      follow(false);
      continue;
    }
    if (sub === '') {
      const edge = draw('rect', { class: 'outline', x: ax - 0.3, y: ay - 0.3, width: aw + 0.6, height: ah + 0.6, rx: 0.6 }, group);
      draw('title', {}, edge, `${part.id} ${part.value}`);
      operate(group, one, part, follow, updates, act);
    } else {
      const [cx, cy] = spot.at, control = draw('g', {}, holder);
      draw('circle', { class: 'outline', cx, cy, r: spot.r * 1.5 }, control);
      control.append(...[...holder.childNodes].filter(node => node !== control));
      draw('title', {}, control, one.name);
      operate(control, one, part, follow, updates, act);
    }
  }
  // The lamps of a module stand where they are on it; else in a row.
  const loose = lamps.filter(({ sub }) => !shape.spots[sub]);
  lamps.forEach(({ name, sub }) => {
    const spot = shape.spots[sub];
    if (spot) updates.push(lamp(art, name, spot.at, spot.r));
    else if (loose.length === 1) updates.push(lamp(group, name, [x + w / 2, y + h / 2], Math.max(0.5, Math.min(small / 3, 1.4))));
  });
  if (screen) updates.push(display(group, art, shape.spots[''], screen, part, back));
  return (now, screens) => updates.forEach(update => update(now, screens));
}

/** Where the moving piece of a part without one of its own goes: onto its middle. */
function defaultSpot(part, how, small) {
  const at = middle(part), r = Math.min(2.4, Math.max(1, small * 0.4));
  if (how === 'flip') return /^[^:]*:?PinHeader_1x02/.test(part.footprint) ? { kind: 'shunt', at } : { kind: 'rocker', at, r: Math.min(1.6, r) };
  if (how === 'hold') return { kind: 'tact', at, r };
  return { kind: 'knob', at, r };
}

/** The lit picture of a display, inside its glass. */
function display(group, art, spot, screen, part, back) {
  const glass = spot?.kind === 'screen' ? spot : null;
  const [x, y, w, h] = part.box, cx = x + w / 2, cy = y + h / 2;
  const picture = draw('path', { class: 'lit' }, glass ? art : group);
  let last = '';
  return (now, screens) => {
    const fresh = screens.find(entry => entry.part === screen.name);
    if (!fresh) return;
    let place;
    if (glass) {
      const [gx, gy, gw, gh] = glass.box;
      place = `translate(${gx} ${gy}) rotate(${glass.turn}) scale(${gw / fresh.width} ${gh / fresh.height})`;
    } else {
      const scale = Math.max(w, 12) / fresh.width;
      place = `${back ? `translate(${2 * cx} 0) scale(-1 1) ` : ''}translate(${cx - (scale * fresh.width) / 2} ${cy - (scale * fresh.height) / 2}) scale(${scale})`;
    }
    const d = litPath(fresh.rgb, fresh.width, fresh.height);
    if (place + d === last) return;
    last = place + d;
    picture.setAttribute('transform', place);
    picture.setAttribute('d', d);
  };
}

const meet = ([ax, ay, aw, ah], [bx, by, bw, bh]) => Math.max(0, Math.min(ax + aw, bx + bw) - Math.max(ax, bx)) * Math.max(0, Math.min(ay + ah, by + bh) - Math.max(ay, by));
/** About where a line of silkscreen writing lies. */
function written([text, x, y, angle, size, h]) {
  const long = String(text).length * size * 0.75, tall = size * 1.2;
  return Math.abs(angle % 180) === 90 ? [x - tall / 2, y - (long * (h + 1)) / 2, tall, long] : [x - (long * (h + 1)) / 2, y - tall / 2, long, tall];
}

/** The name of a part, if the silkscreen has none that can be seen: beside the part, where it is free. */
function label(names, part, shape, area, others, pcb, back, live) {
  const [x, y, w, h] = area, ref = part.id.slice(part.id.lastIndexOf('.') + 1);
  const silk = side(pcb, back).silk?.texts ?? [];
  const printed = part.named && silk.find(([text]) => text === ref);
  // A printed name serves unless the part covers much of it.
  const mostly = box => meet(box, area) < 0.3 * box[2] * box[3];
  if (shape.ext === null || (printed && mostly(written(printed)))) return;
  // Names of tiny parts would only cover their neighbours; they show under the pointer.
  if (Math.min(w, h) < 0.9 && !live) return;
  const size = Math.max(0.9, Math.min(1.5, w / (ref.length * 0.62))), long = ref.length * size * 0.65, cx = x + w / 2, cy = y + h / 2;
  // Large modules carry their name on themselves.
  const places = w > 12 && h > 12 ? [[cx, y + Math.min(h * 0.22, 5.4)]]
    : [[cx, y - size * 0.6], [cx, y + h + size * 0.7], [x - long / 2 - 0.4, cy], [x + w + long / 2 + 0.4, cy]];
  const room = ([px, py]) => [px - long / 2, py - size / 2, long, size];
  const taken = place => [...others, ...silk.filter(([text]) => text !== ref).map(written), ...names.taken].reduce((sum, box) => sum + meet(room(place), box), 0);
  const scored = places.map(place => [taken(place), place]);
  const [, [px, py]] = scored.find(([cost]) => cost === 0) ?? scored.reduce((best, one) => (one[0] < best[0] ? one : best));
  names.taken.push(room([px, py]));
  const text = draw('text', { class: 'label', x: px, y: py + size * 0.36, 'text-anchor': 'middle', transform: back ? `translate(${2 * px} 0) scale(-1 1)` : '' }, names.layer, ref);
  text.style.fontSize = `${size}px`;
}

const WORDS = { hold: 'push button', flip: 'switch', turn: 'knob', step: 'encoder' };

function operate(group, { name, state }, part, follow, updates, act) {
  const how = handling(state.kind);
  group.classList.add('control');
  group.setAttribute('tabindex', '0');
  group.setAttribute('aria-label', `${name}, ${part.value || WORDS[how]}`);
  if (how === 'turn' || how === 'step') {
    group.setAttribute('role', 'slider');
    group.setAttribute('aria-valuemin', how === 'turn' ? '0' : '-1000');
    group.setAttribute('aria-valuemax', how === 'turn' ? '100' : '1000');
    let at = state.at ?? 0, last;
    if (how === 'step') press(group, name, act);
    const move = steps => act(name, 'turn', how === 'turn' ? Math.min(1, Math.max(0, at + steps * 0.05)) : steps);
    group.addEventListener('keydown', event => {
      const steps = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 }[event.key];
      if (!steps) return;
      event.preventDefault();
      move(steps);
    });
    // Only the part that was chosen follows the wheel, so that the page still scrolls.
    group.addEventListener('wheel', event => {
      if (document.activeElement !== group) return;
      event.preventDefault();
      move(event.deltaY < 0 ? 1 : -1);
    }, { passive: false });
    group.addEventListener('pointerdown', () => group.focus());
    updates.push(now => {
      at = now[name]?.at ?? at;
      if (at === last) return;
      last = at;
      follow(how === 'turn' ? -135 + 270 * at : at * 18);
      group.setAttribute('aria-valuenow', how === 'turn' ? Math.round(at * 100) : at);
    });
    return;
  }
  group.setAttribute('role', 'button');
  if (how === 'hold') group.classList.add('hold');
  let was;
  updates.push(now => {
    const closed = now[name]?.closed === true;
    if (closed === was) return;
    was = closed;
    group.classList.toggle('down', closed);
    group.setAttribute('aria-pressed', closed);
    follow(closed);
  });
  if (how === 'flip') {
    const flip = () => act(name, group.getAttribute('aria-pressed') === 'true' ? 'release' : 'press');
    group.addEventListener('click', flip);
    group.addEventListener('keydown', event => {
      if (!isKey(event)) return;
      event.preventDefault();
      if (!event.repeat) flip();
    });
    return;
  }
  press(group, name, act);
}

const isKey = event => event.key === ' ' || event.key === 'Enter';

/** Pressed while it is held, with mouse, finger or keyboard. */
function press(group, name, act, focus = true) {
  let held = false;
  const hold = value => {
    if (held === value) return;
    held = value;
    act(name, value ? 'press' : 'release');
  };
  group.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    if (focus) group.focus();
    group.setPointerCapture(event.pointerId);
    hold(true);
  });
  for (const gone of ['pointerup', 'pointercancel', 'lostpointercapture', 'blur']) group.addEventListener(gone, () => hold(false));
  group.addEventListener('keydown', event => {
    if (!isKey(event)) return;
    event.preventDefault();
    if (!event.repeat) hold(true);
  });
  group.addEventListener('keyup', event => { if (isKey(event)) hold(false); });
  group.addEventListener('contextmenu', event => event.preventDefault());
}
