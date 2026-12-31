// The supplies as things beside the circuit: an adapter, a bench supply or a battery, each with the
// cable that goes to the board. Of USB there is only a short cable, with the plug for the other side. A click on the device opens its settings, one on
// the plug or on the key of the bench supply plugs it in or pulls it out. A speaker
// on a connector stands beside the board as well, on two jumper wires.
import { SHAPES, draw } from '../looks.js';
import { display } from './power.js';

const MM = 96 / 25.4;
/** Width and height, and where the cables leave: at the side that looks to the circuit. */
export const DEVICES = {
  laptop: { cord: true, name: 'Laptop, USB port' },
  usb: { cord: true, name: 'USB supply' },
  adapter: { size: [92, 60], out: [25, 35], name: 'Power adapter' },
  bench: { size: [158, 98], out: [70, 86], name: 'Bench supply' },
  battery: { size: [118, 44], out: [16, 28], name: 'Battery' },
  speaker: { size: [120, 132], below: [55.2, 64.8], name: 'Speaker' },
};
/** A USB cable from its mouth in the socket to the end of the other plug, and half its width. */
const GAP = 34, LONG = 30, CORD = [146, 20];

const toward = ([x, y], box) => {
  const ways = [[x - box.x, [-1, 0]], [box.x + box.w - x, [1, 0]], [y - box.y, [0, -1]], [box.y + box.h - y, [0, 1]]];
  return ways.reduce((best, one) => (one[0] < best[0] ? one : best))[1];
};
/** Two leads leave side by side: across the line between their pins, over the nearer edge. */
export function leaving(ends, box) {
  const [[ax, ay], [bx, by]] = [ends[0].at, ends.at(-1).at], middle = [(ax + bx) / 2, (ay + by) / 2];
  if (ends.length < 2 || (ax === bx && ay === by)) return toward(middle, box);
  const flat = Math.abs(ax - bx) > Math.abs(ay - by);
  return flat ? [0, middle[1] - box.y < box.y + box.h - middle[1] ? -1 : 1] : [middle[0] - box.x < box.x + box.w - middle[0] ? -1 : 1, 0];
}
const bend = (a, b, c, d, t) => (1 - t) ** 3 * a + 3 * (1 - t) ** 2 * t * b + 3 * (1 - t) * t * t * c + t ** 3 * d;

/** The line of a cable from the plug, which points along `way`, to the device on `side` (-1 left, 1 right). */
export function cableOf([x, y], [dx, dy], [ex, ey], side, unit) {
  const far = Math.abs(ex - x), out = Math.min(90 * unit, Math.max(30 * unit, far * 0.35)), back = Math.max(24 * unit, far * 0.4);
  return [[x, y], [x + dx * out, y + dy * out], [ex - side * back, ey], [ex, ey]];
}
const lineOf = ([a, b, c, d]) => `M${a.join(' ')}C${b.join(' ')} ${c.join(' ')} ${d.join(' ')}`;

/**
 * Where everything goes. `box` is the drawing, `unit` is a CSS pixel in its measure. A feed has
 * `{ type, ends }`, each end `{ at, way }`. Answers `{ box, places }` with `{ x, y, w, h, side, scale, slim, ends, cables }`.
 */
