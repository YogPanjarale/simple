// Draws an imported Wokwi project with our own simple shapes and keeps it up to date.
import { holes, knobAngle, knobPlace, litPath, plan } from './wokwi.js';
import { formatMilliamps, ledLight } from './view.js';

const draw = (tag, attributes, parent, text) => {
  const element = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  if (text !== undefined) element.textContent = text;
  parent.append(element);
  return element;
};

const LENS = {
  red: '#e5342b', green: '#23b14d', limegreen: '#32cd32', blue: '#3a6df0', yellow: '#f0c419', orange: '#f08a24', white: '#f4f4f0', purple: '#9a4de0', pink: '#ec6fb0',
};
/** Names too long for the drawing. */
const SHORT = { ADC_VREF: 'VREF', '3V3_EN': 'EN' };
const BANDS = ['#1b1b1b', '#7a4a21', '#d12f2f', '#ea8a1d', '#f1d32b', '#2f9e44', '#2f62d9', '#8a4fd3', '#8d8d8d', '#f4f4f4'];

/** Three colour rings of a resistor: two digits and the number of zeros. */
export function bands(value) {
  const [, number, factor] = String(value ?? '1000').match(/^\s*([\d.]+)\s*([kM]?)/) ?? [];
  const ohms = Number(number) * ({ k: 1e3, M: 1e6 }[factor] ?? 1);
  if (!(ohms >= 10)) return [];
  const zeros = Math.floor(Math.log10(ohms) + 1e-9) - 1, digits = Math.round(ohms / 10 ** zeros);
  return [Math.floor(digits / 10), digits % 10, zeros].map(d => BANDS[d] ?? BANDS[9]);
}

