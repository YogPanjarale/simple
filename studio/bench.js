// Draws an imported Wokwi project and keeps it up to date. How things look is in looks.js.
import { SLIDERS, hole, holes, knobPlace, plan, slideEnds } from './wokwi.js';
import { SHAPES, breadboard, draw, shades } from './looks.js';

const say = { button: 'push button', pot: 'potentiometer', slider: 'slide potentiometer', slide: 'slide switch', tilt: 'tilt switch' };

/**
 * Draws into `svg`. `act(id, action, value)` operates a part of the diagram. Answers
 * `updates`, functions by the id of a part that take `{ state, screen, onboard }`, `keys`, the parts that
 * a key of the keyboard presses, and `sliders`, what the person can set on the sensors.
 */
export function drawBench(svg, diagram, act) {
  const { boards, parts, wires, pins, box } = plan(diagram);
  shades(svg);
  svg.setAttribute('viewBox', `${box.x} ${box.y} ${box.w} ${box.h}`);
  const updates = new Map(), keys = new Map(), sliders = [];
  const place = part => draw('g', { transform: `translate(${part.x} ${part.y}) rotate(${part.rotate} ${part.size[0] / 2} ${part.size[1] / 2})` }, svg);

  for (const board of boards) {
    const g = place(board), all = holes(board.type);
    g.setAttribute('data-board', board.id);
    breadboard(g, board.size, all, board.columns, hole(board.type, '1t.a'));
  }
  // Large boards first: small parts and wires lie on top of them.
  const order = [...parts].sort((a, b) => b.size[0] * b.size[1] - a.size[0] * a.size[1]);
  for (const part of order) {
    const g = place(part);
    g.setAttribute('class', `item is-${part.shape}`);
    g.setAttribute('data-part', part.id);
    if (part.shape !== 'led' && part.shape !== 'resistor') draw('title', {}, g, `${part.id} (${part.type})`);
    const update = SHAPES[part.shape](part, g);
    if (update) {
      updates.set(part.id, now => {
        // Pale: this copy of the engine has no model for it.
        g.classList.toggle('absent', !now.state);
        update({ ...now, state: now.state ?? {} });
      });
    }
    for (const slider of SLIDERS[part.shape] ?? []) {
      const given = Number.parseFloat(part.attrs[slider.attr]);
      sliders.push({ ...slider, id: part.id, max: part.range ?? slider.max, value: Number.isFinite(given) ? given : slider.start });
    }
    for (const { key, name, send } of update?.caps ?? []) {
      key.classList.add('control');
      key.setAttribute('tabindex', '0');
      key.setAttribute('role', 'button');
      key.setAttribute('aria-pressed', 'false');
      key.setAttribute('aria-label', `${part.id}, key ${name}`);
      momentary(key, send ? down => send(down, act) : down => act(part.id, down ? 'press' : 'release', name));
    }
    if (update?.stick) steer(update.stick, part, act);
    if (say[part.shape]) {
      operate(g, part, act);
      if (part.shape === 'button' && part.attrs.key) keys.set(String(part.attrs.key).toLowerCase(), part.id);
    }
  }
  for (const wire of wires) {
    const d = wire.points.map((p, i) => `${i ? 'L' : 'M'}${p[0]} ${p[1]}`).join('');
    const g = draw('g', { class: 'lead', 'data-end': wire.end, 'data-wire': wire.n }, svg);
    draw('path', { class: 'edge', d }, g);
    const color = cable(wire.color);
    draw('path', { d, stroke: color }, g);
    for (const [x, y] of [wire.points[0], wire.points.at(-1)]) draw('circle', { cx: x, cy: y, r: 1.9, fill: color }, g);
    draw('title', {}, g, wire.title);
  }
  for (const { end, at: [cx, cy] } of pins) draw('title', {}, draw('circle', { class: 'pin', 'data-end': end, cx, cy, r: 4.2 }, svg), end);
  return { updates, keys, sliders, pins };
}