export function placeFeeds(box, feeds, unit = 1) {
  const scale = unit * Math.min(1.25, Math.max(0.7, box.h / unit / 330)), used = { '-1': box.y, 1: box.y }, places = [];
  const all = feeds.map((feed, i) => ({ feed, i, x: feed.ends.reduce((sum, { at }) => sum + at[0], 0) / feed.ends.length, y: feed.ends.reduce((sum, { at }) => sum + at[1], 0) / feed.ends.length })).sort((a, b) => a.y - b.y);
  for (const { feed, i, x, y } of all) {
    if (DEVICES[feed.type].cord) {
      const { at, way } = feed.ends[0], end = [at[0] + way[0] * (CORD[0] + GAP) * unit, at[1] + way[1] * (CORD[0] + GAP) * unit], [wide, high] = [Math.abs(way[1]), Math.abs(way[0])].map(part => part * CORD[1] * unit);
      const [left, top] = [Math.min(at[0], end[0]) - wide, Math.min(at[1], end[1]) - high];
      places[i] = { x: left, y: top, w: Math.abs(at[0] - end[0]) + 2 * wide, h: Math.abs(at[1] - end[1]) + 2 * high, side: 0, scale: unit, slim: 1, ends: feed.ends, cables: [] };
      continue;
    }
    const side = x > box.x + box.w * 0.55 ? 1 : -1, { size: [w, h], out, below } = DEVICES[feed.type], room = 26 * unit;
    const top = Math.max(used[side], Math.min(y - (h * scale) / 2, box.y + box.h - h * scale));
    used[side] = top + h * scale + 14 * unit;
    const left = side < 0 ? box.x - room - w * scale : box.x + box.w + room;
    const ends = feed.ends.map(({ at, way }) => ({ at, way: way ?? leaving(feed.ends, box) }));
    const [first, last] = [ends[0].at, ends.at(-1).at], apart = Math.hypot(first[0] - last[0], first[1] - last[1]) / unit, slim = apart ? Math.min(1, Math.max(0.6, apart / 11.5)) : 1;
    const cables = below ? ends.map(({ at }, n) => {
      // Jumper wires: up from the pins in a bow, and from below into the device.
      const low = at[1] >= Math.max(...ends.map(one => one.at[1])), foot = [left + below[low === side > 0 ? 1 : 0] * scale, top + 114 * scale], far = Math.abs(foot[0] - at[0]), deep = (low ? 58 : 46) * unit;
      return [at, [at[0] + side * far * 0.3, at[1] + (low ? 38 : 30) * unit], [foot[0] - side * 6 * unit, foot[1] + deep], foot];
    }) : ends.map(({ at, way }, n) => cableOf([at[0] + way[0] * LONG * slim * unit, at[1] + way[1] * LONG * slim * unit], way, [side < 0 ? left + w * scale : left, top + out[n] * scale], side, unit));
    places[i] = { x: left, y: top, w: w * scale, h: h * scale, side, scale, slim, ends, cables };
  }
  let [x1, y1, x2, y2] = [box.x, box.y, box.x + box.w, box.y + box.h];
  const reach = (x, y, by) => { x1 = Math.min(x1, x - by); y1 = Math.min(y1, y - by); x2 = Math.max(x2, x + by); y2 = Math.max(y2, y + by); };
  for (const { x, y, w, h, cables } of places) {
    reach(x, y, 8 * unit);
    reach(x + w, y + h, 8 * unit);
    for (const [a, b, c, d] of cables) for (let t = 0; t <= 1; t += 0.1) reach(bend(a[0], b[0], c[0], d[0], t), bend(a[1], b[1], c[1], d[1], t), 6 * unit);
  }
  return { box: { x: x1, y: y1, w: x2 - x1, h: y2 - y1 }, places };
}

const rect = (g, x, y, width, height, fill, more = {}) => draw('rect', { x, y, width, height, fill, ...more }, g);
const say = (g, x, y, text, size, fill, more = {}) => {
  const element = draw('text', { x, y, 'text-anchor': 'middle', fill, ...more }, g, text);
  element.style.fontSize = `${size}px`;
  return element;
};
const EDGE = { stroke: '#0c0e10', 'stroke-width': 0.8 };

/** A number of a bench supply, right-aligned at `x`. */
function digits(g, x, y, high, colour) {
  const holder = draw('g', { fill: 'none', stroke: colour, 'stroke-width': 2.6, 'stroke-linecap': 'round' }, g);
  const [dark, lit, points] = [0.12, 1, 1].map(opacity => draw('path', { opacity }, holder));
  let last = '';
  return text => {
    if (text === last) return;
    last = text;
    const shown = display(text), scale = high / 20;
    holder.setAttribute('transform', `translate(${x - shown.width * scale} ${y}) scale(${scale})`);
    for (const [path, d] of [[dark, shown.dark], [lit, shown.lit], [points, shown.points]]) path.setAttribute('d', d);
  };
}