/** What each shape looks like. Answers how it follows the state of its part. */
const SHAPES = {
  controller(part, g) {
    const [w, h] = part.size;
    draw('rect', { class: 'pcb', width: w, height: h, rx: 5 }, g);
    // The metal lid keeps clear of the pin names on both sides.
    const names = Object.fromEntries(Object.keys(part.pins).map(name => [name, SHORT[name] ?? name.split('.')[0]]));
    const longest = Math.max(...Object.values(names).map(name => name.length));
    const lid = Math.min(w * 0.56, w - 2 * (12 + longest * 3.3));
    const can = [(w - lid) / 2, Math.max(14, h * 0.08), lid, Math.min(62, h * 0.32)];
    draw('rect', { class: 'can', x: can[0], y: can[1], width: can[2], height: can[3], rx: 2 }, g);
    draw('text', { class: 'chip-name', x: w / 2, y: can[1] + can[3] / 2 + 3, 'text-anchor': 'middle' }, g, part.name);
    draw('rect', { class: 'can', x: w / 2 - 14, y: h - 13, width: 28, height: 15, rx: 2 }, g);
    const lamp = draw('circle', { class: 'onboard', cx: w / 2, cy: h * 0.6, r: 3.5 }, g);
    lamp.setAttribute('visibility', 'hidden');
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: x, cy: y, r: 2.6 }, g);
      const left = x < w / 2;
      draw('text', { class: 'pin', x: x + (left ? 5 : -5), y: y + 2, 'text-anchor': left ? 'start' : 'end' }, g, names[name]);
    }
    return ({ onboard }) => {
      if (!onboard) return;
      const { level, rgb } = ledLight(onboard);
      lamp.setAttribute('visibility', 'visible');
      lamp.setAttribute('fill', level > 0.02 ? `rgb(${rgb.join(' ')} / ${(0.3 + 0.7 * level).toFixed(2)})` : '#33403a');
    };
  },
  led(part, g) {
    const color = LENS[String(part.attrs.color).toLowerCase()] ?? (/^#[0-9a-f]{6}$/i.test(part.attrs.color) ? part.attrs.color : LENS.red);
    draw('path', { class: 'leg', d: 'M15 30V42M25 30V36L25 42' }, g);
    const glow = draw('circle', { cx: 20, cy: 16, r: 19, fill: color, opacity: 0 }, g);
    glow.classList.add('glow');
    draw('path', { d: 'M10.5 28V15a9.5 9.5 0 0 1 19 0V28Z', fill: color, 'fill-opacity': 0.45, stroke: color, 'stroke-width': 1 }, g);
    draw('rect', { x: 8.5, y: 27, width: 23, height: 5, rx: 1.5, fill: color, 'fill-opacity': 0.75 }, g);
    const light = draw('ellipse', { cx: 20, cy: 16, rx: 6.5, ry: 8, fill: '#fff', opacity: 0 }, g);
    const title = draw('title', {}, g);
    return ({ state }) => {
      const { milliamps, level } = ledLight(state);
      glow.setAttribute('opacity', (0.55 * level).toFixed(2));
      light.setAttribute('opacity', (0.9 * level).toFixed(2));
      title.textContent = `${part.id}: ${formatMilliamps(milliamps)}`;
    };
  },
  resistor(part, g) {
    draw('path', { class: 'leg', d: 'M0 5.7H58.8' }, g);
    draw('rect', { x: 13, y: 0.7, width: 33, height: 10, rx: 4, fill: '#e2c89c', stroke: '#a98d5d', 'stroke-width': 0.7 }, g);
    bands(part.attrs.value).forEach((fill, i) => draw('rect', { x: 18 + i * 6, y: 0.9, width: 3, height: 9.6, fill }, g));
    draw('rect', { x: 39, y: 0.9, width: 2.4, height: 9.6, fill: '#c9a227' }, g);
    draw('title', {}, g, `${part.id}: ${part.attrs.value ?? 1000} ohm`);
  },
  button(part, g) {
    const [w, h] = part.size, r = h * 0.27;
    for (const [x, y] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} ${y}H${x < w / 2 ? w * 0.2 : w * 0.8}` }, g);
    draw('rect', { class: 'case', x: w / 2 - h / 2 + 1, y: 1, width: h - 2, height: h - 2, rx: 3 }, g);
    draw('circle', { cx: w / 2, cy: h / 2, r: r + 1.5, fill: '#15181c' }, g);
    const cap = draw('circle', { class: 'cap', cx: w / 2, cy: h / 2, r, fill: LENS[part.attrs.color] ?? LENS.red }, g);
    if (part.attrs.key) draw('text', { class: 'key', x: w / 2, y: h / 2 + 3.5, 'text-anchor': 'middle', transform: `rotate(${-part.rotate} ${w / 2} ${h / 2})` }, g, String(part.attrs.key).slice(0, 5).toUpperCase());
    return ({ state }) => {
      cap.setAttribute('r', state.closed ? r * 0.82 : r);
      g.classList.toggle('down', state.closed === true);
      g.setAttribute('aria-pressed', state.closed === true);
    };
  },
  pot(part, g) {
    for (const [x] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} 60V69` }, g);
    draw('rect', { class: 'case', x: 4, y: 1, width: 68, height: 62, rx: 5 }, g);
    draw('path', { d: 'M20.5 49.5A25 25 0 1 1 55.5 49.5', fill: 'none', stroke: '#aeb6bf', 'stroke-width': 1.5, 'stroke-dasharray': '1 4' }, g);
    draw('circle', { class: 'knob', cx: 38, cy: 32, r: 19 }, g);
    const mark = draw('path', { d: 'M38 30V16', stroke: '#fff', 'stroke-width': 3, 'stroke-linecap': 'round' }, g);
    Object.keys(part.pins).forEach((name, i) => draw('text', { class: 'pin light', x: 29 + i * 10, y: 60, 'text-anchor': 'middle' }, g, name[0]));
    return ({ state }) => {
      mark.setAttribute('transform', `rotate(${knobAngle(state.at ?? 0).toFixed(1)} 38 32)`);
      g.setAttribute('aria-valuenow', Math.round((state.at ?? 0) * 100));
    };
  },
  slide(part, g) {
    for (const [x] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} 22V34` }, g);
    draw('rect', { class: 'case', x: 1, y: 6, width: 30, height: 18, rx: 2 }, g);
    draw('rect', { x: 6, y: 10, width: 20, height: 9, rx: 1, fill: '#15181c' }, g);
    const handle = draw('rect', { class: 'cap', x: 6, y: 8, width: 10, height: 11, rx: 1.5, fill: '#e8eaed' }, g);
    handle.setAttribute('x', String(part.attrs.value) === '1' ? 16 : 6);
    return ({ state }) => {
      handle.setAttribute('x', state.at === '23' ? 16 : 6);
      g.setAttribute('aria-pressed', state.at === '23');
    };
  },
  buzzer(part, g) {
    draw('path', { class: 'leg', d: 'M27 60V84M37 60V84' }, g);
    draw('circle', { class: 'case', cx: 32, cy: 32, r: 30 }, g);
    draw('circle', { cx: 32, cy: 32, r: 5, fill: '#aeb6bf' }, g);
    const sound = draw('text', { class: 'sound', x: 32, y: 52, 'text-anchor': 'middle' }, g);
    return ({ state }) => { sound.textContent = state.hz > 0 ? `${Math.round(state.hz)} Hz` : ''; };
  },
  pixel(part, g) {
    draw('rect', { x: 1.5, y: 0.5, width: 18.4, height: 18, rx: 1.5, fill: '#f4f4f0', stroke: '#9aa1a9', 'stroke-width': 0.7 }, g);
    const lens = draw('circle', { cx: 10.7, cy: 9.5, r: 6.8, fill: '#d9dcd6' }, g);
    return ({ state }) => {
      const { level, rgb } = ledLight({ rgb: state.rgb ?? [0, 0, 0] });
      lens.setAttribute('fill', level > 0 ? `color-mix(in srgb, rgb(${rgb.join(' ')}) ${Math.round(100 * level)}%, #d9dcd6)` : '#d9dcd6');
    };
  },
  display(part, g) {
    const [w, h] = part.size, [x, y, gw, gh] = part.glass;
    draw('rect', { class: 'pcb blue', width: w, height: h, rx: 4 }, g);
    draw('rect', { x: x - 2, y: y - 2, width: gw + 4, height: gh + 4, rx: 1.5, fill: '#07090c' }, g);
    const picture = draw('path', { fill: '#beebff' }, g);
    for (const [name, spot] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: spot[0], cy: spot[1], r: 2.6 }, g);
      draw('title', {}, g.lastChild, name);
    }
    return ({ screen }) => {
      if (!screen) return;
      const scale = Math.min(gw / screen.width, gh / screen.height);
      const left = x + (gw - scale * screen.width) / 2, top = y + (gh - scale * screen.height) / 2;
      picture.setAttribute('transform', `translate(${left} ${top}) scale(${scale})`);
      picture.setAttribute('d', litPath(screen.rgb, screen.width, screen.height));
    };
  },
  to92(part, g) {
    for (const [x] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} 22V46` }, g);
    draw('path', { class: 'case', d: 'M3 25V11A11 10 0 0 1 25 11V25Z' }, g);
    const words = draw('text', { class: 'sound', x: 14, y: 19, 'text-anchor': 'middle' }, g);
    return ({ state }) => { words.textContent = Number.isFinite(state.temp) ? `${state.temp}°` : ''; };
  },
  gnd(part, g) { draw('path', { class: 'leg', d: 'M10 0V7M2 7H18M5 10.5H15M8 14H12' }, g); },
  vcc(part, g) { draw('path', { class: 'leg', d: 'M10 16V6M4 10L10 3L16 10' }, g); },
  junction(part, g) { draw('circle', { cx: 3, cy: 3, r: 3, fill: '#2c3138' }, g); },
  text(part, g) { part.lines.forEach((line, i) => draw('text', { class: 'label', x: 0, y: 13 + i * 17 }, g, line)); },
  unknown(part, g) {
    const [w, h] = part.size;
    draw('rect', { class: 'blank', width: w, height: h, rx: 4 }, g);
    draw('text', { class: 'name', x: w / 2, y: 13, 'text-anchor': 'middle' }, g, part.type);
    draw('text', { class: 'pin dark', x: w / 2, y: 23, 'text-anchor': 'middle' }, g, 'not simulated');
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: x, cy: y, r: 2.4 }, g);
      draw('text', { class: 'pin dark', x, y: y - 6, 'text-anchor': 'middle' }, g, name);
    }
  },
};

const say = { button: 'push button', pot: 'potentiometer', slide: 'slide switch' };

/**
 * Draws into `svg`. `act(id, action, value)` operates a part of the diagram. Answers
 * `updates`, functions by the id of a part that take `{ state, screen, onboard }`, and `keys`, the parts that
 * a key of the keyboard presses.
 */
export function drawBench(svg, diagram, act) {
  const { boards, parts, wires, box } = plan(diagram);
  svg.setAttribute('viewBox', `${box.x} ${box.y} ${box.w} ${box.h}`);
  const updates = new Map(), keys = new Map();
  const place = part => draw('g', { transform: `translate(${part.x} ${part.y}) rotate(${part.rotate} ${part.size[0] / 2} ${part.size[1] / 2})` }, svg);

  for (const board of boards) {
    const g = place(board), all = holes(board.type);
    draw('rect', { class: 'breadboard', width: board.size[0], height: board.size[1], rx: 4 }, g);
    draw('path', { class: 'groove', d: `M4 ${board.size[1] / 2}H${board.size[0] - 4}` }, g);
    if (board.size[1] > 150) {
      for (const [y, kind] of [[10.5, 'plus'], [34, 'minus'], [174, 'plus'], [197.5, 'minus']]) draw('path', { class: kind, d: `M12 ${y}H${board.size[0] - 12}` }, g);
    }
    draw('path', { class: 'holes', d: all.map(([x, y]) => `M${x.toFixed(1)} ${y.toFixed(1)}h0`).join('') }, g);
  }
  // Large boards first: small parts and wires lie on top of them.
  const order = [...parts].sort((a, b) => b.size[0] * b.size[1] - a.size[0] * a.size[1]);
  for (const part of order) {
    const g = place(part);
    g.setAttribute('class', `item is-${part.shape}`);
    if (part.shape !== 'led' && part.shape !== 'resistor') draw('title', {}, g, `${part.id} (${part.type})`);
    const update = SHAPES[part.shape](part, g);
    if (update) {
      updates.set(part.id, now => {
        // Pale: this copy of the engine has no model for it.
        g.classList.toggle('absent', !now.state);
        update({ ...now, state: now.state ?? {} });
      });
    }
    if (say[part.shape]) {
      operate(g, part, act);
      if (part.shape === 'button' && part.attrs.key) keys.set(String(part.attrs.key).toLowerCase(), part.id);
    }
  }
  for (const wire of wires) {
    const d = wire.points.map((p, i) => `${i ? 'L' : 'M'}${p[0]} ${p[1]}`).join('');
    const g = draw('g', { class: 'lead' }, svg);
    draw('path', { class: 'edge', d }, g);
    draw('path', { d, stroke: wire.color }, g);
    for (const [x, y] of [wire.points[0], wire.points.at(-1)]) draw('circle', { cx: x, cy: y, r: 1.9, fill: wire.color }, g);
    draw('title', {}, g, wire.title);
  }
  return { updates, keys };
}

const PRESS = [' ', 'Enter'];

function operate(g, part, act) {
  g.classList.add('control');
  g.setAttribute('tabindex', '0');
  g.setAttribute('aria-label', `${part.id}, ${say[part.shape]}`);
  if (part.shape === 'pot') return turn(g, part, act);
  g.setAttribute('role', 'button');
  if (part.shape === 'slide') {
    const flip = () => act(part.id, 'set', g.getAttribute('aria-pressed') === 'true' ? '12' : '23');
    g.addEventListener('click', flip);
    g.addEventListener('keydown', event => {
      if (!PRESS.includes(event.key)) return;
      event.preventDefault();
      if (!event.repeat) flip();
    });
    return undefined;
  }
  let held = false;
  const hold = value => {
    if (held === value) return;
    held = value;
    act(part.id, value ? 'press' : 'release');
  };
  g.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    g.focus();
    g.setPointerCapture(event.pointerId);
    hold(true);
  });
  for (const name of ['pointerup', 'pointercancel', 'lostpointercapture', 'blur']) g.addEventListener(name, () => hold(false));
  g.addEventListener('keydown', event => {
    if (!PRESS.includes(event.key)) return;
    event.preventDefault();
    if (!event.repeat) hold(true);
  });
  g.addEventListener('keyup', event => { if (PRESS.includes(event.key)) hold(false); });
  g.addEventListener('contextmenu', event => event.preventDefault());
  return undefined;
}

function turn(g, part, act) {
  g.setAttribute('role', 'slider');
  g.setAttribute('aria-valuemin', '0');
  g.setAttribute('aria-valuemax', '100');
  let waiting = null;
  // The hand is faster than the board: one place per picture is enough.
  const to = at => {
    if (waiting === null) requestAnimationFrame(() => { act(part.id, 'turn', waiting); waiting = null; });
    waiting = Math.min(1, Math.max(0, at));
  };
  const follow = event => {
    const p = new DOMPoint(event.clientX, event.clientY).matrixTransform(g.getScreenCTM().inverse());
    to(knobPlace(p.x - 38, p.y - 32));
  };
  g.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    g.focus();
    g.setPointerCapture(event.pointerId);
    follow(event);
  });
  g.addEventListener('pointermove', event => { if (g.hasPointerCapture(event.pointerId)) follow(event); });
  g.addEventListener('keydown', event => {
    const step = { ArrowRight: 2, ArrowUp: 2, ArrowLeft: -2, ArrowDown: -2, PageUp: 10, PageDown: -10, Home: -100, End: 100 }[event.key];
    if (!step) return;
    event.preventDefault();
    to((waiting ?? Number(g.getAttribute('aria-valuenow')) / 100) + step / 100);
  });
}