/** Named colours as the insulation of a cable has them, not as a screen has them. */
const CABLE = { red: '#c0322b', green: '#2f8a4a', blue: '#2f62b5', gold: '#cfa52c', yellow: '#cfa52c', orange: '#cc7a2b', purple: '#7d4fa3', violet: '#7d4fa3', white: '#d5d8da', gray: '#80868b', grey: '#80868b', limegreen: '#58a83a', cyan: '#3199a8', magenta: '#b04a8c', brown: '#7a4e30' };
const cable = name => CABLE[String(name).toLowerCase()] ?? name;

const PRESS = [' ', 'Enter'];

function operate(g, part, act) {
  g.classList.add('control');
  g.setAttribute('tabindex', '0');
  g.setAttribute('aria-label', `${part.id}, ${say[part.shape]}`);
  if (part.shape === 'pot' || part.shape === 'slider') return turn(g, part, act);
  g.setAttribute('role', 'button');
  if (part.shape === 'slide' || part.shape === 'tilt') {
    // Pressed is `23`: the other way of a slide switch, and open contacts of a tilted switch.
    const flip = () => act(part.id, 'set', g.getAttribute('aria-pressed') === 'true' ? '12' : '23');
    g.addEventListener('click', flip);
    g.addEventListener('keydown', event => {
      if (!PRESS.includes(event.key)) return;
      event.preventDefault();
      if (!event.repeat) flip();
    });
    return undefined;
  }
  momentary(g, down => act(part.id, down ? 'press' : 'release'));
  return undefined;
}

/** Down only while the mouse, a finger or a key of the keyboard holds it. */
function momentary(g, send) {
  let held = false;
  const hold = value => {
    if (held === value) return;
    held = value;
    send(value);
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
}

/** A stick that follows the mouse or a finger, springs back, and is a button when it is only tapped. */
function steer(stick, part, act) {
  stick.classList.add('control');
  stick.setAttribute('tabindex', '0');
  stick.setAttribute('role', 'button');
  stick.setAttribute('aria-label', `${part.id}, joystick: arrow keys move it, Enter presses it`);
  let start = null, moved = false, waiting = null;
  const to = (x, y) => {
    const first = waiting === null;
    waiting = [x, y];
    if (first) {
      requestAnimationFrame(() => {
        const [px, py] = waiting;
        waiting = null;
        // The left end and the upper end are at the supply.
        act(`${part.id}:x`, 'turn', (1 - px) / 2);
        act(`${part.id}:y`, 'turn', (1 - py) / 2);
      });
    }
  };
  const press = down => act(`${part.id}:button`, down ? 'press' : 'release');
  stick.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    stick.focus();
    stick.setPointerCapture(event.pointerId);
    start = [event.clientX, event.clientY];
    moved = false;
  });
  stick.addEventListener('pointermove', event => {
    if (!start) return;
    const [dx, dy] = [event.clientX - start[0], event.clientY - start[1]], length = Math.hypot(dx, dy);
    if (length < 4 && !moved) return;
    moved = true;
    const reach = Math.max(1, length / 30);
    to(dx / 30 / reach, dy / 30 / reach);
  });
  const end = event => {
    if (!start) return;
    start = null;
    if (moved) return to(0, 0);
    if (event.type !== 'pointerup') return undefined;
    press(true);
    setTimeout(() => press(false), 150);
    return undefined;
  };
  for (const name of ['pointerup', 'pointercancel', 'lostpointercapture']) stick.addEventListener(name, end);
  const held = new Set(), ways = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
  const sum = i => [...held].reduce((all, key) => all + ways[key][i], 0);
  const key = down => event => {
    const push = PRESS.includes(event.key);
    if (!push && !ways[event.key]) return;
    event.preventDefault();
    if (event.repeat) return;
    if (push) return press(down);
    if (down) held.add(event.key); else held.delete(event.key);
    to(sum(0), sum(1));
  };
  stick.addEventListener('keydown', key(true));
  stick.addEventListener('keyup', key(false));
  stick.addEventListener('blur', () => { if (held.size) { held.clear(); to(0, 0); } });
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
    if (part.shape === 'pot') return to(knobPlace(p.x - 38, p.y - 31));
    const [left, right] = slideEnds(part);
    return to((p.x - left) / (right - left));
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