const ART = {
  adapter(g) {
    rect(g, 1, 1, 90, 58, '#25282c', { rx: 6, ...EDGE });
    rect(g, 1, 1, 90, 58, 'url(#sheen)', { rx: 6 });
    rect(g, 12, 11, 60, 36, '#34383d', { rx: 1.5, stroke: '#4b5157', 'stroke-width': 0.6 });
    const text = say(g, 42, 27, '', 10, '#d5d9dc', { 'font-weight': 700 }), below = say(g, 42, 39, '', 8, '#a6adb3');
    const lamp = draw('circle', { cx: 80, cy: 14, r: 2.2 }, g);
    return state => {
      const volts = `${Number((state.volts ?? 0).toFixed(1))} V DC`, amps = state.limit === undefined ? '' : `max ${Number(state.limit.toFixed(2))} A`;
      if (text.textContent !== volts) text.textContent = volts;
      if (below.textContent !== amps) below.textContent = amps;
      lamp.setAttribute('fill', state.on ? '#3fd07a' : '#4b5157');
    };
  },
  bench(g) {
    rect(g, 1, 1, 156, 96, '#c9ced2', { rx: 4, stroke: '#5d646b', 'stroke-width': 1 });
    rect(g, 1, 1, 156, 96, 'url(#sheen)', { rx: 4, opacity: 0.7 });
    rect(g, 8, 8, 104, 50, '#0b0d10', { rx: 2, stroke: '#4b5259', 'stroke-width': 0.8 });
    const volts = digits(g, 90, 13, 17, '#ffd83a'), amps = digits(g, 90, 36, 17, '#ff7a62');
    say(g, 101, 29, 'V', 10, '#ffd83a', { 'font-weight': 700 });
    say(g, 101, 52, 'A', 10, '#ff7a62', { 'font-weight': 700 });
    for (const y of [21, 45]) {
      draw('circle', { cx: 134, cy: y, r: 9.5, fill: 'url(#round)', stroke: '#15181a', 'stroke-width': 0.8 }, g);
      draw('path', { d: `M134 ${y - 8.5}v5`, stroke: '#eef1f3', 'stroke-width': 1.4 }, g);
    }
    const lamps = [['CV', 20], ['CC', 48]].map(([name, x]) => { say(g, x + 11, 73, name, 8, '#343a40', { 'font-weight': 700 }); return draw('circle', { cx: x, cy: 70, r: 3, stroke: '#4b5259', 'stroke-width': 0.6 }, g); });
    const switching = draw('g', { class: 'switching' }, g), key = rect(switching, 80, 63, 28, 14, '#444b52', { rx: 2, stroke: '#23272b', 'stroke-width': 0.8 }), word = say(switching, 94, 73, '', 8, '#fff', { 'font-weight': 700 });
    return state => {
      const seen = state.output ?? state.volts ?? 0;
      volts(Math.abs(seen) < 0.005 ? '0.00' : seen.toFixed(2));
      amps(Math.abs(state.amps ?? 0) < 0.0005 ? '0.000' : state.amps.toFixed(3));
      lamps[0].setAttribute('fill', state.on && !state.limiting ? '#3fd07a' : '#8d959c');
      lamps[1].setAttribute('fill', state.on && state.limiting ? '#ff5a45' : '#8d959c');
      key.setAttribute('fill', state.on ? '#2f9e5f' : '#444b52');
      const text = state.on ? 'ON' : 'OFF';
      if (word.textContent !== text) word.textContent = text;
    };
  },
  speaker(g) {
    const show = SHAPES.speaker({}, g);
    return state => show({ state });
  },
  battery(g) {
    rect(g, 1, 3, 112, 38, '#2f6fb0', { rx: 4, ...EDGE });
    rect(g, 1, 3, 9, 38, '#c9ced2', { rx: 2 });
    rect(g, 104, 3, 9, 38, '#c9ced2', { rx: 2 });
    rect(g, 113, 14, 4, 16, '#c9ced2', { rx: 1.2, stroke: '#6d747b', 'stroke-width': 0.5 });
    rect(g, 1, 3, 112, 38, 'url(#barrel)', { rx: 4, opacity: 0.75 });
    const text = say(g, 57, 20, '', 10, '#fff', { 'font-weight': 700 });
    const bars = [0, 1, 2, 3, 4].map(i => rect(g, 32 + i * 10.4, 26, 8.4, 6, '#fff', { rx: 1 }));
    return state => {
      const volts = `${(state.output ?? state.volts ?? 0).toFixed(2)} V`, part = state.soc ?? 1;
      if (text.textContent !== volts) text.textContent = volts;
      bars.forEach((bar, i) => bar.setAttribute('fill', part > i / 5 + 0.005 ? (part <= 0.2 ? '#ff8a5c' : '#d8f3e2') : '#1c3f63'));
    };
  },
};

