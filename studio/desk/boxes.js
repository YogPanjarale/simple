// A circuit without a drawing of its own: boxes with pins, joined by lines.
import { layout } from '../circuit.js';
import { draw } from '../looks.js';
import { formatMilliamps, ledLight } from '../view.js';

/** Press and release with mouse, finger or keyboard; a switch stays where it is put. */
function operate(group, id, flips, act) {
  let on = false;
  const set = value => {
    if (on === value) return;
    on = value;
    group.classList.toggle('down', on);
    group.setAttribute('aria-pressed', on);
    act(id, on ? 'press' : 'release');
  };
  const key = event => event.key === ' ' || event.key === 'Enter';
  group.addEventListener('keydown', event => {
    if (!key(event)) return;
    event.preventDefault();
    if (!event.repeat) set(flips ? !on : true);
  });
  if (flips) {
    group.addEventListener('click', () => set(!on));
    return closed => { on = closed; };
  }
  group.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    group.focus();
    group.setPointerCapture(event.pointerId);
    set(true);
  });
  for (const name of ['pointerup', 'pointercancel', 'lostpointercapture', 'blur']) group.addEventListener(name, () => set(false));
  group.addEventListener('keyup', event => { if (key(event)) set(false); });
  group.addEventListener('contextmenu', event => event.preventDefault());
  return () => {};
}

/** Draws into `svg` and answers a function that shows new states of the parts. */
export function drawBoxes(svg, describe, states, act) {
  const plan = layout(describe), updates = [];
  svg.setAttribute('viewBox', `0 0 ${plan.width} ${plan.height}`);
  for (const wire of plan.wires) {
    draw('title', {}, draw('path', { class: 'wire', d: wire.d, 'data-net': wire.net }, svg), `net ${wire.net}`);
    for (const [cx, cy] of wire.dots) draw('circle', { class: 'joint', cx, cy, r: 2.8 }, svg);
  }
  for (const box of plan.boxes) {
    const kind = states[box.id]?.kind ?? box.kind, control = kind === 'button' || kind === 'switch';
    const classes = ['part', box.status === 'chip' && 'chip', box.status === 'not simulated' && 'skipped', control && 'control'];
    const group = draw('g', { class: classes.filter(Boolean).join(' '), 'data-part': box.id }, svg);
    draw('rect', { class: 'body', x: box.x, y: box.y, width: box.w, height: box.h, rx: 6 }, group);
    draw('text', { class: 'id', x: box.x + 8, y: box.y + 16 }, group, box.id);
    draw('text', { class: 'small', x: box.x + 8, y: box.y + 29 }, group, box.value.slice(0, 18));
    for (const pin of box.pins) {
      draw('line', { class: 'stub', x1: pin.x, y1: pin.y, x2: pin.x + (pin.side ? -5 : 5), y2: pin.y }, group);
      draw('text', { class: 'small', x: pin.x + (pin.side ? -8 : 8), y: pin.y + 4, 'text-anchor': pin.side ? 'end' : 'start' }, group, pin.name);
    }
    for (const pin of box.pins) if (pin.net) draw('title', {}, draw('circle', { class: 'pin', 'data-net': pin.net, cx: pin.x, cy: pin.y, r: 6 }, group), `${box.id} ${pin.name}`);
    if (kind === 'led') {
      const lamp = draw('circle', { class: 'lamp', cx: box.x + box.w - 18, cy: box.y + 18, r: 11 }, group);
      const amps = draw('text', { x: box.x + box.w / 2 + 10, y: box.y + box.h - 6, 'text-anchor': 'middle' }, group);
      updates.push(now => {
        if (!now[box.id]) return;
        const { milliamps, level, rgb } = ledLight(now[box.id]);
        lamp.style.fill = `rgb(${rgb.join(' ')} / ${level.toFixed(3)})`;
        amps.textContent = formatMilliamps(milliamps);
      });
    }
    if (!control) continue;
    for (const [name, value] of Object.entries({ tabindex: 0, role: 'button', 'aria-pressed': false, 'aria-label': `${box.id}, ${box.value}` })) group.setAttribute(name, value);
    const hear = operate(group, box.id, kind === 'switch', act);
    if (kind !== 'switch') continue;
    updates.push(now => {
      const closed = now[box.id]?.closed;
      if (closed === undefined) return;
      hear(closed);
      group.classList.toggle('down', closed);
      group.setAttribute('aria-pressed', closed);
    });
  }
  for (const tag of plan.tags) {
    const out = tag.side ? 1 : -1;
    draw('line', { class: 'stub', x1: tag.x, y1: tag.y, x2: tag.x + 6 * out, y2: tag.y }, svg);
    draw('text', { class: 'small', x: tag.x + 8 * out, y: tag.y + 4, 'text-anchor': tag.side ? 'start' : 'end' }, svg, tag.text);
  }
  return now => updates.forEach(update => update(now));
}
