// Draws a KiCad board from both sides and keeps its parts up to date.
import { litPath } from './wokwi.js';
import { formatMilliamps, ledLight } from './view.js';

const NS = 'http://www.w3.org/2000/svg';
const draw = (tag, attributes, parent, text) => {
  const element = document.createElementNS(NS, tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  if (text !== undefined) element.textContent = text;
  parent.append(element);
  return element;
};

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
  return { ...settings, power: net ? [{ net, volts }] : [] };
}

const side = (pcb, back) => (back ? pcb.back : pcb.front);

/**
 * Draws one side into `svg`. `act(name, action, value)` operates a part. Answers `update(states, screens)`.
 */
export function drawPcb(svg, pcb, states, back, act) {
  svg.replaceChildren();
  const [x, y, w, h] = pcb.box, edge = 2;
  svg.setAttribute('viewBox', `${x - edge} ${y - edge} ${w + 2 * edge} ${h + 2 * edge}`);
  // The back is seen from behind.
  const board = draw('g', back ? { transform: `translate(${2 * x + w} 0) scale(-1 1)` } : {}, svg);
  draw('rect', { class: 'mask', x, y, width: w, height: h, rx: 0.6 }, board);
  const copper = side(pcb, back);
  draw('path', { class: 'plane', d: copper.fills, 'fill-rule': 'evenodd' }, board);
  for (const [width, d] of Object.entries(copper.lines)) draw('path', { class: 'track', d, 'stroke-width': width }, board);
  draw('path', { class: 'rim', d: pcb.edges.join('') }, board);
  // Holes are drawn last, but pads must not cover them.
  const parts = draw('g', {}, board);
  const holes = draw('g', { class: 'drills' }, board);
  for (const [cx, cy, size] of pcb.holes) draw('circle', { cx, cy, r: size / 2 }, holes);

  const updates = [];
  for (const part of pcb.parts) {
    const pads = part.pads.filter(pad => (back ? pad.back : pad.front));
    if (!pads.length && part.back !== back) continue;
    const group = draw('g', { class: 'item', 'data-part': part.id }, parts);
    const touch = statesOf(part.id, states).find(({ state }) => state.kind === 'touchpads');
    for (const pad of pads) {
      const shape = draw('path', { class: 'land', d: pad.d, 'stroke-width': pad.width, ...(pad.net ? { 'data-net': pad.net } : {}), ...(pad.filled ? {} : { fill: 'none' }) }, group);
      draw('title', {}, shape, `${part.id} pin ${pad.name}${pad.net ? `, net ${pad.net}` : ''}`);
      if (touch && pad.net !== 'GND') touchable(shape, touch.name, pad, updates, act);
    }
    if (part.back !== back) continue;
    updates.push(body(part, group, states, back, act));
  }
  return (now, screens = []) => updates.forEach(update => update(now, screens));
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

/** The part itself: an outline with its name, and whatever moves, shines or can be pressed. */
function body(part, group, states, back, act) {
  const [x, y, w, h] = part.box, cx = x + w / 2, cy = y + h / 2, small = Math.min(w, h);
  const mine = statesOf(part.id, states);
  const lamps = mine.filter(({ state }) => state.kind === 'led' || state.kind === 'rgb');
  const screen = mine.find(({ state }) => state.kind === 'display' || (state.version !== undefined && state.kind !== 'rgb'));
  const upright = back ? `translate(${2 * cx} 0) scale(-1 1)` : '';
  group.classList.add('part');
  // The outline of touch pads would keep the finger away.
  const under = mine.some(({ state }) => state.kind === 'touchpads') ? { 'pointer-events': 'none' } : {};
  const outline = draw('rect', { ...under, class: 'outline', x, y, width: w, height: h, rx: 0.3 }, group);
  draw('title', {}, outline, `${part.id} ${part.value}`);
  const updates = [];
  lamps.forEach(({ name }, i) => {
    // The lamps of a module stand in a row.
    const at = [cx + (i - (lamps.length - 1) / 2) * 2, cy], r = Math.max(0.7, Math.min(small / 2, 1.6));
    const glow = draw('circle', { class: 'shine', cx: at[0], cy: at[1], r: r * 2 }, group);
    const lens = draw('circle', { class: 'lens', cx: at[0], cy: at[1], r }, group);
    const title = draw('title', {}, lens, name);
    updates.push(now => {
      if (!now[name]) return;
      const { milliamps, level, rgb } = ledLight(now[name]);
      glow.style.fill = `rgb(${rgb.join(' ')} / ${(0.6 * level).toFixed(2)})`;
      lens.style.fill = `color-mix(in srgb, rgb(${rgb.join(' ')}) ${Math.round(15 + 85 * level)}%, #d9dcd6)`;
      title.textContent = milliamps === null ? name : `${name}: ${formatMilliamps(milliamps)}`;
    });
  });
  if (screen) {
    const picture = draw('path', { class: 'lit', transform: upright }, group);
    updates.push((now, screens) => {
      const fresh = screens.find(entry => entry.part === screen.name);
      if (!fresh) return;
      outline.classList.add('glass');
      const scale = Math.max(w, 12) / fresh.width;
      picture.setAttribute('transform', `${upright} translate(${cx - scale * fresh.width / 2} ${cy - scale * fresh.height / 2}) scale(${scale})`);
      picture.setAttribute('d', litPath(fresh.rgb, fresh.width, fresh.height));
    });
  }
  const main = mine.find(({ state }) => handling(state.kind));
  if (main) operate(group, main, part, [cx, cy, Math.min(2.4, Math.max(1, small * 0.3))], updates, act);
  const size = Math.max(0.9, Math.min(2, w / (part.id.length * 0.62), h * 0.8));
  // Names of tiny parts would only cover their neighbours; they show under the pointer.
  if (small < 1.3 && !main && !lamps.length) return (now, screens) => updates.forEach(update => update(now, screens));
  const label = draw('text', { x: cx, y: main || lamps.length ? y - 0.3 : cy + size * 0.35, 'text-anchor': 'middle', transform: upright }, group, part.id);
  label.style.fontSize = `${size}px`;
  return (now, screens) => updates.forEach(update => update(now, screens));
}

const WORDS = { hold: 'push button', flip: 'switch', turn: 'knob', step: 'encoder' };

function operate(group, { name, state }, part, [cx, cy, r], updates, act) {
  const how = handling(state.kind);
  group.classList.add('control');
  group.setAttribute('tabindex', '0');
  group.setAttribute('aria-label', `${name}, ${part.value || WORDS[how]}`);
  const cap = draw('circle', { class: 'cap', cx, cy, r }, group);
  if (how === 'turn' || how === 'step') {
    const mark = draw('path', { class: 'mark', d: `M${cx} ${cy}v${-r}` }, group);
    group.setAttribute('role', 'slider');
    group.setAttribute('aria-valuemin', how === 'turn' ? '0' : '-1000');
    group.setAttribute('aria-valuemax', how === 'turn' ? '100' : '1000');
    let at = state.at ?? 0;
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
      mark.setAttribute('transform', `rotate(${how === 'turn' ? -135 + 270 * at : at * 18} ${cx} ${cy})`);
      group.setAttribute('aria-valuenow', how === 'turn' ? Math.round(at * 100) : at);
    });
    return;
  }
  group.setAttribute('role', 'button');
  updates.push(now => {
    const closed = now[name]?.closed === true;
    group.classList.toggle('down', closed);
    group.setAttribute('aria-pressed', closed);
    cap.setAttribute('r', closed ? r * 0.8 : r);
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
function press(group, name, act) {
  let held = false;
  const hold = value => {
    if (held === value) return;
    held = value;
    act(name, value ? 'press' : 'release');
  };
  group.addEventListener('pointerdown', event => {
    if (event.button !== 0) return;
    event.preventDefault();
    group.focus();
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