/** A USB cable: the mouth of one plug at the origin, the cable leaving to +x. Answers both ends, to click. */
function usbCord(g) {
  const near = draw('g', {}, g), far = draw('g', {}, g), body = { stroke: '#565e66', 'stroke-width': 0.8 };
  rect(near, -11, -8, 13, 16, '#c6cbcf', { rx: 2, stroke: '#757c83', 'stroke-width': 0.7 });
  draw('path', { d: 'M44 0H82', stroke: '#565e66', 'stroke-width': 8.6 }, near);
  draw('path', { d: 'M44 0H82', stroke: '#24272b', 'stroke-width': 7 }, near);
  draw('path', { d: 'M44 -1.6H82', stroke: '#4a5158', 'stroke-width': 1.2 }, near);
  // The body, and the ribbed sleeve that keeps the cable from kinking.
  draw('path', { d: 'M30 -7L46 -5.4V5.4L30 7Z', fill: '#1b1e21', ...body }, near);
  draw('path', { d: 'M34.5 -6.4V6.4M38.5 -6V6M42.5 -5.6V5.6', stroke: '#454c53', 'stroke-width': 1 }, near);
  rect(near, 0, -15, 31, 30, '#24272b', { rx: 4.5, ...body });
  rect(near, 3.5, -11, 24, 22, '#2d3135', { rx: 2.5 });
  draw('path', { d: 'M80 -5.4L96 -7V7L80 5.4Z', fill: '#1b1e21', ...body }, far);
  draw('path', { d: 'M83.5 -5.6V5.6M87.5 -6V6M91.5 -6.4V6.4', stroke: '#454c53', 'stroke-width': 1 }, far);
  rect(far, 120, -14, 26, 28, '#c6cbcf', { rx: 1, stroke: '#757c83', 'stroke-width': 0.8 });
  rect(far, 120, -14, 26, 28, 'url(#sheen)', { rx: 1, opacity: 0.6 });
  for (const y of [-9, 3.5]) rect(far, 130, y, 6, 5.5, '#2a2e32', { rx: 0.6 });
  rect(far, 95, -18, 28, 36, '#24272b', { rx: 4, ...body });
  rect(far, 98.5, -14, 21, 28, '#2d3135', { rx: 2.5 });
  return [near, far];
}
/** A crocodile clip that bites at the origin. */
function clip(g, colour) {
  draw('path', { d: 'M-2 -1.2L10 -4.2V4.2L-2 1.2Z', fill: '#c6cbcf', stroke: '#6d747b', 'stroke-width': 0.6 }, g);
  draw('path', { d: 'M0 0H10', stroke: '#6d747b', 'stroke-width': 0.8, 'stroke-dasharray': '1.2 1' }, g);
  draw('path', { d: 'M8 -4.6L25 -5.2Q31 -3 31 0Q31 3 25 5.2L8 4.6Z', fill: colour, ...EDGE }, g);
  draw('path', { d: 'M12 -2.2H24M12 0H25M12 2.2H24', stroke: '#000', 'stroke-width': 0.7, opacity: 0.35 }, g);
}
/** The black housing at the end of a jumper wire, pushed onto a pin, from above. */
function housing(g) {
  rect(g, -4.8, -4.8, 9.6, 9.6, '#1b1e21', { rx: 0.8, stroke: '#4a5057', 'stroke-width': 0.6 });
  rect(g, -2.4, -2.4, 4.8, 4.8, '#0b0c0e', { rx: 0.5 });
}
const LEADS = ['#c0322b', '#202327'], JUMPERS = ['#cc7a2b', '#d5d8da'];

/** The mouth of the USB socket of a part and where it points, or null. */
export function socketOf(svg, part) {
  const lip = [...svg.querySelectorAll('[data-part]')].find(item => item.dataset.part === part)?.querySelector('[data-mouth]');
  if (!lip) return null;
  const map = svg.getScreenCTM().inverse().multiply(lip.getScreenCTM()), { x, y, width, height } = lip.getBBox(), [dx, dy] = lip.dataset.mouth.split(' ').map(Number);
  const at = new DOMPoint(x + width / 2 + (dx * width) / 2, y + height / 2 + (dy * height) / 2).matrixTransform(map);
  const way = [map.a * dx + map.c * dy, map.b * dx + map.d * dy], long = Math.hypot(...way);
  return { at: [at.x, at.y], way: way.map(value => value / long) };
}

