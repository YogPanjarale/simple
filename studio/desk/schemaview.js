// The schematic as a page over the circuit: draws what schematic.js laid out, shows a net, saves an SVG.
import { draw } from '../looks.js';
import { schematic } from './schematic.js';
import { still } from './reporting.js';

/** The symbols of transistors, 40 wide and high around the middle of their box: lines, then filled. The pins are named at the legs. */
const BIPOLAR = 'M-18 0H-6M-6 -11V11M-6 -4L10 -15V-20M-6 4L10 15V20';
const THREES = {
  npn: [BIPOLAR, 'M9 14L1 12L5 7Z'],
  pnp: [BIPOLAR, 'M-5 5L3 7L-1 12Z'],
  nmos: ['M-18 8H-8M-8 -10V10M-3 -13V-7M-3 -3V3M-3 7V13M-3 -10H10V-20M-3 10H10V20M-3 0H10V10', 'M-2 0L5 -3.5V3.5Z'],
};

const SCALES = [0.5, 0.7, 1, 1.4, 2, 2.8];
/** The symbols of the small parts, lying from 0 to 60 with the first pin at the left. */
const SYMBOLS = {
  resistor: ['M0 0H12L15 -6L21 6L27 -6L33 6L39 -6L45 6L48 0H60'],
  led: ['M0 0H22M38 0H60M38 -9V9', 'M22 -9V9L38 0Z', 'M30 -12L36 -19M33 -19H36.5V-15.5M37 -10L43 -17M40 -17H43.5V-13.5'],
  button: ['M0 0H18M42 0H60M18 -9H42M30 -9V-16M24 -16H36', '', '', [[20, 0], [40, 0]]],
  buzzer: ['M0 0H20M40 0H60M20 8V0A10 10 0 0 1 40 0V8Z'],
  capacitor: ['M0 0H26M34 0H60M26 -10V10M34 -10V10'],
  diode: ['M0 0H22M38 0H60M38 -9V9', 'M22 -9V9L38 0Z'],
  speaker: ['M0 0H22M38 0H60M22 -6H38V6H22ZM22 -6L15 -15H45L38 -6'],
};

function symbol(g, { symbol: kind, turn, flipped, x, y }) {
  const [lines, solid, more, rings] = SYMBOLS[kind];
  // Arrows, caps and horns stay above the line when a part lies the other way round.
  const mirror = turn === 180 ? ' scale(1 -1)' : '', back = flipped ? ' translate(60 0) scale(-1 1)' : '';
  const body = draw('g', { transform: `translate(${x} ${y}) rotate(${turn})${mirror}${back}` }, g);
  draw('path', { class: 'body', d: lines }, body);
  if (solid) draw('path', { class: 'body solid', d: solid }, body);
  if (more) draw('path', { class: 'body thin', d: more }, body);
  for (const [cx, cy] of rings ?? []) draw('circle', { class: 'body', cx, cy, r: 2 }, body);
}

function paint(svg, { items, box }) {
  svg.replaceChildren();
  const words = (g, x, y, text, kind, anchor = 'middle') => draw('text', { class: kind, x, y, 'text-anchor': anchor }, g, text);
  const late = [];
  for (const item of items) {
    const { kind, x, y, net } = item;
    const g = draw('g', net === undefined ? {} : { 'data-net': net, class: 'net' }, svg);
    if (kind === 'wire') {
      const d = item.points.map((at, i) => `${i ? 'L' : 'M'}${at.join(' ')}`).join('');
      draw('path', { class: 'reach', d }, g);
      draw('path', { class: 'line', d }, g);
    } else if (kind === 'dot') draw('circle', { class: 'knot', cx: x, cy: y, r: 2.8 }, g);
    else if (kind === 'ground') draw('path', { class: 'line', d: `M${x} ${y}V${y + 7}M${x - 9} ${y + 7}H${x + 9}M${x - 5.5} ${y + 10.5}H${x + 5.5}M${x - 2} ${y + 14}H${x + 2}` }, g);
    else if (kind === 'supply') {
      draw('path', { class: 'line', d: `M${x} ${y}V${y - 7}M${x - 8} ${y - 7}H${x + 8}` }, g);
      words(g, x, y - 10.5, net, 'label');
    } else if (kind === 'open') draw('path', { class: 'free', d: `M${x - 3.5} ${y - 3.5}l7 7m0 -7l-7 7` }, g);
    else if (kind === 'name') {
      if (item.end) draw('path', { class: 'line', d: `M${x} ${y}h${item.way * 6}` }, g);
      late.push(() => (item.end ? words(g, x + item.way * 9, y + 3.5, net, 'label', item.way > 0 ? 'start' : 'end') : words(g, x + item.way * 3, y - 3.5, net, 'label', item.way > 0 ? 'start' : 'end')));
    } else if (kind === 'two') {
      g.setAttribute('data-part', item.id);
      symbol(g, item);
      const [mx, my] = item.turn === 90 ? [x + 20, y + 30] : [x + (item.turn ? -30 : 30), y];
      const high = item.symbol === 'led' || item.symbol === 'button' || item.symbol === 'speaker' ? 21 : 12;
      if (item.turn === 90) { words(g, mx, my, item.id, 'ref', 'start'); if (item.value) words(g, mx, my + 12, item.value, 'worth', 'start'); } else {
        words(g, mx, my - high, item.id, 'ref');
        if (item.value) words(g, mx, my + 18, item.value, 'worth');
      }
    } else if (kind === 'block') {
      g.setAttribute('data-part', item.id);
      draw('rect', { class: 'box', x, y, width: item.w, height: item.h }, g);
      words(g, x, y - 17, item.id, 'ref', 'start');
      words(g, x, y - 5, item.name, 'worth', 'start');
      if (item.symbol) {
        const [lines, solid] = THREES[item.symbol], [cx, cy] = [x + item.w / 2, y + item.h / 2];
        const body = draw('g', { transform: `translate(${cx} ${cy})` }, g);
        draw('path', { class: 'body', d: lines }, body);
        draw('path', { class: 'body solid', d: solid }, body);
      }
      for (const leg of item.legs) {
        draw('path', { class: 'body', d: `M${leg.x} ${leg.y}h${leg.way * 10}` }, g);
        words(g, leg.x - leg.way * 5, leg.y + 3.5, leg.pin, 'pin-name', leg.way > 0 ? 'end' : 'start');
      }
      if (item.unused) words(g, x, y + item.h + 12, `${item.unused} unused pins not shown`, 'worth', 'start');
    }
  }
  for (const word of late) word();
  svg.setAttribute('viewBox', [box.x, box.y, box.w, box.h].join(' '));
}

