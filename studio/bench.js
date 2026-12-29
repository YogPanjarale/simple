// Draws an imported Wokwi project and keeps it up to date. How things look is in looks.js.
import { SLIDERS, hole, holes, knobPlace, plan } from './wokwi.js';
import { SHAPES, breadboard, draw, shades } from './looks.js';

const say = { button: 'push button', pot: 'potentiometer', slide: 'slide switch' };

/**
 * Draws into `svg`. `act(id, action, value)` operates a part of the diagram. Answers
 * `updates`, functions by the id of a part that take `{ state, screen, onboard }`, `keys`, the parts that
 * a key of the keyboard presses, and `sliders`, what the person can set on the sensors.
 */
export function drawBench(svg, diagram, act) {
  const { boards, parts, wires, box } = plan(diagram);
  shades(svg);
  svg.setAttribute('viewBox', `${box.x} ${box.y} ${box.w} ${box.h}`);
  const updates = new Map(), keys = new Map(), sliders = [];
  const place = part => draw('g', { transform: `translate(${part.x} ${part.y}) rotate(${part.rotate} ${part.size[0] / 2} ${part.size[1] / 2})` }, svg);

  for (const board of boards) {
    const g = place(board), all = holes(board.type);
    breadboard(g, board.size, all, board.columns, hole(board.type, '1t.a'));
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
    for (const slider of SLIDERS[part.shape] ?? []) {
      const given = Number.parseFloat(part.attrs[slider.attr]);
      sliders.push({ ...slider, id: part.id, value: Number.isFinite(given) ? given : slider.start });
    }
    for (const { key, name } of update?.caps ?? []) {
      key.classList.add('control');
      key.setAttribute('tabindex', '0');
      key.setAttribute('role', 'button');
      key.setAttribute('aria-pressed', 'false');
      key.setAttribute('aria-label', `${part.id}, key ${name}`);
      momentary(key, down => act(part.id, down ? 'press' : 'release', name));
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
  return { updates, keys, sliders };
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
    to(knobPlace(p.x - 38, p.y - 31));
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