/** Makes a piece of the drawing a button. */
function button(g, kind, press, focus = true) {
  g.classList.add('control', kind);
  g.setAttribute('role', 'button');
  if (focus) g.setAttribute('tabindex', 0);
  g.addEventListener('click', press);
  g.addEventListener('keydown', event => {
    if (event.key !== ' ' && event.key !== 'Enter') return;
    event.preventDefault();
    if (!event.repeat) press();
  });
}

/**
 * Draws the supplies. Cables go below `under`, or on top. `unit` is a CSS pixel in the drawing; `settings(id)`
 * opens what can be set on a supply.
 * Answers `show(states)`; the window of the drawing grows so that all of them are in it.
 */
export function drawFeeds(svg, feeds, act, { unit = 1, under = null, settings = () => {} } = {}) {
  if (!feeds.length) return () => {};
  const [x, y, w, h] = svg.getAttribute('viewBox').split(' ').map(Number);
  const { box, places } = placeFeeds({ x, y, w, h }, feeds, unit);
  svg.setAttribute('viewBox', [box.x, box.y, box.w, box.h].map(value => Number(value.toFixed(3))).join(' '));
  const updates = feeds.map((feed, i) => {
    const place = places[i], jumper = feed.type === 'speaker', wires = draw('g', {}, svg), switches = [];
    let on = null;
    const flip = () => act(feed.id, on ? 'off' : 'on');
    const named = (state, all) => {
      const label = `${DEVICES[feed.type].name}, ${feed.title}: ${state.on ? 'connected' : 'disconnected'}`;
      for (const one of all) one.setAttribute('aria-label', label);
      for (const one of switches) one.setAttribute('aria-pressed', state.on);
    };
    if (DEVICES[feed.type].cord) {
      // The tongue goes into the socket, so the cable lies below the board.
      if (under) under.before(wires);
      wires.dataset.feed = feed.id;
      const [near, far] = usbCord(wires), { at, way } = feed.ends[0], angle = (Math.atan2(way[1], way[0]) * 180) / Math.PI;
      button(near, 'plug', flip);
      button(far, 'settings', () => settings(feed.id));
      switches.push(near);
      return states => {
        const state = states[feed.name];
        if (!state || state.on === on) return;
        on = state.on;
        const off = on ? 0 : GAP * unit;
        wires.setAttribute('transform', `translate(${at[0] + way[0] * off} ${at[1] + way[1] * off}) rotate(${angle}) scale(${unit})`);
        named(state, [near, far]);
      };
    }
    const cables = place.ends.map(({ at, way }, n) => {
      const colour = (jumper ? JUMPERS : LEADS)[n], plug = jumper ? draw('g', {}, wires) : null, line = { fill: 'none', 'stroke-linecap': 'round', 'pointer-events': 'none' }, back = draw('path', line, wires), top = draw('path', line, wires);
      back.setAttribute('stroke', jumper ? '#15181b' : n ? '#6b737b' : '#5e1512');
      back.setAttribute('stroke-width', 5 * place.slim * unit);
      top.setAttribute('stroke', colour);
      top.setAttribute('stroke-width', 3.6 * place.slim * unit);
      if (jumper) {
        housing(plug);
        plug.setAttribute('transform', `translate(${at.join(' ')}) scale(${unit})`);
        for (const path of [back, top]) path.setAttribute('d', lineOf(place.cables[n]));
        return () => {};
      }
      const end = draw('g', {}, wires), angle = (Math.atan2(way[1], way[0]) * 180) / Math.PI;
      clip(end, colour);
      button(end, 'plug', flip, !n);
      switches.push(end);
      return on => {
        const off = on ? 0 : GAP * unit, move = [way[0] * off, way[1] * off], [a, b, ...rest] = place.cables[n];
        const d = lineOf([[a[0] + move[0], a[1] + move[1]], [b[0] + move[0], b[1] + move[1]], ...rest]);
        for (const path of [back, top]) path.setAttribute('d', d);
        end.setAttribute('transform', `translate(${at[0] + move[0]} ${at[1] + move[1]}) rotate(${angle}) scale(${unit * place.slim})`);
      };
    });
    const transform = `translate(${place.x} ${place.y}) scale(${place.scale})`;
    if (jumper) {
      const show = ART.speaker(draw('g', { 'data-feed': feed.id, transform }, svg));
      return states => { if (states[feed.name]) show(states[feed.name]); };
    }
    const root = draw('g', { 'data-feed': feed.id, transform }, svg), device = draw('g', {}, root), update = ART[feed.type](device);
    button(device, 'settings', () => settings(feed.id));
    const key = device.querySelector('.switching');
    if (key) {
      root.append(key);
      button(key, 'switching', flip);
      switches.push(key);
    }
    return states => {
      const state = states[feed.name];
      if (!state) return;
      update(state);
      if (state.on === on) return;
      on = state.on;
      named(state, [device, ...switches]);
      for (const cable of cables) cable(on);
    };
  });
  return states => updates.forEach(update => update(states));
}