/** `circuit()` answers the open circuit as a diagram, or null. */
export function createSchematic({ $, circuit, body }) {
  const page = $('schematic'), svg = $('s-sheet'), room = $('s-room'), behind = [$('menubar'), body.querySelector('header'), $('tour'), body.querySelector('main')];
  let plan = null, scale = 1, chosen = null, from = null;
  function size(to) {
    scale = to;
    svg.setAttribute('width', Math.round(plan.box.w * scale));
    svg.setAttribute('height', Math.round(plan.box.h * scale));
    $('s-larger').disabled = scale >= SCALES.at(-1);
    $('s-smaller').disabled = scale <= SCALES[0];
  }
  const fit = () => size(Math.min(2, Math.max(SCALES[0], Math.min((room.clientWidth - 24) / plan.box.w, (room.clientHeight - 24) / plan.box.h))));
  function choose(name) {
    chosen = name;
    for (const g of svg.querySelectorAll('.net')) g.classList.toggle('chosen', g.dataset.net === name);
    svg.classList.toggle('choosing', name !== null);
    $('s-net').value = name ?? '';
    const net = plan.nets.find(net => net.name === name);
    $('s-says').textContent = net ? net.pins.map(({ id, pin }) => `${id}.${pin}`).join(', ') : `${plan.items.filter(({ kind }) => kind === 'two' || kind === 'block').length} instances, ${plan.nets.length} nets`;
  }
  function shut() {
    if (page.hidden) return;
    page.hidden = true;
    for (const element of behind) element.inert = false;
    (from?.offsetParent ? from : $('view')).focus();
  }
  $('schema').addEventListener('click', () => {
    const { name, parts, wires } = circuit() ?? {};
    if (!parts) return;
    from = $('schema');
    plan = schematic({ parts, wires });
    $('h-schematic').textContent = name ? `Schematic: ${name}` : 'Schematic';
    paint(svg, plan);
    svg.setAttribute('aria-label', `Schematic. ${plan.nets.map(net => `Net ${net.name}: ${net.pins.map(({ id, pin }) => `${id} ${pin}`).join(', ')}`).join('. ')}`);
    const list = $('s-net');
    list.replaceChildren(new Option('Select net', ''), ...plan.nets.map(net => new Option(net.name, net.name)));
    page.hidden = false;
    for (const element of behind) element.inert = true;
    choose(null);
    fit();
    room.scrollTo(0, 0);
    $('h-schematic').focus({ preventScroll: true });
  });
  svg.addEventListener('click', event => { const net = event.target.closest('.net')?.dataset.net ?? null; choose(net === chosen ? null : net); });
  $('s-net').addEventListener('change', () => choose($('s-net').value || null));
  $('s-larger').addEventListener('click', () => size(SCALES.find(step => step > scale * 1.01) ?? scale));
  $('s-smaller').addEventListener('click', () => size(SCALES.findLast(step => step < scale * 0.99) ?? scale));
  $('s-fit').addEventListener('click', fit);
  $('s-shut').addEventListener('click', shut);
  $('s-save').addEventListener('click', () => {
    const before = chosen;
    choose(null);
    // On white paper, whatever the page looks like now.
    page.classList.add('paper');
    const copy = still(svg, plan.box), link = document.createElement('a');
    page.classList.remove('paper');
    choose(before);
    for (const line of copy.querySelectorAll('.reach')) line.remove();
    link.href = URL.createObjectURL(new Blob([new XMLSerializer().serializeToString(copy)], { type: 'image/svg+xml' }));
    link.download = `${($('h-schematic').textContent.replace(/^Schematic: /, '').replace(/[^\p{L}\p{N} _-]/gu, '').trim() || 'circuit')} schematic.svg`;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    $('s-says').textContent = `Saved as ${link.download}`;
  });
  addEventListener('keydown', event => { if (event.key === 'Escape' && !page.hidden) { event.stopPropagation(); shut(); } }, true);
  return { shut };
}