const FIVE = ['5V', '5V.1', 'VBUS', 'VIN', '5V.2', 'VCC'], USB = ['laptop', 'usb'];
const nearest = (list, [x, y]) => list.reduce((best, one) => (!best || Math.hypot(one.at[0] - x, one.at[1] - y) < Math.hypot(best.at[0] - x, best.at[1] - y) ? one : best), null);

/** The supplies of a drawn circuit with the pins they are at. `pins` are `{ end, at }`, `socket(part)` finds a USB socket. */
export function feedsDrawn(supplies, pins, socket) {
  return supplies.filter(({ type }) => DEVICES[type]).flatMap(one => {
    const part = one.id.replace(/:supply$/, ''), mouth = USB.includes(one.type) && socket(part);
    if (mouth) return [{ ...one, ends: [mouth] }];
    const own = pins.filter(({ end }) => end.startsWith(`${part}:`)), plus = FIVE.map(pin => own.find(({ end }) => end === `${part}:${pin}`)).find(Boolean);
    if (!plus) return [];
    const ground = ({ end }) => /:GND(\.\d+)?$/.test(end), minus = nearest(own.filter(ground), plus.at) ?? nearest(pins.filter(ground), plus.at);
    return [{ ...one, type: USB.includes(one.type) ? 'adapter' : one.type, ends: [plus, minus].filter(Boolean).map(({ at }) => ({ at })) }];
  });
}

const CONNECTOR = /^(.*\.)?(J|P|CN|BT|X|USB|TP)\d/i;
/** The supplies of a KiCad board. `power` are the entries of its settings, `centre` finds the middle of a pad. */
export function feedsOnBoard(supplies, pcb, centre, socket) {
  const entries = (pcb.settings?.power ?? []).filter(entry => entry.type);
  return supplies.filter(({ type }) => DEVICES[type]).flatMap(one => {
    const part = pcb.parts.find(({ id }) => id === one.id) ?? pcb.parts.find(({ id }) => `${id}.USB` === one.id), net = entries.find((entry, i) => (entry.id ?? `PS${i + 1}`) === one.id)?.net;
    const mouth = USB.includes(one.type) && part && socket(part.id);
    if (mouth) return [{ ...one, ends: [mouth] }];
    const pads = (part ? [part] : net ? [...pcb.parts].sort((a, b) => CONNECTOR.test(b.id) - CONNECTOR.test(a.id)) : []).map(own => ({ own, plus: own.pads.find(pad => pad.net && (part ? !/GND|^VSS$|-$/i.test(pad.net) : pad.net === net)) })).find(({ plus }) => plus);
    if (!pads) return [];
    const ground = pad => pad !== pads.plus && /GND|^VSS$|-$/i.test(pad.net ?? ''), far = pcb.parts.flatMap(({ pads: all }) => all.filter(ground).map(pad => ({ at: centre(pad) }))), own = pads.own.pads.filter(ground).map(pad => ({ at: centre(pad) }));
    const at = centre(pads.plus), minus = nearest(own.length ? own : far, at);
    return [{ ...one, type: USB.includes(one.type) ? 'adapter' : one.type, ends: [{ at }, ...(minus ? [minus] : [])] }];
  });
}
/** The speakers of a KiCad board that are plugged onto a connector and stand beside it. */
export function speakersBeside(states, pcb, centre) {
  return pcb.parts.filter(({ id, footprint }) => states[id]?.kind === 'speaker' && !/speaker/i.test(footprint)).flatMap(({ id, pads }) => {
    const [one, two] = ['1', '2'].map(name => pads.find(pad => pad.name === name));
    return one && two ? [{ id, name: id, title: id, type: 'speaker', ends: [one, two].map(pad => ({ at: centre(pad) })) }] : [];
  });
}
export const BOARD_UNIT = 1 / MM;
