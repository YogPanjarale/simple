// How boards and parts look, drawn by us from their datasheets and user guides. In an imported
// project a CSS pixel is 1/96 inch; boards are described in millimetres.
import { keypadKeys, knobAngle, litPath, slideEnds, pixelPlace, REMOTE_KEYS } from './wokwi.js';

/** The colours of everything that a hand operates: case, outline, recess, cap, red cap. */
export const FLAT = { body: '#2a2d31', edge: '#8b949e', well: '#14171a', cap: '#454d56', red: '#c9372f', rim: '#e3e7eb' };
import { formatMilliamps, ledLight, rgbToRgba } from './view.js';

export const draw = (tag, attributes, parent, text) => {
  const element = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  if (text !== undefined) element.textContent = text;
  parent.append(element);
  return element;
};

const MM = 96 / 25.4;
const LENS = {
  red: '#e5342b', green: '#23b14d', limegreen: '#32cd32', blue: '#3a6df0', cyan: '#22c3d6', yellow: '#f0c419', orange: '#f08a24', white: '#f4f4f0', purple: '#9a4de0', pink: '#ec6fb0', black: '#2b2f34', gray: '#8d9299', grey: '#8d9299',
};
const colour = (name, other) => LENS[String(name).toLowerCase()] ?? (/^#[0-9a-f]{6}$/i.test(name) ? name : other);

/** The body of a 0.25 W resistor, 6.3 by 2.3 mm: the caps under the lacquer make its ends thicker. */
const AXIAL = 'M17.2 5.7C17.2 2.6 18.1 1.2 20 1.2C22 1.2 22.4 1.9 24.2 1.9H34.6C36.4 1.9 36.8 1.2 38.8 1.2C40.7 1.2 41.6 2.6 41.6 5.7C41.6 8.8 40.7 10.2 38.8 10.2C36.8 10.2 36.4 9.5 34.6 9.5H24.2C22.4 9.5 22 10.2 20 10.2C18.1 10.2 17.2 8.8 17.2 5.7Z';

/** Shades that the shapes share, to be put into a drawing once. */
export function shades(svg) {
  const defs = draw('defs', {}, svg);
  const blend = (id, kind, place, stops) => {
    const g = draw(kind, { id, ...place }, defs);
    for (const [offset, color, opacity = 1] of stops) draw('stop', { offset, 'stop-color': color, 'stop-opacity': opacity }, g);
  };
  const down = { x1: 0, y1: 0, x2: 0, y2: 1 }, slant = { x1: 0, y1: 0, x2: 1, y2: 1 }, lit = { cx: 0.36, cy: 0.3, r: 0.75 };
  blend('metal', 'linearGradient', slant, [[0, '#d6d9db'], [0.4, '#c8ccce'], [0.5, '#ced1d4'], [0.62, '#c0c4c7'], [1, '#aeb3b7']]);
  blend('shell', 'linearGradient', { x1: 0, y1: 0, x2: 1, y2: 0 }, [[0, '#9298a0'], [0.06, '#cfd3d6'], [0.5, '#c2c6ca'], [0.94, '#cfd3d6'], [1, '#8a9198']]);
  blend('plastic', 'linearGradient', slant, [[0, '#34383c'], [1, '#232629']]);
  blend('round', 'radialGradient', lit, [[0, '#474c52'], [0.6, '#2b2f34'], [1, '#1b1e21']]);
  blend('gloss', 'radialGradient', lit, [[0, '#fff', 0.75], [0.35, '#fff', 0.15], [1, '#000', 0.3]]);
  blend('body', 'linearGradient', down, [[0, '#f3e2c2'], [0.35, '#e3c896'], [1, '#b5935c']]);
  blend('shadow', 'linearGradient', down, [[0, '#fff', 0.35], [0.4, '#fff', 0], [1, '#000', 0.35]]);
  // Round bodies seen from the side: the light comes from above, or from the left for upright ones.
  const barrel = [[0, '#000', 0.5], [0.1, '#000', 0.2], [0.24, '#fff', 0.22], [0.34, '#fff', 0.3], [0.46, '#fff', 0.04], [0.7, '#000', 0.2], [1, '#000', 0.58]];
  blend('barrel', 'linearGradient', down, barrel);
  blend('upright', 'linearGradient', { x1: 0, y1: 0, x2: 1, y2: 0 }, barrel.map(([at, color, opacity]) => [at, color, opacity * 0.75]));
  blend('mould', 'linearGradient', down, [[0, '#3a3d40'], [0.08, '#2b2d30'], [0.9, '#202224'], [1, '#141517']]);
  // Dyed plastic: a soft sheen at the upper edge, darker below. Laid over any colour.
  blend('sheen', 'linearGradient', down, [[0, '#fff', 0.26], [0.07, '#fff', 0.08], [0.5, '#fff', 0], [0.92, '#000', 0.18], [1, '#000', 0.42]]);
  blend('glaze', 'radialGradient', lit, [[0, '#fff', 0.3], [0.4, '#fff', 0.02], [0.8, '#000', 0.12], [1, '#000', 0.4]]);
  draw('path', { d: AXIAL }, draw('clipPath', { id: 'axial' }, defs));
  const mesh = draw('pattern', { id: 'mesh', width: 2.4, height: 2.4, patternUnits: 'userSpaceOnUse', patternTransform: 'rotate(45)' }, defs);
  draw('rect', { width: 2.4, height: 2.4, fill: '#2a2d30' }, mesh);
  draw('path', { d: 'M0 .5H2.4M.5 0V2.4', stroke: '#9a9fa4', 'stroke-width': 0.7 }, mesh);
  blend('glass', 'linearGradient', slant, [[0, '#20262d'], [0.5, '#0a0d11'], [1, '#05070a']]);
}

// ---------------------------------------------------------------- pieces of boards, in pixels

const box = (g, x, y, width, height, more) => draw('rect', { x, y, width, height, ...more }, g);
const words = (g, x, y, text, size, more) => {
  const element = draw('text', { x, y, 'text-anchor': 'middle', ...more }, g, text);
  element.style.fontSize = `${size}px`;
  return element;
};

/** A chip in a flat square case with fine contacts on four sides, or an SO case: bent legs, 1.27 mm apart, on two. */
function chip(g, cx, cy, w, h, name, sides = 4) {
  const pins = [], x = cx - w / 2, y = cy - h / 2;
  if (sides === 4) {
    for (let at = 1.6; at < h - 1; at += 1.9) pins.push(`M${x - 0.7} ${y + at}h${w + 1.4}`);
    for (let at = 1.6; at < w - 1; at += 1.9) pins.push(`M${x + at} ${y - 0.7}v${h + 1.4}`);
  } else {
    const long = w > h, n = Math.max(2, Math.floor((Math.max(w, h) - 1) / (1.27 * MM)));
    for (let i = 0; i < n; i++) {
      const at = (i - (n - 1) / 2) * 1.27 * MM;
      pins.push(long ? `M${cx + at} ${y - 3}v${h + 6}` : `M${x - 3} ${cy + at}h${w + 6}`);
    }
  }
  draw('path', { d: pins.join(''), stroke: '#b9bec2', 'stroke-width': sides === 4 ? 0.8 : 1.6 }, g);
  box(g, x, y, w, h, { rx: 0.4, fill: 'url(#plastic)', stroke: '#16181a', 'stroke-width': 0.4 });
  draw('circle', { cx: x + 2.4, cy: y + 2.4, r: 0.7, fill: '#15171a' }, g);
  // Marked by a laser: grey, not white.
  if (name) words(g, cx, cy + 1.4, name, Math.min(4.4, (1.35 * w) / name.length), { fill: '#9ba1a6' });
}

/** Tracks and vias below the lacquer: barely lighter than the board. The same for the same size. */
function copper(g, w, h) {
  let seed = Math.round(w * 7 + h * 13), d = '', holes = '';
  const next = most => { seed = (seed * 1103 + 12345) % 65536; return (seed / 65536) * most; };
  for (let i = 0; i < (w * h) / 900; i++) {
    const x = 8 + next(w - 16), y = 6 + next(h - 12), a = 4 + next(14), b = next(2) < 1 ? -4 : 4, c = next(16), side = x + b < 4 || x + b > w - 4 ? 0 : b;
    const down = Math.min(a, h - y - 5), more = Math.max(0, Math.min(c, h - y - down - 9));
    d += `M${x.toFixed(1)} ${y.toFixed(1)}v${down.toFixed(1)}l${side} ${side ? 4 : 0}v${more.toFixed(1)}`;
    holes += `M${x.toFixed(1)} ${y.toFixed(1)}h0`;
  }
  draw('path', { d, fill: 'none', stroke: '#fff', 'stroke-opacity': 0.055, 'stroke-width': 1 }, g);
  draw('path', { d: holes, stroke: '#fff', 'stroke-opacity': 0.13, 'stroke-width': 1.7, 'stroke-linecap': 'round' }, g);
}

/** A tinned wire with the light along its upper side. */
function lead(g, d) {
  draw('path', { d, fill: 'none', stroke: '#6f757a', 'stroke-width': 2.1, 'stroke-linejoin': 'round' }, g);
  draw('path', { d, fill: 'none', stroke: '#b3b8bb', 'stroke-width': 1.5, 'stroke-linejoin': 'round' }, g);
  draw('path', { d, fill: 'none', stroke: '#e6e8e9', 'stroke-width': 0.45, 'stroke-linejoin': 'round', transform: 'translate(-.25 -.3)' }, g);
}

/** A DIP case from above: legs that are wide at the case and narrow below, sloped long sides, the notch and the dot of pin 1. */
function moulded(part, g) {
  const [w, h] = part.size;
  for (const [x, y] of Object.values(part.pins)) {
    const up = y < h / 2, at = up ? 7 : h - 7, way = up ? -1 : 1;
    draw('path', { d: `M${x - 2.4} ${at}v${way * 3}h1.4v${way * 4}h2v${-way * 4}h1.4v${-way * 3}Z`, fill: '#a9aeb2', stroke: '#6f757a', 'stroke-width': 0.3 }, g);
    draw('path', { d: `M${x - 0.4} ${at}v${way * 6.6}`, stroke: '#e6e8e9', 'stroke-width': 0.6 }, g);
  }
  draw('rect', { class: 'case', x: 1, y: 6, width: w - 2, height: h - 12, rx: 0.5, fill: 'url(#mould)', stroke: '#0d0e0f', 'stroke-width': 0.4 }, g);
  draw('path', { d: `M1.6 8.2H${w - 1.6}M1.6 ${h - 8.2}H${w - 1.6}`, stroke: '#4d5154', 'stroke-width': 0.35 }, g);
  draw('path', { d: `M1 ${h / 2 - 3.2}a3.2 3.2 0 0 1 0 6.4Z`, fill: '#0e0f10', stroke: '#45494c', 'stroke-width': 0.3 }, g);
  draw('circle', { cx: 5.5, cy: h - 11, r: 1.1, fill: '#131415', stroke: '#45494c', 'stroke-width': 0.3 }, g);
}

/** The end of a pin that is soldered from the other side: a ring of tin and the square tip. */
function joint(g, x, y) {
  draw('circle', { cx: x, cy: y, r: 3.1, fill: '#c9ab5c' }, g);
  draw('circle', { cx: x, cy: y, r: 2.6, fill: '#b4b9bd', stroke: '#8c9297', 'stroke-width': 0.3 }, g);
  box(g, x - 1.2, y - 1.2, 2.4, 2.4, { rx: 0.3, fill: '#dde0e2', stroke: '#8c9297', 'stroke-width': 0.3 });
}

/** A trimmer: a blue block with a brass screw. */
function trimmer(g, x, y, size) {
  box(g, x, y, size, size, { rx: 0.6, fill: '#27508f', stroke: '#152c52', 'stroke-width': 0.5 });
  box(g, x, y, size, size, { rx: 0.6, fill: 'url(#sheen)' });
  const cx = x + size / 2, cy = y + size / 2, r = size * 0.24;
  draw('circle', { cx, cy, r, fill: '#b79c5c', stroke: '#5f4f24', 'stroke-width': 0.4 }, g);
  draw('circle', { cx, cy, r, fill: 'url(#glaze)' }, g);
  draw('path', { d: `M${cx - r} ${cy}h${2 * r}M${cx} ${cy - r}v${2 * r}`, stroke: '#7d6930', 'stroke-width': 0.9 }, g);
}

/** Resistors and capacitors: `[x, y, kind, upright]` in millimetres. */
function small(g, list) {
  for (const [x, y, kind = 'r', upright = false] of list) {
    const piece = draw('g', { transform: `translate(${x * MM} ${y * MM})${upright ? ' rotate(90)' : ''}` }, g);
    box(piece, -2.4, -1.2, 4.8, 2.4, { rx: 0.3, fill: '#d5d9dc' });
    box(piece, -1.4, -1.2, 2.8, 2.4, { fill: kind === 'c' ? '#b89368' : '#1d2023' });
  }
}

function socket(g, cx, top, kind, up) {
  // USB-C, micro, the square USB-B and mini: width and depth.
  const [w, h] = { c: [8.9, 7.3], b: [12, 16], mini: [7.7, 9.2] }[kind]?.map(size => size * MM) ?? [7.6 * MM, 5.6 * MM];
  const y = up ? top : top - h;
  box(g, cx - w / 2, y, w, h, { rx: kind === 'c' ? 2.5 : 1.2, fill: 'url(#shell)', stroke: '#757c83', 'stroke-width': 0.6 });
  // The lip at its mouth, the seam of the folded sheet, and the four feet in the board.
  box(g, cx - w / 2 - 0.5, up ? y : y + h - 1.4, w + 1, 1.4, { rx: 0.5, fill: '#d9dcde', stroke: '#757c83', 'stroke-width': 0.3, 'data-mouth': up ? '0 -1' : '0 1' });
  const inner = up ? y + h : y, way = up ? -1 : 1;
  draw('path', { d: `M${cx} ${inner}v${way * h * 0.55}M${cx - 3} ${inner + way * h * 0.55}h6`, fill: 'none', stroke: '#8a9198', 'stroke-width': 0.5 }, g);
  for (const side of [-1, 1]) for (const at of [0.2, 0.72]) box(g, cx + side * (w / 2 + 0.6) - 1, inner + way * h * at - 1.6, 2, 3.2, { rx: 0.8, fill: '#aeb3b7' });
}

function key(g, x, y, name) {
  for (const side of [-1, 1]) box(g, x + side * 8 - 1.4, y - 3.6, 2.8, 7.2, { fill: '#b9bec2' });
  box(g, x - 7, y - 5.5, 14, 11, { rx: 0.6, fill: 'url(#metal)', stroke: '#7b8289', 'stroke-width': 0.4 });
  draw('ellipse', { cx: x, cy: y, rx: 3.6, ry: 2.9, fill: '#1d2023', stroke: '#0d0f11', 'stroke-width': 0.4 }, g);
  words(g, x, y - 7, name, 3.8);
}

/** A radio module: its own small board, the metal lid, and the aerial as a folded track. */
export function radio(g, cx, top, { w, h, aerial, name }) {
  const x = cx - w / 2, edge = 0.75 * MM;
  box(g, x, top, w, h, { fill: '#141618', stroke: '#2c3034', 'stroke-width': 0.5 });
  const pads = [];
  for (let y = top + aerial + 3; y < top + h - 2; y += 1.27 * MM) pads.push(`M${x - 1} ${y}h2.6M${x + w + 1} ${y}h-2.6`);
  draw('path', { d: pads.join(''), stroke: '#b4b9bd', 'stroke-width': 2.6 }, g);
  // The aerial lies below the black lacquer, so it only shows as a shade.
  const low = top + aerial - 3, high = top + 2.4, step = (w - 9) / 11;
  let d = `M${x + 4.5} ${low + 3}V${high}`;
  for (let i = 1; i <= 11; i++) d += `h${step.toFixed(2)}V${i % 2 ? low : high}`;
  draw('path', { d, fill: 'none', stroke: '#4a4433', 'stroke-width': 1.7 }, g);
  const lid = { x: x + edge, y: top + aerial, w: w - 2 * edge, h: h - aerial - edge };
  box(g, lid.x, lid.y, lid.w, lid.h, { rx: 0.8, fill: 'url(#metal)', stroke: '#858b90', 'stroke-width': 0.5 });
  box(g, lid.x + 1.3, lid.y + 1.3, lid.w - 2.6, lid.h - 2.6, { rx: 0.5, fill: 'none', stroke: '#8d9398', 'stroke-opacity': 0.55, 'stroke-width': 0.4 });
  // The laser writes small and at the left, with a square code below.
  const size = Math.min(4.6, (1.35 * (lid.w - 9)) / name.length);
  words(g, lid.x + 4.5, lid.y + lid.h * 0.3, name, size, { class: 'print', 'text-anchor': 'start' });
  draw('path', { d: `M${lid.x + 4.5} ${lid.y + lid.h * 0.4}h${lid.w * 0.5}M${lid.x + 4.5} ${lid.y + lid.h * 0.47}h${lid.w * 0.38}`, stroke: '#6d7378', 'stroke-width': 0.9, 'stroke-dasharray': '2.6 .7 1.4 .7' }, g);
  let code = '';
  const [cx0, cy0] = [lid.x + lid.w - 13, lid.y + lid.h - 13];
  for (let i = 0; i < 64; i++) if ((i * 37 + (i >> 3) * 11) % 7 < 3) code += `M${cx0 + (i % 8)} ${cy0 + (i >> 3)}h1v1h-1z`;
  draw('path', { d: code, fill: '#6d7378' }, g);
}

const WROOM = { w: 18 * MM, h: 25.5 * MM, aerial: 6.2 * MM };
const MINI = { w: 13.2 * MM, h: 16.6 * MM, aerial: 5.2 * MM };

/** Everything on a board but its pins; `w` and `h` in millimetres. Answers where its LED is. */
export const BOARDS = {
  pico(g, w, h) {
    for (const x of [4.8, 16.2]) {
      for (const y of [2, h - 2]) draw('circle', { cx: x * MM, cy: y * MM, r: 1.05 * MM, fill: '#22271f', stroke: '#145c30', 'stroke-width': 0.8 }, g);
    }
    socket(g, (w * MM) / 2, -1.3 * MM, 'micro', true);
    // BOOTSEL: a white button in a metal frame.
    box(g, 8.1 * MM, 11 * MM, 3.4 * MM, 4.4 * MM, { rx: 1, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.5 });
    draw('circle', { cx: 9.8 * MM, cy: 13.2 * MM, r: 1 * MM, fill: '#f6f6f2', stroke: '#9ba1a6', 'stroke-width': 0.6 }, g);
    words(g, 9.8 * MM, 17.3 * MM, 'BOOTSEL', 4);
    chip(g, 13.4 * MM, 10.5 * MM, 7.5, 7.5, '');
    chip(g, 10.5 * MM, 27.5 * MM, 7 * MM, 7 * MM, 'RP2040');
    chip(g, 9 * MM, 20.6 * MM, 11, 8, '', 2);
    box(g, 8.9 * MM, 34 * MM, 3.2 * MM, 2.5 * MM, { rx: 1, fill: 'url(#metal)', stroke: '#7b8289', 'stroke-width': 0.5 });
    small(g, [[12.6, 19.4, 'c'], [12.6, 20.8, 'c'], [13.4, 13.5, 'c'], [7.6, 38, 'c'], [13.2, 38, 'c'], [10.5, 38.4, 'r'], [7.6, 9.4, 'r'], [13.2, 34.6, 'r', true]]);
    words(g, 10.5 * MM, 42.6 * MM, 'Pico', 7);
    for (const [i, name] of ['SWCLK', 'GND', 'SWDIO'].entries()) {
      const x = (7.96 + i * 2.54) * MM;
      draw('circle', { class: 'pad', cx: x, cy: (h - 1.6) * MM, r: 2.6 }, g).append(Object.assign(document.createElementNS('http://www.w3.org/2000/svg', 'title'), { textContent: name }));
    }
    words(g, 10.5 * MM, (h - 3.4) * MM, 'DEBUG', 4);
    return [6.6 * MM, 6.4 * MM];
  },
  esp32(g, w, h) {
    radio(g, (w * MM) / 2, 0.3 * MM, { ...WROOM, name: 'ESP32-WROOM-32' });
    chip(g, 9.6 * MM, 33.5 * MM, 5 * MM, 5 * MM, 'CP2102');
    regulator(g, 18.4 * MM, 33.5 * MM);
    small(g, [[9, 29, 'c'], [12, 29, 'c'], [15, 29, 'r'], [18, 29, 'r'], [9, 38.5, 'r'], [12, 38.5, 'r'], [15, 38.5, 'c'], [18.5, 38.5, 'c'], [13.8, 32, 'c', true], [13.8, 35, 'r', true]]);
    key(g, 8.2 * MM, (h - 6) * MM, 'EN');
    key(g, (w - 8.2) * MM, (h - 6) * MM, 'BOOT');
    socket(g, (w * MM) / 2, h * MM + 2, 'micro', false);
    lamp(g, 9 * MM, 41.5 * MM, '#e5342b');
    return [19 * MM, 41.5 * MM];
  },
  s3(g, w, h) {
    radio(g, (w * MM) / 2, 0.3 * MM, { ...WROOM, name: 'ESP32-S3-WROOM-1' });
    chip(g, 8.6 * MM, 34 * MM, 3 * MM, 3 * MM, '');
    regulator(g, 16.6 * MM, 34 * MM);
    small(g, [[8.5, 29, 'c'], [11.5, 29, 'c'], [14.5, 29, 'r'], [17.5, 29, 'r'], [8.5, 39, 'r'], [17, 39, 'r'], [12, 33, 'c', true], [12, 36, 'r', true], [12.7, 48.5, 'r', true]]);
    key(g, 7.6 * MM, 48.6 * MM, 'BOOT');
    key(g, (w - 7.6) * MM, 48.6 * MM, 'RST');
    for (const [x, name] of [[8.4, 'UART'], [w - 8.4, 'USB']]) {
      words(g, x * MM, (h - 7) * MM, name, 4.2);
      socket(g, x * MM, h * MM + 2, 'micro', false);
    }
    return pixel(g, 12.7 * MM, 42.5 * MM);
  },
  c3(g, w, h) {
    radio(g, (w * MM) / 2, 0.3 * MM, { ...MINI, name: 'ESP32-C3-MINI-1' });
    chip(g, 8.6 * MM, 21.5 * MM, 4 * MM, 4 * MM, '');
    regulator(g, 16.8 * MM, 21.5 * MM);
    small(g, [[8, 18.2, 'c'], [11, 18.2, 'c'], [14.4, 18.2, 'r'], [17.4, 18.2, 'r'], [8, 25.6, 'r'], [17, 25.6, 'c'], [12.7, 21.5, 'c', true]]);
    key(g, 7.4 * MM, 32 * MM, 'RST');
    key(g, (w - 7.4) * MM, 32 * MM, 'BOOT');
    socket(g, (w * MM) / 2, h * MM + 2, 'micro', false);
    return pixel(g, 12.7 * MM, 27.5 * MM);
  },
  c6(g, w, h) {
    radio(g, (w * MM) / 2, 0.3 * MM, { ...WROOM, name: 'ESP32-C6-WROOM-1' });
    chip(g, 8.6 * MM, 31 * MM, 3 * MM, 3 * MM, '');
    regulator(g, 17 * MM, 31 * MM);
    small(g, [[8, 27.6, 'c'], [11, 27.6, 'r'], [14.4, 27.6, 'c'], [17.4, 27.6, 'r']]);
    key(g, 7.6 * MM, 38.6 * MM, 'BOOT');
    key(g, (w - 7.6) * MM, 38.6 * MM, 'RST');
    for (const [x, name] of [[8.1, 'UART'], [w - 8.1, 'USB']]) {
      words(g, x * MM, (h - 7.4) * MM, name, 4.2);
      socket(g, x * MM, h * MM + 2, 'c', false);
    }
    return pixel(g, 12.7 * MM, 37.8 * MM);
  },
};

// The Pico W is the Pico with a radio where the lower parts were.
BOARDS.picow = (g, w, h) => {
  const led = BOARDS.pico(g, w, h);
  box(g, 6.4 * MM, 35.5 * MM, 8.2 * MM, 8 * MM, { rx: 1.5, fill: 'url(#metal)', stroke: '#7b8289', 'stroke-width': 0.6 });
  words(g, 10.5 * MM, 40.2 * MM, 'Pico W', 6, { class: 'print' });
  return led;
};

/** A XIAO: USB socket above, the lid of the radio with the chip's name, two keys and the LED. */
function xiao(g, w, h, name, led) {
  // Drawn a little small, so that the names beside it stay free.
  socket(draw('g', { transform: `translate(${(w * MM) / 2} ${-1.2 * MM}) scale(0.72)` }, g), 0, 0, 'c', true);
  box(g, 5.1 * MM, 8 * MM, 7.6 * MM, 7.6 * MM, { rx: 1.5, fill: 'url(#metal)', stroke: '#7b8289', 'stroke-width': 0.6 });
  words(g, (w * MM) / 2, 11.6 * MM, 'XIAO', 6, { class: 'print' });
  words(g, (w * MM) / 2, 14 * MM, name, 5, { class: 'print' });
  for (const [x, label] of [[6.8, 'R'], [w - 6.8, 'B']]) key(g, x * MM, 19 * MM, label);
  if (!led) return null;
  return [(w * MM) / 2, 6.3 * MM];
}
BOARDS.xiaoc3 = (g, w, h) => xiao(g, w, h, 'C3', false);
BOARDS.xiaos3 = (g, w, h) => xiao(g, w, h, 'S3', true);
BOARDS.xiaoc6 = (g, w, h) => xiao(g, w, h, 'C6', true);
/** The oldest XIAO: a lid without a radio below, two pads for the reset and three small LEDs. */
BOARDS.xiaosamd = (g, w, h) => {
  const middle = (w * MM) / 2;
  socket(draw('g', { transform: `translate(${middle} ${-1.2 * MM}) scale(0.72)` }, g), 0, 0, 'c', true);
  box(g, 3.9 * MM, 7.6 * MM, 10 * MM, 9.6 * MM, { rx: 1.5, fill: 'url(#metal)', stroke: '#7b8289', 'stroke-width': 0.6 });
  words(g, middle, 12 * MM, 'XIAO', 6, { class: 'print' });
  words(g, middle, 14.6 * MM, 'SAMD21', 4.4, { class: 'print' });
  for (const x of [w / 2 - 1.3, w / 2 + 1.3]) draw('circle', { cx: x * MM, cy: 19 * MM, r: 2.6, fill: '#d8b65a' }, g);
  lamp(g, middle - 8, 6.3 * MM, '#3f7fd6');
  lamp(g, middle + 8, 6.3 * MM, '#3f7fd6');
  return [middle, 6.3 * MM];
};
/** A female header seen from above, with a square hole at each place. */
function header(g, x, y, holes) {
  box(g, x - 4.8, y - 4.8, (holes - 1) * 9.6 + 9.6, 9.6, { rx: 0.8, fill: '#17191b', stroke: '#050606', 'stroke-width': 0.5 });
  for (let i = 0; i < holes; i++) box(g, x + i * 9.6 - 2.1, y - 2.1, 4.2, 4.2, { rx: 0.4, fill: '#050606', stroke: '#565c62', 'stroke-width': 0.7 });
}

/** The Arduino Zero: two USB sockets and the supply jack at the left, the chip turned by 45 degrees. */
BOARDS.zero = (g, w, h) => {
  const light = { fill: '#eef4f5' };
  for (const [x, y] of [[15.2, 2.5], [14, 50.8], [66, 17.8], [66, 45.7]]) draw('circle', { cx: x * MM, cy: y * MM, r: 1.6 * MM, fill: '#22271f', stroke: '#cdb06a', 'stroke-width': 1.4 }, g);
  // The native port comes first: the cable goes to the first socket drawn. Below it the port of the debugger.
  for (const [y, name] of [[50, 'NATIVE'], [112, 'PROG']]) {
    socket(draw('g', { transform: `translate(-3 ${y}) rotate(-90)` }, g), 0, 0, 'micro', true);
    words(g, 24, y + 1.5, name, 4.4, { ...light, 'text-anchor': 'start' });
  }
  // The supply jack.
  box(g, -6, 153, 54, 36, { rx: 2, fill: 'url(#plastic)', stroke: '#050606', 'stroke-width': 0.6 });
  box(g, -6, 156, 12, 30, { rx: 1, fill: '#0b0c0d' });
  draw('path', { d: 'M20 153v36M38 153v36', stroke: '#4d5154', 'stroke-width': 0.8 }, g);
  key(g, 46, 26, 'RESET');
  // The debugger with its crystal, and the regulator.
  chip(g, 66, 96, 26, 26, 'EDBG');
  crystal(g, 66, 126, 18, 8);
  regulator(g, 66, 160);
  chip(draw('g', { transform: 'translate(140 112) rotate(45)' }, g), 0, 0, 7 * MM, 7 * MM, 'SAMD21');
  crystal(g, 104, 122, 16, 7);
  small(g, [[26, 22, 'c'], [28.5, 22, 'c'], [31, 22, 'r'], [43.5, 25, 'c'], [43.5, 27, 'r'], [43.5, 34, 'c'], [30, 38, 'r'], [33, 38, 'c'], [36, 38, 'c'], [53, 36, 'r', true], [56, 36, 'c', true], [22, 36, 'r', true], [52, 45, 'c']]);
  words(g, 196, 82, 'ZERO', 17, { ...light, 'font-weight': 700, 'letter-spacing': 1.5 });
  // The LEDs of the serial port stay dark; the one of the supply is lit.
  for (const [y, name] of [[62, 'TX'], [72, 'RX']]) {
    lamp(g, 108, y, '#dfe3dc');
    words(g, 114, y + 1.5, name, 4.2, { ...light, 'text-anchor': 'start' });
  }
  lamp(g, 216, 106, '#3ad06a');
  words(g, 216, 115, 'ON', 4.2, light);
  words(g, 96, 49.5, 'L', 4.6, light);
  // The headers, each with its pin names beside it.
  header(g, 71.04, 9.6, 10);
  header(g, 172.8, 9.6, 8);
  header(g, 105.6, h * MM - 9.6, 8);
  header(g, 192, h * MM - 9.6, 6);
  box(g, 235.2, 81.6, 19.2, 28.8, { rx: 0.8, fill: '#17191b' });
  for (const x of [240, 249.6]) for (const y of [86.4, 96, 105.6]) joint(g, x, y);
  words(g, 244.8, 118, 'ICSP', 4.4, light);
  words(g, 158, 41, 'DIGITAL (PWM~)', 5, light);
  words(g, 139, 162, 'POWER', 5, light);
  words(g, 216, 162, 'ANALOG IN', 5, light);
  return [106, 48];
};
/** The Uno outline: two corners cut at the right. In pixels. */
BOARDS.zero.outline = 'M2 0H243.8L249.6 5.8V51.8L259.2 61.4V177.6L249.6 187.2V199.6Q249.6 201.6 247.6 201.6H2Q0 201.6 0 199.6V2Q0 0 2 0Z';
/** The names of its pins, upright beside the headers: the drawing's own, as the holes are in rows. */
BOARDS.zero.pins = (g, part) => {
  const name = (x, y, text, anchor) => words(g, x + 1.6, y, text, 4.6, { fill: '#eef4f5', transform: `rotate(-90 ${x + 1.6} ${y})`, 'text-anchor': anchor });
  for (const [pin, [x, y]] of Object.entries(part.pins)) {
    // The ICSP header carries only its own name.
    const icsp = y > 20 && y < part.size[1] - 20;
    if (!icsp) name(x, y < 20 ? y + 6.5 : y - 6.5, pin.replace(/\.\d$/, ''), y < 20 ? 'end' : 'start');
    draw('title', {}, draw('circle', { cx: x, cy: y, r: 3.6, fill: 'transparent' }, g), pin);
  }
  name(96, part.size[1] - 16.1, 'ATN', 'start');
};
/** The Arduino Uno R3: the square USB socket and the supply jack at the left, the controller in its socket. */
BOARDS.uno = (g, w, h) => {
  const light = { fill: '#eef4f5' };
  for (const [x, y] of [[15.2, 2.5], [14, 50.8], [66, 17.8], [66, 45.7]]) draw('circle', { cx: x * MM, cy: y * MM, r: 1.6 * MM, fill: '#22271f', stroke: '#cdb06a', 'stroke-width': 1.4 }, g);
  socket(draw('g', { transform: 'translate(-23 58) rotate(-90)' }, g), 0, 0, 'b', true);
  box(g, -8, 153, 56, 36, { rx: 2, fill: 'url(#plastic)', stroke: '#050606', 'stroke-width': 0.6 });
  box(g, -8, 156, 12, 30, { rx: 1, fill: '#0b0c0d' });
  draw('path', { d: 'M20 153v36M38 153v36', stroke: '#4d5154', 'stroke-width': 0.8 }, g);
  key(g, 30, 17, 'RESET');
  // The USB converter with its programming pads, the crystals and the regulator.
  chip(g, 66, 66, 5 * MM, 5 * MM, '16U2');
  for (const x of [56, 66, 76]) for (const y of [36, 45]) joint(g, x, y);
  crystal(g, 66, 91, 16, 7);
  regulator(g, 66, 132, '1117 5.0');
  // The controller, a DIP-28 in its socket: fourteen legs a side, the notch at the left.
  box(g, 106, 122, 142, 36, { rx: 1.5, fill: '#17191b', stroke: '#050606', 'stroke-width': 0.6 });
  for (let i = 0; i < 14; i++) for (const y of [126, 149]) box(g, 113.4 + i * 9.6, y, 3.6, 5, { fill: '#c9ced2' });
  box(g, 110, 130.5, 134, 19, { rx: 1, fill: 'url(#plastic)', stroke: '#050606', 'stroke-width': 0.5 });
  draw('path', { d: 'M110 136a4 4 0 0 1 0 8z', fill: '#050606' }, g);
  words(g, 177, 142, 'ATMEGA328P', 6, { fill: '#b8bec3' });
  crystal(g, 120, 108, 26, 10);
  small(g, [[15, 24, 'c'], [19, 24, 'r'], [23, 24, 'c'], [25, 28, 'r', true], [40, 30, 'c'], [43, 30, 'r'], [46, 30, 'c'], [49, 30, 'r'], [25, 33, 'c', true]]);
  words(g, 184, 89, 'UNO', 24, { ...light, 'font-weight': 700, 'letter-spacing': 2 });
  for (const [y, name] of [[62, 'TX'], [72, 'RX']]) {
    lamp(g, 108, y, '#dfe3dc');
    words(g, 114, y + 1.5, name, 4.2, { ...light, 'text-anchor': 'start' });
  }
  lamp(g, 222, 70, '#3ad06a');
  words(g, 222, 79, 'ON', 4.2, light);
  words(g, 96, 49.5, 'L', 4.6, light);
  header(g, 71.04, 9.6, 10);
  header(g, 172.8, 9.6, 8);
  header(g, 105.6, h * MM - 9.6, 8);
  header(g, 192, h * MM - 9.6, 6);
  box(g, 235.2, 81.6, 19.2, 28.8, { rx: 0.8, fill: '#17191b' });
  for (const x of [240, 249.6]) for (const y of [86.4, 96, 105.6]) joint(g, x, y);
  words(g, 244.8, 118, 'ICSP', 4.4, light);
  words(g, 158, 41, 'DIGITAL (PWM~)', 5, light);
  words(g, 139, 169, 'POWER', 5, light);
  words(g, 216, 169, 'ANALOG IN', 5, light);
  return [106, 48];
};
BOARDS.uno.outline = BOARDS.zero.outline;
BOARDS.uno.pins = (g, part) => {
  const name = (x, y, text, anchor) => words(g, x + 1.6, y, text, 4.6, { fill: '#eef4f5', transform: `rotate(-90 ${x + 1.6} ${y})`, 'text-anchor': anchor });
  const other = { 'A4.2': 'SDA', 'A5.2': 'SCL' };
  for (const [pin, [x, y]] of Object.entries(part.pins)) {
    name(x, y < 20 ? y + 6.5 : y - 6.5, other[pin] ?? pin.replace(/\.\d$/, ''), y < 20 ? 'end' : 'start');
    draw('title', {}, draw('circle', { cx: x, cy: y, r: 3.6, fill: 'transparent' }, g), pin);
  }
};
/** The Arduino Nano: the mini USB socket at the upper end, the controller turned by 45 degrees. */
BOARDS.nano = (g, w, h) => {
  const middle = (w * MM) / 2, light = { fill: '#eef4f5' };
  for (const x of [1.6, w - 1.6]) for (const y of [1.6, h - 1.6]) draw('circle', { cx: x * MM, cy: y * MM, r: 0.8 * MM, fill: '#22271f', stroke: '#cdb06a', 'stroke-width': 1 }, g);
  socket(g, middle, -1.2 * MM, 'mini', true);
  chip(draw('g', { transform: `translate(${middle} 66) rotate(45)` }, g), 0, 0, 5.8 * MM, 5.8 * MM, '328P');
  crystal(g, middle, 40, 16, 6);
  key(g, middle, 103, 'RST');
  for (const [x, name] of [[27, 'TX'], [41, 'RX']]) {
    lamp(g, x, 114, '#dfe3dc');
    words(g, x, 120, name, 3.6, light);
  }
  lamp(g, 41, 127, '#3ad06a');
  words(g, 41, 133, 'ON', 3.6, light);
  words(g, 27, 133, 'L', 3.6, light);
  words(g, middle, 145, 'NANO', 9, { ...light, 'font-weight': 700, 'letter-spacing': 1 });
  // The ICSP header at the far end.
  box(g, middle - 14.4, 147.8, 28.8, 19.2, { rx: 0.8, fill: '#17191b' });
  for (const x of [-9.6, 0, 9.6]) for (const y of [152.6, 162.2]) joint(g, middle + x, y);
  return [27, 127];
};
/** The names as the board prints them, beside the pins inside the two rows. */
BOARDS.nano.pins = (g, part) => {
  const printed = { 0: 'RX0', 1: 'TX1', '3.3V': '3V3', AREF: 'REF', RESET: 'RST' };
  for (const [pin, [x, y]] of Object.entries(part.pins)) {
    const plain = pin.replace(/\.\d$/, ''), left = x < part.size[0] / 2;
    joint(g, x, y);
    draw('title', {}, g.lastChild, pin);
    words(g, left ? x + 4.6 : x - 4.6, y + 1.5, printed[plain] ?? (/^\d+$/.test(plain) ? `D${plain}` : plain), 4.2, { fill: '#eef4f5', 'text-anchor': left ? 'start' : 'end' });
  }
};
BOARDS.rust = (g, w, h) => {
  socket(g, (w * MM) / 2, -1.2 * MM, 'c', true);
  radio(g, (w * MM) / 2, (h - 17) * MM, { ...MINI, name: 'ESP32-C3-MINI-1' });
  regulator(g, (w / 2) * MM, 13 * MM);
  words(g, (w * MM) / 2, 24 * MM, 'RUST-1', 6, { class: 'print' });
  return [12 * MM, 29 * MM];
};

/** An oscillator crystal in its can. */
function crystal(g, x, y, w, h) {
  box(g, x - w / 2, y - h / 2, w, h, { rx: Math.min(w, h) / 2, fill: 'url(#metal)', stroke: '#757c83', 'stroke-width': 0.5 });
}

/** The four pins of the debug port at the lower end. */
function debugPort(g, w, h, names) {
  names.split(' ').forEach((name, i) => {
    const x = (w * MM) / 2 + (i - 1.5) * 9.6;
    joint(g, x, h * MM - 5);
    draw('title', {}, g.lastChild, name);
    words(g, x, h * MM - 10, name, 3.2);
  });
}

BOARDS.bluepill = (g, w, h) => {
  const middle = (w * MM) / 2;
  socket(g, middle, -1.2 * MM, 'micro', true);
  // Two rows of three pins with a yellow cap each: BOOT0 and BOOT1.
  for (const [i, name] of ['BOOT0', 'BOOT1'].entries()) {
    const y = (9.6 + i * 2.8) * MM;
    box(g, middle - 14.4, y - 4.4, 28.8, 8.8, { rx: 0.6, fill: '#1b1d20' });
    box(g, middle - 14.4, y - 4.8, 19.2, 9.6, { rx: 1, fill: '#e3b51f', stroke: '#9c7a10', 'stroke-width': 0.5 });
    box(g, middle + 8.4, y - 1.2, 2.4, 2.4, { fill: '#cdb06a' });
  }
  words(g, middle, 7.3 * MM, 'BOOT', 3.6);
  const turned = draw('g', { transform: `translate(${middle} ${23.5 * MM}) rotate(45)` }, g);
  chip(turned, 0, 0, 7 * MM, 7 * MM, 'STM32F103');
  crystal(g, middle, 32.4 * MM, 9 * MM * 0.8, 3.4 * MM);
  words(g, middle, 32.8 * MM, '8.000', 3.6, { fill: '#5d646b' });
  crystal(g, middle + 12, 36.6 * MM, 5.5 * MM * 0.8, 1.6 * MM);
  small(g, [[8.4, 16.2, 'c'], [14.6, 16.2, 'c'], [8, 30, 'c'], [15, 30, 'c'], [8.2, 35.6, 'r'], [8.2, 37.4, 'c'], [14.8, 39, 'r']]);
  key(g, middle, 42.6 * MM, 'RESET');
  debugPort(g, w, h, '3V3 DIO CLK GND');
  lamp(g, middle - 12, 46 * MM, '#e5342b');
  return [middle + 12, 46 * MM];
};
BOARDS.blackpill = (g, w, h) => {
  const middle = (w * MM) / 2;
  socket(draw('g', { transform: `translate(${middle} ${-1.2 * MM}) scale(0.85)` }, g), 0, 0, 'c', true);
  chip(g, middle, 21.5 * MM, 7 * MM, 7 * MM, 'STM32F411');
  crystal(g, middle - 9, 14.4 * MM, 3.2 * MM, 2.5 * MM);
  crystal(g, middle + 9, 14.4 * MM, 3.2 * MM, 1.5 * MM);
  chip(g, middle, 10.2 * MM, 11, 6, '', 2);
  small(g, [[7.4, 27.2, 'c'], [10.4, 27.2, 'c'], [13.4, 27.2, 'r'], [7.4, 29, 'r'], [13.4, 29, 'c']]);
  key(g, middle, 32.4 * MM, 'NRST');
  key(g, middle, 37.4 * MM, 'BOOT0');
  key(g, middle, 42.4 * MM, 'KEY');
  debugPort(g, w, h, '3V3 DIO SCK GND');
  lamp(g, middle - 12, 46 * MM, '#e5342b');
  return [middle + 12, 46 * MM];
};

/** A voltage regulator with its wide cooling tab. */
function regulator(g, cx, cy, name = '1117 3.3') {
  draw('path', { d: `M${cx - 8} ${cy + 8}v5M${cx} ${cy + 8}v5M${cx + 8} ${cy + 8}v5M${cx - 5} ${cy - 10}h10`, stroke: '#c9ced2', 'stroke-width': 3 }, g);
  box(g, cx - 12, cy - 6.5, 24, 13.2, { rx: 0.5, fill: 'url(#plastic)', stroke: '#16181a', 'stroke-width': 0.4 });
  words(g, cx, cy + 1.6, name, 3.8, { fill: '#9ba1a6' });
}

function lamp(g, x, y, fill) {
  box(g, x - 3, y - 1.6, 6, 3.2, { rx: 0.4, fill: '#d5d9dc' });
  return box(g, x - 1.8, y - 1.6, 3.6, 3.2, { fill });
}

/** The addressable LED of the newer boards. */
function pixel(g, x, y) {
  box(g, x - 6.5, y - 6.5, 13, 13, { rx: 1, fill: '#f1f1ec', stroke: '#9aa1a9', 'stroke-width': 0.5 });
  draw('circle', { cx: x, cy: y, r: 4.8, fill: '#dcded8', stroke: '#b9bdb6', 'stroke-width': 0.5 }, g);
  return [x, y];
}

/** Names too long for the drawing. */
const SHORT = { ADC_VREF: 'VREF', '3V3_EN': 'EN' };
const BANDS = ['#1b1b1b', '#7a4a21', '#d12f2f', '#ea8a1d', '#f1d32b', '#2f9e44', '#2f62d9', '#8a4fd3', '#8d8d8d', '#f4f4f4'];

/** The pads of a small board with their names: below or above them, beside them towards the middle. */
function pads(part, g, names) {
  const [w, h] = part.size;
  for (const [name, [x, y]] of Object.entries(part.pins)) {
    draw('circle', { class: 'pad', cx: x, cy: y, r: 2.8 }, g);
    draw('circle', { cx: x, cy: y, r: 1.3, fill: '#b9bfc4' }, g);
    const text = name.replace(/\.\d$/, ''), light = { fill: '#e8ecf0' };
    if (names === 'above') { if (y > h / 2) words(g, x, y - 4.6, text, text.length > 4 ? 2.6 : 3.2, light); }
    else if (names === 'inside') words(g, x, y < h / 2 ? y + 7.2 : y - 4.6, text, 3.6, light);
    else words(g, x < w / 2 ? x + 4.4 : x - 4.4, y + 1.4, text, names === 'small' ? 3.4 : 4.2, { ...light, 'text-anchor': x < w / 2 ? 'start' : 'end' });
  }
}
function plate(part, g, fill, names) {
  const [width, height] = part.size;
  draw('rect', { width, height, rx: 3, fill, stroke: '#0c0e10', 'stroke-width': 0.6 }, g);
  pads(part, g, names);
}
/** Small light text for what a part does now. */
function reading(g, x, y) {
  const text = words(g, x, y, '', 5);
  text.style.fill = '#beebff';
  return text;
}

/** Three colour rings of a resistor: two digits and the number of zeros. */
export function bands(value) {
  const [, number, factor] = String(value ?? '1000').match(/^\s*([\d.]+)\s*([kM]?)/) ?? [];
  const ohms = Number(number) * ({ k: 1e3, M: 1e6 }[factor] ?? 1);
  if (!(ohms >= 10)) return [];
  const zeros = Math.floor(Math.log10(ohms) + 1e-9) - 1, digits = Math.round(ohms / 10 ** zeros);
  return [Math.floor(digits / 10), digits % 10, zeros].map(d => BANDS[d] ?? BANDS[9]);
}

// ---------------------------------------------------------------- characters of a text display

// Seven rows of five dots for each character from 0x20 to 0x7E, a base-32 digit to a row.
const FONT = [
  '0000000 4444404 aaa0000 aavavaa 4fke5u4 op248j3 cik8lid c480000',
  '2488842 8422248 04lel40 044v440 0000c48 000v000 00000cc 01248g0',
  'ehjlphe 4c4444e eh1248v v2421he 26aiv22 vgu11he 68guhhe v124888',
  'ehhehhe ehhf12c 0cc0cc0 0cc0c48 248g842 00v0v00 8421248 eh12404',
  'eh1dlle ehhhvhh uhhuhhu ehggghe sihhhis vgguggv vgguggg ehgnhhf',
  'hhhvhhh e44444e 72222ic hikokih ggggggv hrllhhh hhpljhh ehhhhhe',
  'uhhuggg ehhhlid uhhukih fgge11u v444444 hhhhhhe hhhhha4 hhhllla',
  'hha4ahh hhha444 v1248gv e88888e 0g84210 e22222e 4ah0000 000000v',
  '8420000 00e1fhf ggmphhu 00egghe 11djhhf 00ehvge 698s888 0fhhf1e',
  'ggmphhh 40c444e 20622ic ggikoki c44444e 00qllhh 00mphhh 00ehhhe',
  '00uhugg 00djf11 00mpggg 00ege1u 88s8896 00hhhjd 00hhha4 00hhlla',
  '00ha4ah 00hhf1e 00v248v 2448442 4444444 8442448 042v240',
].join(' ').split(' ');
// Left arrow, degree sign and full block have places of their own.
const OTHERS = { 0x7f: '048v840', 0xdf: 'ciic000', 0xff: 'vvvvvvvv' };
const SIGNS = { 0x7e: '\u2192', 0x7f: '\u2190', 0xdf: '\u00b0', 0xff: '\u2588' };

/** Eight rows of a character, bit 4 at the left. Codes 0 to 15 are the eight that the program draws. */
export function lcdRows(code, glyphs = []) {
  if (code < 16) return Array.from({ length: 8 }, (_, i) => (glyphs[code % 8]?.[i] ?? 0) & 31);
  const rows = OTHERS[code] ?? FONT[code - 32] ?? '';
  return Array.from({ length: 8 }, (_, i) => (i < rows.length ? parseInt(rows[i], 32) : 0));
}

/** Dots of one character as one SVG path. */
function dots(rows, x, y) {
  let d = '';
  rows.forEach((row, r) => {
    for (let c = 0; c < 5; c++) if (row & (16 >> c)) d += `M${(x + c * 2.5).toFixed(1)} ${(y + r * 2.8).toFixed(1)}h2.3v2.6h-2.3z`;
  });
  return d;
}

// ---------------------------------------------------------------- shapes

/** The pins of a board from above: soldered headers, or the gold half holes of the Pico. */
function pins(g, part, header) {
  const [w, h] = part.size, radio = { esp32: WROOM, s3: WROOM, c6: WROOM }[part.look];
  for (const [name, [x, y]] of Object.entries(part.pins)) {
    const left = x < w / 2;
    if (header) joint(g, x, y);
    else {
      // Half holes at the rim of the Pico, so that it can be soldered flat.
      box(g, left ? 0 : x - 2, y - 3, left ? x + 2 : w - x + 2, 6, { fill: '#cdb06a' });
      draw('circle', { cx: x, cy: y, r: 3.1, fill: '#cdb06a' }, g);
      draw('circle', { cx: x, cy: y, r: 1.9, fill: '#2b2b27' }, g);
    }
    draw('title', {}, g.lastChild, name);
    // Beside a wide radio module there is no room for a name.
    if (radio && y < 0.3 * MM + radio.h + 3 && y < h) continue;
    draw('text', { class: 'pin tight', x: x + (left ? 4.6 : -4.6), y: y + 1.4, 'text-anchor': left ? 'start' : 'end' }, g, SHORT[name] ?? name.split('.')[0]);
  }
}

/** A small board with its pins, named beside them. `from` and `x` leave room for what sticks out at the left. */
function board(part, g, look, w, h, from = 0, x = 0) {
  const left = from || x, short = Object.keys(part.pins).every(name => name.length < 5);
  draw('rect', { class: `pcb ${look}`, x: left, width: w - left, height: h, rx: 1.5 }, g);
  copper(draw('g', { transform: `translate(${left} 0)` }, g), w - left, h);
  for (const [name, [px, py]] of Object.entries(part.pins)) {
    const below = py > h - 2, beside = px > w / 2;
    // An angled header: its black block on the board, the gold pins over the edge.
    const edge = beside ? w - 7 : left + 2;
    if (below) {
      box(g, px - 4.8, h - 7, 9.6, 5, { fill: '#1b1d20' });
      draw('path', { d: `M${px} ${h - 9}V${Math.max(py, h + 3)}`, stroke: '#cdb06a', 'stroke-width': 2 }, g);
    } else {
      box(g, edge, py - 4.8, 5, 9.6, { fill: '#1b1d20' });
      draw('path', { d: beside ? `M${w - 9} ${py}H${Math.max(px, w + 3)}` : `M${left + 9} ${py}H${Math.min(px, left - 3)}`, stroke: '#cdb06a', 'stroke-width': 2 }, g);
    }
    if (below && short) words(g, px, h - 10.5, name, 3.4);
    else if (below) words(g, px + 1.4, h - 10.5, name, 4, { transform: `rotate(-90 ${px + 1.4} ${h - 10.5})`, 'text-anchor': 'start' });
    else words(g, beside ? w - 11 : left + 11, py + 1.6, name, 4.6, { 'text-anchor': beside ? 'end' : 'start' });
  }
}

/** The colour of a lamp in a case. `gain`: lamps that take turns look brighter than their mean. */
function glowing(state, dark, gain = 1) {
  const { level, rgb } = ledLight({ ...state, light: Math.min(1, (state.light ?? 0) * gain) });
  return level > 0.05 ? `color-mix(in srgb, rgb(${rgb.join(' ')}) ${Math.round(100 * level)}%, ${dark})` : dark;
}

/**
 * A sensor module with a comparator and the threshold it was set to, leaving the left end for the
 * sensor. Answers how it follows the state; `say` words what the sensor reads.
 */
function comparator(part, g, look, say) {
  const [w] = part.size;
  board(part, g, look, w, 62, 0);
  chip(g, w - 76, 32, 22, 16, 'LM393', 2);
  trimmer(g, w - 110, 18, 20);
  small(g, [[(w - 60) / MM, 5, 'r'], [(w - 60) / MM, 6.6, 'c'], [(w - 92) / MM, 13.4, 'r']]);
  const lit = lamp(g, w - 48, 48, '#dfe3dc');
  const read = draw('text', { class: 'sound', x: w - 76, y: 55, 'text-anchor': 'middle' }, g);
  return ({ state }) => {
    lit.setAttribute('fill', state.detected ? '#4ade80' : '#dfe3dc');
    read.textContent = say(state);
  };
}

/** Dark letters on a light symbol, whatever the drawing's own colour of text is. */
const ink = element => { element.style.fill = '#2c3138'; };

/** What each shape looks like. Answers how it follows the state of its part. */
export const SHAPES = {
  controller(part, g) {
    // The Pico and the XIAO boards have half holes at the rim instead of headers.
    const [w, h] = part.size, pico = /^(pico|xiao)/.test(part.look);
    const { outline, pins: named } = BOARDS[part.look];
    if (outline) draw('path', { class: `pcb ${part.look}`, d: outline }, g);
    else draw('rect', { class: `pcb ${part.look}`, width: w, height: h, rx: pico ? 1.5 : 2 }, g);
    copper(g, w, h);
    // A board without an LED answers no place for one.
    const spot = BOARDS[part.look](g, w / MM, h / MM), [x, y] = spot ?? [0, 0];
    const glow = draw('circle', { class: 'glow', cx: x, cy: y, r: 8, opacity: 0 }, g);
    const plain = part.look !== 's3' && part.look !== 'c3' && part.look !== 'c6';
    const light = !spot ? null : plain ? lamp(g, x, y, '#dfe3dc') : draw('circle', { cx: x, cy: y, r: 3.4, fill: '#dfe3dc', opacity: 0 }, g);
    if (named) named(g, part);
    else pins(g, part, !pico);
    return ({ onboard }) => {
      if (!onboard || !light) return;
      const { level, rgb } = ledLight(onboard), on = level > 0.02;
      const shine = on ? `rgb(${rgb.join(' ')})` : '#dfe3dc';
      light.setAttribute('fill', shine);
      if (!plain) light.setAttribute('opacity', on ? (0.4 + 0.6 * level).toFixed(2) : 0);
      glow.setAttribute('fill', shine);
      glow.setAttribute('opacity', on ? (0.3 + 0.6 * level).toFixed(2) : 0);
    };
  },
  stepper(part, g) {
    const [w] = part.size, middle = w / 2, frame = w - 2;
    for (const [x, y] of Object.values(part.pins)) box(g, x - 1.4, w - 4, 2.8, y - w + 6, { fill: '#c9ced2' });
    draw('rect', { class: 'case', x: 1, y: 1, width: frame, height: frame, rx: w * 0.07, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 1 }, g);
    for (const x of [0.14, 0.86]) for (const y of [0.14, 0.86]) draw('circle', { cx: x * w, cy: y * w, r: w * 0.042, fill: '#15171a', stroke: '#858b90', 'stroke-width': 0.6 }, g);
    draw('circle', { cx: middle, cy: middle, r: w * 0.335, fill: 'url(#metal)', stroke: '#858b90', 'stroke-width': Math.max(0.6, w * 0.008) }, g);
    draw('circle', { cx: middle, cy: middle, r: w * 0.13, fill: '#2b2f34', stroke: '#101214', 'stroke-width': 0.6 }, g);
    const shaft = draw('g', {}, g);
    // The flat of the shaft shows where it stands.
    const r = w * 0.075;
    draw('path', { d: `M${middle - r * 0.6} ${middle - r * 0.8}h${r * 1.2}A${r} ${r} 0 1 1 ${middle - r * 0.6} ${middle - r * 0.8}Z`, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.6 }, shaft);
    draw('path', { d: `M${middle} ${middle - r * 0.7}V${middle + r * 0.2}`, stroke: '#1c2024', 'stroke-width': Math.max(1, w * 0.012), 'stroke-linecap': 'round' }, shaft);
    const wanted = String(part.attrs.arrow ?? '');
    if (wanted) draw('path', { class: 'arrow', d: `M${middle} ${middle - w * 0.33}l${w * 0.045} ${w * 0.08}h${-w * 0.09}Z`, fill: colour(wanted, LENS.orange) }, shaft);
    const [out, into] = String(part.attrs.gearRatio ?? '1:1').split(':').map(Number);
    const turn = 200 * (out > 0 && into > 0 ? out / into : 1);
    const show = String(part.attrs.display ?? 'steps');
    const read = draw('text', { class: 'sound', x: middle, y: middle - w * 0.38, 'text-anchor': 'middle' }, g);
    for (const [name, [x]] of Object.entries(part.pins)) ink(words(g, x, w - 8, name, 4.2));
    ink(read);
    read.style.fontSize = `${Math.max(7, w * 0.07)}px`;
    return ({ state }) => {
      const steps = state.steps ?? 0, degrees = (((steps * 360) / turn) % 360 + 360) % 360;
      shaft.setAttribute('transform', `rotate(${degrees.toFixed(2)} ${middle} ${middle})`);
      read.textContent = show === 'none' || !Number.isFinite(state.steps) ? '' : show === 'angle' ? `${Math.round(degrees) % 360}°` : `${Math.round(steps)} steps`;
    };
  },
  a4988(part, g) {
    const [w, h] = part.size;
    draw('rect', { class: 'pcb esp32', width: w, height: h, rx: 2 }, g);
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      if (name === 'GND') continue;
      const left = x < w / 2;
      joint(g, x, y);
      words(g, x + (left ? 4 : -4), y + 1.4, name.split('.')[0], 3.8, { fill: '#fff', 'text-anchor': left ? 'start' : 'end' });
    }
    chip(g, w / 2 + 1, h / 2 + 2, 15, 15, 'A4988');
    draw('circle', { cx: w / 2 + 1, cy: 16, r: 5, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.6 }, g);
    draw('path', { d: `M${w / 2 - 2} 16h6`, stroke: '#4a5057', 'stroke-width': 1.2 }, g);
    const lit = lamp(g, w / 2 + 1, h - 12, '#dfe3dc');
    return ({ state }) => lit.setAttribute('fill', state.on ? '#4ade80' : '#dfe3dc');
  },
  irreceiver(part, g) {
    board(part, g, 'black', 48, 62);
    // The dome that looks at the remote.
    box(g, 9, 5, 30, 34, { rx: 3, fill: 'url(#plastic)', stroke: '#050606' });
    draw('circle', { cx: 24, cy: 20, r: 9, fill: 'url(#round)' }, g);
    draw('circle', { cx: 24, cy: 20, r: 9, fill: 'url(#gloss)' }, g);
    const lit = lamp(g, 43.4, 9, '#dfe3dc');
    const read = draw('text', { class: 'sound', x: 24, y: 23, 'text-anchor': 'middle' }, g);
    let seen = 0, timer;
    return ({ state }) => {
      read.textContent = Number.isInteger(state.command) ? String(state.command) : '';
      // The lamp flashes once for each frame.
      if ((state.frames ?? 0) <= seen) { seen = state.frames ?? 0; return; }
      seen = state.frames;
      lit.setAttribute('fill', '#ff5a4d');
      clearTimeout(timer);
      timer = setTimeout(() => lit.setAttribute('fill', '#dfe3dc'), 200);
    };
  },
  irremote(part, g) {
    const [w, h] = part.size;
    draw('rect', { class: 'case', width: w, height: h, rx: 12, fill: '#191b1e' }, g);
    box(g, w / 2 - 9, 6, 18, 8, { rx: 3, fill: '#3d1f2b' });
    const caps = REMOTE_KEYS.map((name, i) => {
      // Power, Menu and Test fill the first row; C stands beside 0 and Minus.
      const x = 28 + (i % 3) * 37, y = 38 + Math.floor(i / 3) * 37;
      const key = draw('g', { class: 'pad-key' }, g);
      draw('circle', { class: 'case keyface', cx: x, cy: y, r: 14, fill: name === 'Power' ? '#b52f28' : '#3a3f45' }, key);
      const sign = { Plus: '+', Minus: '\u2212', Previous: '\u23ee', Next: '\u23ed', Play: '\u23ef', Back: '\u21a9', Power: '\u23fb' }[name] ?? name;
      words(key, x, y + 3.5, sign, name.length > 1 && sign === name ? 8.5 : 11, { fill: '#fff' });
      return { key, name };
    });
    return Object.assign(() => {}, { caps });
  },
  scale(part, g) {
    const [w] = part.size;
    // The load cell: a bar with its two bores, fixed at one end and loaded at the other.
    box(g, 6, 20, w - 12, 30, { rx: 2, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.8 });
    for (const x of [w / 2 - 14, w / 2 + 14]) draw('circle', { cx: x, cy: 35, r: 9, fill: '#565d64' }, g);
    box(g, w / 2 - 14, 31, 28, 8, { fill: '#565d64' });
    for (const x of [18, w - 18]) draw('circle', { cx: x, cy: 35, r: 3.4, fill: '#3a4046' }, g);
    const plate = box(g, w - 62, 8, 56, 8, { rx: 2, fill: '#8f969d' });
    for (const [i, color] of ['#c8322b', '#1c2024', '#f4f4f0', '#2f9e44'].entries()) {
      draw('path', { d: `M${w / 2 - 12 + 8 * i} 50C${w / 2 - 12 + 8 * i} 64 ${part.pins.VCC[0] + 9.6 * i} 58 ${part.pins.VCC[0] + 9.6 * i} 78`, fill: 'none', stroke: color, 'stroke-width': 1.6 }, g);
    }
    const lower = draw('g', { transform: 'translate(44 72)' }, g);
    board({ size: [76, 62], pins: Object.fromEntries(Object.entries(part.pins).map(([name, [x, y]]) => [name, [x - 44, y - 72]])) }, lower, 'pico', 76, 62);
    chip(lower, 38, 20, 30, 18, 'HX711', 2);
    const read = draw('text', { class: 'sound', x: 38, y: 38, 'text-anchor': 'middle' }, lower);
    return ({ state }) => {
      plate.setAttribute('y', 8 + 4 * Math.min(1, (state.load ?? 0) / part.range));
      read.textContent = Number.isFinite(state.load) ? `${state.load} kg` : '';
    };
  },
  led(part, g) {
    const color = colour(part.attrs.color, LENS.red);
    const flipped = part.pins.A[0] < part.pins.C[0];
    const a = part.pins.A[0], bend = flipped ? -3 : 3;
    // The longer leg is the plus side and has a kink.
    lead(g, `M${part.pins.C[0]} 31V42M${a} 31v3l${bend} 3l${-bend} 3V42`);
    const glow = draw('circle', { cx: 20, cy: 16, r: 20, fill: color, opacity: 0 }, g);
    glow.classList.add('glow');
    // 5 mm of epoxy: you see through it, darker towards its sides.
    const dome = 'M10.6 28V13.4a9.4 9.4 0 0 1 18.8 0V28Z', rim = 'M9.2 28h21.6v2.6a.9 .9 0 0 1 -.9 .9H10.1a.9 .9 0 0 1 -.9 -.9Z';
    draw('path', { d: dome, fill: `color-mix(in srgb, ${color} 72%, #1a1a1a)`, 'fill-opacity': 0.62 }, g);
    // The cup that holds the chip, the post beside it, and the wire between them.
    const mirror = flipped ? 'translate(40 0) scale(-1 1)' : '';
    draw('path', { d: 'M14.4 28V19.4l-.8-3.6h5.6l-1 3.6V28ZM22.8 28V17h1.9v11Z', fill: '#8d9094', 'fill-opacity': 0.42, transform: mirror }, g);
    draw('path', { d: 'M16.6 15.6q3 -3 6.8 1.4', fill: 'none', stroke: '#d9c79a', 'stroke-opacity': 0.6, 'stroke-width': 0.35, transform: mirror }, g);
    draw('path', { d: rim, fill: `color-mix(in srgb, ${color} 62%, #161616)`, 'fill-opacity': 0.92 }, g);
    for (const d of [dome, rim]) draw('path', { d, fill: 'url(#upright)' }, g);
    const light = draw('ellipse', { cx: 20, cy: 16, rx: 6.5, ry: 8.5, fill: '#fff', opacity: 0 }, g);
    draw('path', { d: 'M14.6 23V13.6a5.6 5.6 0 0 1 2.6 -4.7', fill: 'none', stroke: '#fff', 'stroke-opacity': 0.34, 'stroke-width': 1, 'stroke-linecap': 'round' }, g);
    const title = draw('title', {}, g);
    return ({ state }) => {
      const { milliamps, level } = ledLight(state);
      glow.setAttribute('opacity', (0.6 * level).toFixed(2));
      light.setAttribute('opacity', (0.9 * level).toFixed(2));
      title.textContent = `${part.id}: ${formatMilliamps(milliamps)}`;
    };
  },
  resistor(part, g) {
    lead(g, 'M0 5.7H58.8');
    const skin = draw('g', { 'clip-path': 'url(#axial)' }, g);
    box(skin, 17, 1, 25, 9.4, { fill: '#c5a87c' });
    // Printed rings are duller than their names, and the lacquer lies over them.
    const ring = (x, fill, dull = 74) => box(skin, x, 1, 1.9, 9.4, { fill: `color-mix(in srgb, ${fill} ${dull}%, #4b3a26)` });
    bands(part.attrs.value).forEach((fill, i) => ring([19.5, 24.4, 28.2][i], fill));
    ring(35.6, '#b08d3c', 88);
    box(skin, 17, 1, 25, 9.4, { fill: 'url(#barrel)' });
    draw('title', {}, g, `${part.id}: ${part.attrs.value ?? 1000} ohm`);
  },
  // What a hand operates is flat, with one outline, on every board.
  button(part, g) {
    const [w, h] = part.size, r = h * 0.27, x = w / 2, y = h / 2, half = h / 2 - 1;
    for (const [px, py] of Object.values(part.pins)) draw('path', { class: 'leg wide', d: `M${px} ${py}H${px < x ? x - half : x + half}` }, g);
    draw('rect', { class: 'case', x: x - half, y: 1, width: 2 * half, height: 2 * half, rx: 2.5 }, g);
    draw('circle', { cx: x, cy: y, r: r + 2, fill: FLAT.well }, g);
    const cap = draw('circle', { class: 'cap rimmed', cx: x, cy: y, r, fill: colour(part.attrs.color, FLAT.red) }, g);
    if (part.attrs.key) draw('text', { class: 'key', x, y: y + 3.5, 'text-anchor': 'middle', transform: `rotate(${-part.rotate} ${x} ${y})` }, g, String(part.attrs.key).slice(0, 5).toUpperCase());
    return ({ state }) => {
      const now = state.closed === true;
      cap.setAttribute('r', now ? r * 0.86 : r);
      g.classList.toggle('down', now);
      g.setAttribute('aria-pressed', now);
    };
  },
  pot(part, g) {
    for (const [x] of Object.values(part.pins)) {
      draw('path', { class: 'leg wide', d: `M${x} 56V69` }, g);
      draw('circle', { cx: x, cy: 60.5, r: 1, fill: '#4a5057' }, g);
    }
    draw('path', { class: 'case', d: 'M22 44H54V57.5H22Z' }, g);
    draw('circle', { class: 'case', cx: 38, cy: 31, r: 29.5 }, g);
    draw('path', { d: 'M20.3 48.7A25 25 0 1 1 55.7 48.7', fill: 'none', stroke: FLAT.edge, 'stroke-width': 1.3, 'stroke-dasharray': '1 4' }, g);
    const knob = draw('g', {}, g), ribs = [];
    for (let i = 0; i < 36; i++) {
      const a = (i * Math.PI) / 18;
      ribs.push(`M${(38 + 17 * Math.sin(a)).toFixed(2)} ${(31 - 17 * Math.cos(a)).toFixed(2)}L${(38 + 20 * Math.sin(a)).toFixed(2)} ${(31 - 20 * Math.cos(a)).toFixed(2)}`);
    }
    draw('circle', { class: 'knob', cx: 38, cy: 31, r: 20 }, knob);
    draw('path', { d: ribs.join(''), stroke: FLAT.edge, 'stroke-width': 0.8 }, knob);
    draw('path', { d: 'M38 27V12.5', stroke: '#fff', 'stroke-width': 2.6, 'stroke-linecap': 'round' }, knob);
    Object.keys(part.pins).forEach((name, i) => draw('text', { class: 'pin', x: 29 + i * 10, y: 56.5, 'text-anchor': 'middle' }, g, name[0]));
    return ({ state }) => {
      knob.setAttribute('transform', `rotate(${knobAngle(state.at ?? 0).toFixed(1)} 38 31)`);
      g.setAttribute('aria-valuenow', Math.round((state.at ?? 0) * 100));
    };
  },
  slider(part, g) {
    const [w, h] = part.size, [left, right] = slideEnds(part), y = 53;
    for (const [x, py] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} ${py}H${x < w / 2 ? 24 : w - 24}` }, g);
    draw('rect', { class: 'case', x: 22, y: 30, width: w - 44, height: h - 60, rx: 3 }, g);
    for (const x of [30, w - 30]) draw('circle', { cx: x, cy: y, r: 3, fill: '#4a5057' }, g);
    box(g, left - 3, y - 3, right - left + 6, 6, { rx: 2, fill: FLAT.well });
    for (const [name, [x, py]] of Object.entries(part.pins)) words(g, x < w / 2 ? 4 : w - 4, py - 4, name, 4.6, { class: 'pin dark', 'text-anchor': x < w / 2 ? 'start' : 'end' });
    const handle = draw('g', {}, g);
    draw('rect', { class: 'cap rimmed', x: -7, y: y - 20, width: 14, height: 40, rx: 2, fill: FLAT.cap }, handle);
    draw('path', { d: `M0 ${y - 16}V${y + 16}`, stroke: '#fff', 'stroke-width': 1.6 }, handle);
    const put = at => handle.setAttribute('transform', `translate(${(left + at * (right - left)).toFixed(1)} 0)`);
    put(Math.min(1, Math.max(0, (Number(part.attrs.value) || 0) / 1023)));
    return ({ state }) => {
      put(state.at ?? 0);
      g.setAttribute('aria-valuenow', Math.round((state.at ?? 0) * 100));
    };
  },
  tilt(part, g) {
    board(part, g, 'blue', 88.4, 55.6);
    const can = draw('g', {}, g);
    draw('rect', { class: 'case', x: 8, y: 17, width: 38, height: 22, rx: 8 }, can);
    box(can, 10, 19, 34, 18, { rx: 7, fill: 'url(#metal)', stroke: '#7b8289', 'stroke-width': 0.5 });
    const ball = draw('circle', { cx: 37, cy: 28, r: 6, fill: '#d9b75c', stroke: '#8a6a1f' }, can);
    return ({ state }) => {
      const tilted = state.closed === false;
      can.setAttribute('transform', tilted ? 'rotate(-25 27 28)' : '');
      // The ball rolls away from the contacts.
      ball.setAttribute('cx', tilted ? 17 : 37);
      g.setAttribute('aria-pressed', tilted);
    };
  },
  sdcard(part, g) {
    const [w] = part.size;
    board(part, g, 'black', w, part.size[1]);
    box(g, 3, 9, 46, 59, { rx: 2, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.6 });
    const card = draw('g', {}, g);
    draw('path', { d: 'M9 17h27l7 7v36H9Z', fill: '#22272c', stroke: '#0b0d0f', 'stroke-width': 0.6 }, card);
    for (let i = 0; i < 6; i++) box(card, 12 + i * 4.6, 19, 2.6, 8, { fill: '#d9b75c' });
    words(card, 26, 46, 'microSD', 7, { fill: '#c9ced2' });
    return ({ state }) => card.setAttribute('opacity', state.inserted === false ? 0 : 1);
  },
  slide(part, g) {
    for (const [x] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} 22V34` }, g);
    draw('rect', { class: 'case', x: 1, y: 6, width: 30, height: 18, rx: 1.5 }, g);
    box(g, 6, 11, 20, 8, { rx: 0.6, fill: FLAT.well });
    const handle = draw('g', {}, g);
    draw('rect', { class: 'cap rimmed', x: 6, y: 9.5, width: 9, height: 11, rx: 1, fill: FLAT.cap }, handle);
    draw('path', { d: 'M8.5 11V19M10.5 11V19M12.5 11V19', stroke: '#747b82', 'stroke-width': 0.8 }, handle);
    const put = right => handle.setAttribute('transform', `translate(${right ? 11 : 0} 0)`);
    put(String(part.attrs.value) === '1');
    return ({ state }) => {
      put(state.at === '23');
      g.setAttribute('aria-pressed', state.at === '23');
    };
  },
  buzzer(part, g) {
    draw('path', { class: 'leg', d: 'M27 60V84M37 60V84' }, g);
    draw('circle', { class: 'case', cx: 32, cy: 32, r: 31 }, g);
    draw('circle', { cx: 32, cy: 32, r: 30, fill: 'url(#round)' }, g);
    draw('circle', { cx: 32, cy: 32, r: 23, fill: 'none', stroke: '#0c0e10', 'stroke-width': 1.2 }, g);
    draw('circle', { cx: 32, cy: 32, r: 6, fill: '#060708', stroke: '#4a5057', 'stroke-width': 1 }, g);
    words(g, 41, 57, '+', 9);
    const sound = draw('text', { class: 'sound', x: 32, y: 48, 'text-anchor': 'middle' }, g);
    return ({ state }) => { sound.textContent = state.hz > 0 ? `${Math.round(state.hz)} Hz` : ''; };
  },
  pixel(part, g) {
    draw('path', { d: 'M0 3.5H5M0 16H5M16.4 3.5H21.4M16.4 16H21.4', stroke: '#c9ced2', 'stroke-width': 3 }, g);
    const glow = draw('circle', { class: 'glow', cx: 10.7, cy: 9.5, r: 12, opacity: 0 }, g);
    // One corner is cut off: it marks the ground pin.
    draw('path', { d: 'M3.2 0.5H18.2V15.5L15.2 18.5H3.2Z', fill: '#f4f4f0', stroke: '#9aa1a9', 'stroke-width': 0.6 }, g);
    const lens = draw('circle', { cx: 10.7, cy: 9.5, r: 6.6, fill: '#d9dcd6', stroke: '#b9bdb6', 'stroke-width': 0.5 }, g);
    draw('path', { d: 'M8 7h2.6v2.6H8ZM11.6 10.4h1.8v1.8h-1.8ZM12.4 6.8h1.4v1.4h-1.4Z', fill: '#3b4045', 'fill-opacity': 0.75 }, g);
    return ({ state }) => {
      const { level, rgb } = ledLight({ rgb: state.rgb ?? [0, 0, 0] });
      const shine = `rgb(${rgb.join(' ')})`;
      lens.setAttribute('fill', level > 0 ? `color-mix(in srgb, ${shine} ${Math.round(100 * level)}%, #d9dcd6)` : '#d9dcd6');
      glow.setAttribute('fill', shine);
      glow.setAttribute('opacity', (0.7 * level).toFixed(2));
    };
  },
  display(part, g) {
    const [w, h] = part.size, [x, y, gw, gh] = part.glass, spots = Object.entries(part.pins);
    draw('rect', { class: 'pcb blue', width: w, height: h, rx: 3 }, g);
    for (const cx of [7, w - 7]) for (const cy of [7, h - 7]) draw('circle', { cx, cy, r: 3.6, fill: '#0d0f11', stroke: '#cdb06a', 'stroke-width': 1.4 }, g);
    // The glass is larger than its picture; the flat cable leaves it below.
    const low = Math.min(h - 15, y + gh + 14);
    box(g, x - 4, y - 4, gw + 8, low - y + 4, { rx: 1, fill: 'url(#glass)', stroke: '#2a3037', 'stroke-width': 0.6 });
    draw('path', { d: `M${w * 0.32} ${low}h${w * 0.36}l-3 ${h - low}h${-(w * 0.36 - 6)}Z`, fill: '#8a5a1f', 'fill-opacity': 0.9 }, g);
    box(g, x, y, gw, gh, { fill: '#050709' });
    const picture = draw('path', { fill: '#beebff' }, g);
    draw('path', { d: `M${x - 3} ${y - 3}h${gw * 0.4}L${x - 3} ${y + gh * 0.7}Z`, fill: '#fff', 'fill-opacity': 0.05 }, g);
    for (const [name, [px, py]] of spots) {
      draw('circle', { class: 'pad', cx: px, cy: py, r: 2.8 }, g);
      draw('circle', { cx: px, cy: py, r: 1.3, fill: '#b9bfc4' }, g);
      draw('title', {}, g.lastChild, name);
      words(g, px, py < h / 2 ? py + 7 : py - 5, name, 3.6);
    }
    return ({ screen }) => {
      if (!screen) return;
      const scale = Math.min(gw / screen.width, gh / screen.height);
      const left = x + (gw - scale * screen.width) / 2, top = y + (gh - scale * screen.height) / 2;
      picture.setAttribute('transform', `translate(${left} ${top}) scale(${scale})`);
      picture.setAttribute('d', litPath(screen.rgb, screen.width, screen.height));
    };
  },
  tft(part, g) {
    const [w, h] = part.size, [x, y, gw, gh] = part.glass;
    draw('rect', { class: 'pcb red', width: w, height: h, rx: 3 }, g);
    for (const cx of [5, w - 5]) for (const cy of [6, h - 6]) draw('circle', { cx, cy, r: 3, fill: '#0d0f11', stroke: '#cdb06a', 'stroke-width': 1.2 }, g);
    box(g, x - 4, y - 4, gw + 8, gh + 16, { rx: 1, fill: 'url(#glass)', stroke: '#2a3037', 'stroke-width': 0.6 });
    box(g, x, y, gw, gh, { fill: '#050709' });
    // A canvas inside the drawing: a new colour picture costs far less there than as an image.
    const holder = draw('foreignObject', { x, y, width: gw, height: gh }, g);
    const canvas = document.createElementNS('http://www.w3.org/1999/xhtml', 'canvas');
    holder.append(canvas);
    for (const [name, [px, py]] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: px, cy: py, r: 2.8 }, g);
      draw('circle', { cx: px, cy: py, r: 1.3, fill: '#b9bfc4' }, g);
      words(g, px, py - 6, name, 3.6);
    }
    return ({ screen }) => {
      if (!screen) return;
      const { width, height, rgb } = screen;
      if (canvas.width !== width || canvas.height !== height) Object.assign(canvas, { width, height });
      canvas.getContext?.('2d').putImageData(new ImageData(rgbToRgba(rgb, width, height), width, height), 0, 0);
    };
  },
  matrix(part, g) {
    const [w, h] = part.size, ink = colour(part.attrs.color ?? 'red', LENS.red), dark = '#3a3d40';
    draw('rect', { class: 'pcb', width: w, height: h, rx: 3 }, g);
    const dots = Array.from({ length: 8 }, () => []);
    for (let unit = 0; unit < part.units; unit++) {
      const left = 20 + unit * 122;
      box(g, left, 1, 120, 120, { rx: 2, fill: '#202326', stroke: '#08090a' });
      for (let y = 0; y < 8; y++) {
        for (let x = 0; x < 8; x++) dots[y][unit * 8 + x] = draw('circle', { cx: left + 7.5 + x * 15, cy: 8.5 + y * 15, r: 6, fill: dark }, g);
      }
    }
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: x, cy: y, r: 2.4 }, g);
      words(g, x < w / 2 ? x + 4 : x - 4, y + 1.6, name, 4, { 'text-anchor': x < w / 2 ? 'start' : 'end' });
    }
    const shown = new Map();
    return ({ state }) => dots.forEach((row, y) => row.forEach((dot, x) => {
      // The eye sees a short pulse brighter than its share of the time, hence the root.
      const level = state.picture?.[y]?.[x] === '#' ? (state.duty?.[x >> 3] ?? 1) ** (1 / 2.2) : 0;
      const fill = level ? `color-mix(in srgb, ${ink} ${Math.round(100 * level)}%, ${dark})` : dark;
      if (shown.get(dot) === fill) return;
      shown.set(dot, fill);
      dot.setAttribute('fill', fill);
    }));
  },
  panel(part, g) {
    const [w, h] = part.size, { rows, cols, pitch } = part, size = pitch * 0.8, off = '#d9dcd6';
    const square = part.attrs.pixelShape === 'square';
    const given = Number.parseFloat(part.attrs.brightness), gain = Number.isFinite(given) ? given : 1;
    draw('rect', { class: 'pcb', width: w, height: h, rx: 3 }, g);
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: x, cy: y, r: 2.4 }, g);
      words(g, x, y - 4, name, 3.2);
    }
    const left = (w - cols * pitch) / 2;
    const lamps = Array.from({ length: rows * cols }, (_, k) => {
      const [column, row] = pixelPlace(k, cols, part.attrs.layout);
      const cx = left + (column + 0.5) * pitch, cy = 4 + (row + 0.5) * pitch;
      box(g, cx - size / 2, cy - size / 2, size, size, { rx: 1, fill: '#f4f4f0' });
      return square ? box(g, cx - size * 0.35, cy - size * 0.35, size * 0.7, size * 0.7, { fill: off }) : draw('circle', { cx, cy, r: size * 0.38, fill: off }, g);
    });
    const shown = [];
    return ({ state }) => lamps.forEach((one, k) => {
      const rgb = (state.leds ?? [state.rgb])[k] ?? [0, 0, 0];
      const light = ledLight({ rgb }), level = Math.min(1, light.level * gain);
      const fill = level > 0 ? `color-mix(in srgb, rgb(${light.rgb.join(' ')}) ${Math.round(100 * level)}%, ${off})` : off;
      if (shown[k] === fill) return;
      shown[k] = fill;
      one.setAttribute('fill', fill);
    });
  },
  to92(part, g) {
    for (const [x] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} 24V46` }, g);
    draw('path', { class: 'case', d: 'M3 26V8L6 3H22L25 8V26Z', fill: '#202326' }, g);
    draw('path', { d: 'M3 8L6 3H22L25 8Z', fill: '#33373b' }, g);
    words(g, 14, 14, 'DS18B20', 4.8, { fill: '#c9ced2' });
    const warm = draw('text', { class: 'sound', x: 14, y: 22.5, 'text-anchor': 'middle' }, g);
    return ({ state }) => { warm.textContent = Number.isFinite(state.temp) ? `${state.temp}°` : ''; };
  },
  servo(part, g) {
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      const color = { GND: '#6b4226', 'V+': '#d63a30', PWM: '#f0901e' }[name] ?? '#a3a9af';
      draw('path', { d: `M${x} ${y}H62`, fill: 'none', stroke: color, 'stroke-width': 4.5 }, g);
    }
    box(g, 0, 45, 9, 29, { rx: 1.5, fill: 'url(#plastic)' });
    // Ears with their slots for screws, then the case of clear blue plastic, with the gears dark inside.
    box(g, 47, 39.5, 122, 40, { rx: 1, fill: '#1d3f7d', stroke: '#0f2348', 'stroke-width': 0.6 });
    for (const [x, way] of [[53.5, -1], [162.5, 1]]) draw('path', { d: `M${x + way * 5.5} 58.2h${-way * 5.5}a1.3 1.3 0 0 0 0 2.6h${way * 5.5}Z`, fill: '#0b0e11' }, g);
    box(g, 65, 36.5, 86, 46, { rx: 1.2, fill: '#23509b', stroke: '#0f2348', 'stroke-width': 0.6 });
    box(g, 68, 40, 34, 39, { rx: 1, fill: '#142c57', 'fill-opacity': 0.5 });
    box(g, 65, 36.5, 86, 46, { rx: 1.2, fill: 'url(#sheen)' });
    box(g, 116, 40, 33, 39, { fill: '#c3c7ca', stroke: '#7f868c', 'stroke-width': 0.3 });
    for (const [cx, r] of [[112, 8.5], [92, 21.5]]) {
      draw('circle', { cx, cy: 59.5, r, fill: '#2a5aaa', stroke: '#122a56', 'stroke-width': 0.6 }, g);
      draw('circle', { cx, cy: 59.5, r, fill: 'url(#glaze)' }, g);
    }
    draw('circle', { cx: 92, cy: 59.5, r: 9.5, fill: '#234e97', stroke: '#122a56', 'stroke-width': 0.5 }, g);
    ink(words(g, 134, 57, 'SG90', 7));
    const horn = draw('g', { class: 'horn' }, g);
    draw('path', { d: 'M85 59.5L88.5 14a3.5 3.5 0 0 1 7 0L99 59.5a7 7 0 0 1 -14 0Z', fill: '#dcdedb', stroke: '#7f868c', 'stroke-width': 0.5 }, horn);
    draw('path', { d: 'M90.4 15.5L88.4 52', stroke: '#fff', 'stroke-opacity': 0.7, 'stroke-width': 0.7 }, horn);
    for (const y of [17, 23, 29, 35, 41]) draw('circle', { cx: 92, cy: y, r: 1.1, fill: '#3a4046' }, horn);
    draw('circle', { cx: 92, cy: 59.5, r: 4, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.6 }, g);
    const read = draw('text', { class: 'sound', x: 134, y: 70, 'text-anchor': 'middle' }, g);
    ink(read);
    // At 90 degrees the horn points up.
    const put = angle => horn.setAttribute('transform', `rotate(${angle - 90} 92 59.5)`);
    put(90);
    return ({ state }) => {
      const angle = Math.min(180, Math.max(0, state.angle ?? 90));
      put(angle);
      read.textContent = state.driven ? `${Math.round(angle)}°` : '';
    };
  },
  sonar(part, g) {
    const [w] = part.size;
    for (const [x, y] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} 74V${y}` }, g);
    draw('rect', { class: 'pcb blue', width: w, height: 76, rx: 3 }, g);
    for (const cx of [6, w - 6]) for (const cy of [6, 70]) draw('circle', { cx, cy, r: 2.8, fill: '#0d0f11', stroke: '#cdb06a' }, g);
    // The two cans: one sends, one listens.
    for (const [cx, name] of [[38, 'T'], [132, 'R']]) {
      draw('circle', { cx, cy: 38, r: 32, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.8 }, g);
      draw('circle', { cx, cy: 38, r: 24, fill: 'url(#mesh)', stroke: '#7b8289', 'stroke-width': 1.2 }, g);
      draw('circle', { cx, cy: 38, r: 24, fill: 'url(#gloss)', opacity: 0.45 }, g);
      words(g, cx < w / 2 ? 75 : 95, 38, name, 8);
    }
    box(g, 73, 6, 24, 10, { rx: 5, fill: 'url(#shell)' });
    words(g, w / 2, 27, 'HC-SR04', 7);
    box(g, 66.5, 67, 39, 9, { fill: '#1b1d20' });
    for (const [x] of Object.values(part.pins)) box(g, x - 1.2, 69, 2.4, 12, { fill: '#cdb06a' });
    Object.entries(part.pins).forEach(([name, [x]]) => words(g, x, 63, name, 3.8, { transform: `rotate(-90 ${x} 63)`, 'text-anchor': 'start' }));
    const read = draw('text', { class: 'sound', x: w / 2, y: 45, 'text-anchor': 'middle' }, g);
    return ({ state }) => { read.textContent = Number.isFinite(state.distance) ? `${Math.round(state.distance)} cm` : ''; };
  },
  dht(part, g) {
    const [w] = part.size;
    for (const [x, y] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} 86V${y}` }, g);
    const shell = 'M4 13L10 2H47L53 13V88H4Z';
    draw('path', { d: shell, fill: '#d3d5d1', stroke: '#8b9096', 'stroke-width': 0.5 }, g);
    draw('path', { d: shell, fill: 'url(#sheen)' }, g);
    draw('circle', { cx: w / 2, cy: 8.4, r: 3.6, fill: '#0b0e11', stroke: '#8b9096', 'stroke-width': 0.5 }, g);
    // The grille that lets the air in: openings with a lit lower lip.
    const slots = [];
    for (let y = 18; y <= 60; y += 6) for (let x = 8; x <= 41; x += 10.6) slots.push(`M${x} ${y}h8.4v3h-8.4Z`);
    draw('path', { d: slots.join(''), fill: '#f3f4f2', transform: 'translate(0 .7)' }, g);
    draw('path', { d: slots.join(''), fill: '#4c5156' }, g);
    words(g, w / 2, 75, 'DHT22', 6, { class: 'print' });
    const read = draw('text', { class: 'sound print', x: w / 2, y: 84, 'text-anchor': 'middle' }, g);
    return ({ state }) => {
      read.textContent = Number.isFinite(state.temp) && Number.isFinite(state.humidity) ? `${state.temp}° ${state.humidity}%` : '';
    };
  },
  keypad(part, g) {
    const [w] = part.size, spots = Object.values(part.pins), keys = keypadKeys(part.attrs.columns);
    const first = spots[0][0], last = spots[keys.length === 12 ? 6 : 7][0];
    // The flat cable, its tracks and the plug at its end.
    box(g, first - 5, 244, last - first + 10, 86, { fill: '#d9dcd6', stroke: '#9aa1a9', 'stroke-width': 0.6 });
    for (const [x, y] of spots) draw('path', { d: `M${x} 244V${y}`, stroke: '#8d9299', 'stroke-width': 2 }, g);
    box(g, first - 6, 318, last - first + 12, 17, { rx: 1.5, fill: '#24282c' });
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      box(g, x - 2, y - 4, 4, 4, { fill: '#e0c066' });
      words(g, x, 327, name, 4);
    }
    draw('rect', { class: 'case', width: w, height: 252, rx: 5, fill: '#1c1f23' }, g);
    box(g, 5, 5, w - 10, 242, { rx: 3, fill: 'none', stroke: '#e8ebee', 'stroke-width': 1.2 });
    const caps = keys.map(({ name, x, y }) => {
      const key = draw('g', { class: 'pad-key' }, g);
      const color = /\d/.test(name) ? 'digit' : /[A-D]/.test(name) ? 'letter' : 'sign';
      draw('rect', { class: `case keyface ${color}`, x: x - 24, y: y - 22, width: 48, height: 44, rx: 3 }, key);
      words(key, x, y + 6, name, 18, { class: 'legend' });
      return { key, name };
    });
    return Object.assign(({ state }) => {
      for (const { key, name } of caps) {
        const down = state.held === name;
        key.classList.toggle('down', down);
        key.setAttribute('aria-pressed', down);
      }
    }, { caps });
  },
  lcd(part, g) {
    const [w, h] = part.size, { columns, lines } = part, blue = part.attrs.background === 'blue';
    const wide = columns * 15 - 2.5, tall = lines * 25.2 - 2.8;
    const left = (w - wide) / 2, top = (h - tall) / 2 - 3;
    draw('rect', { class: 'pcb lcd', width: w, height: h, rx: 3 }, g);
    for (const cx of [7, w - 7]) for (const cy of [7, h - 7]) draw('circle', { cx, cy, r: 3.6, fill: '#0d0f11', stroke: '#cdb06a', 'stroke-width': 1.4 }, g);
    box(g, left - 13, top - 12, wide + 26, tall + 24, { rx: 2, fill: '#16181a', stroke: '#050606' });
    const glass = box(g, left - 6, top - 6, wide + 12, tall + 12, { rx: 1 });
    const ink = colour(part.attrs.color, blue ? '#f4f7ff' : '#1d2608');
    const cells = [];
    for (let row = 0; row < lines; row++) {
      for (let column = 0; column < columns; column++) cells.push({ row, column, x: left + column * 15, y: top + row * 25.2 });
    }
    draw('path', { d: cells.map(({ x, y }) => dots(Array(8).fill(31), x, y)).join(''), fill: ink, 'fill-opacity': 0.08 }, g);
    for (const cell of cells) Object.assign(cell, { path: draw('path', { fill: ink }, g), shown: '' });
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: x, cy: Math.min(y, h - 3), r: 2.8 }, g);
      if (x < 10) words(g, x + 5, y + 1.3, name, 3.6, { 'text-anchor': 'start' });
      else words(g, x, h - 8, name, 3.6);
    }
    g.setAttribute('role', 'img');
    const put = state => {
      const text = state.on === false ? [] : state.lines ?? [];
      glass.setAttribute('fill', state.light === false ? (blue ? '#182452' : '#4d5626') : (blue ? '#2b52d6' : '#a2c232'));
      for (const cell of cells) {
        const code = text[cell.row]?.charCodeAt(cell.column) || (text[cell.row]?.length > cell.column ? 0 : 32);
        const rows = lcdRows(code, state.glyphs), now = rows.join();
        if (cell.shown === now) continue;
        cell.shown = now;
        cell.path.setAttribute('d', dots(rows, cell.x, cell.y));
      }
      const said = text.map(t => [...t].map(c => SIGNS[c.charCodeAt(0)] ?? (c.charCodeAt(0) < 32 ? '?' : c)).join('').trimEnd()).join(' / ');
      g.setAttribute('aria-label', `${part.id}, display: ${said}`);
    };
    put({});
    return ({ state }) => put(state);
  },
  joystick(part, g) {
    board(part, g, 'black', 104, 110);
    draw('circle', { cx: 52, cy: 50, r: 42, fill: FLAT.body, stroke: FLAT.edge, 'stroke-width': 1.2 }, g);
    draw('circle', { cx: 52, cy: 50, r: 34, fill: FLAT.well }, g);
    const stick = draw('g', { class: 'stick' }, g), cap = draw('g', {}, stick);
    draw('circle', { class: 'cap rimmed', cx: 52, cy: 50, r: 24, fill: FLAT.cap }, cap);
    draw('circle', { cx: 52, cy: 50, r: 18, fill: 'none', stroke: '#50575e', 'stroke-width': 1.5, 'stroke-dasharray': '2 2' }, cap);
    return Object.assign(({ piece }) => {
      const x = 1 - 2 * (piece('x').at ?? 0.5), y = 1 - 2 * (piece('y').at ?? 0.5), down = piece('button').closed === true;
      cap.setAttribute('transform', `translate(${(16 * x).toFixed(1)} ${(16 * y).toFixed(1)})`);
      cap.setAttribute('opacity', down ? 0.7 : 1);
      stick.setAttribute('aria-pressed', down);
    }, { stick });
  },
  encoder(part, g) {
    board(part, g, 'black', 104, 72);
    box(g, 30, 12, 48, 48, { rx: 3, fill: FLAT.body, stroke: FLAT.edge, 'stroke-width': 1.2 });
    const knob = draw('g', {}, g), press = draw('g', {}, knob);
    draw('circle', { class: 'cap rimmed', cx: 54, cy: 36, r: 17, fill: FLAT.cap }, press);
    draw('path', { d: 'M54 31V21', stroke: '#fff', 'stroke-width': 2.4, 'stroke-linecap': 'round' }, press);
    const arrow = (x, d, name, by) => {
      const key = draw('g', { class: 'pad-key' }, g);
      draw('circle', { class: 'case keyface', cx: x, cy: 36, r: 8, fill: '#3a4048' }, key);
      draw('path', { d, fill: 'none', stroke: '#fff', 'stroke-width': 2, 'stroke-linecap': 'round', 'stroke-linejoin': 'round' }, key);
      return { key, name, send: (down, act) => { if (down) act(part.id, 'turn', by); } };
    };
    const caps = [
      arrow(14, 'M16 31L11 36L16 41', 'left', -1),
      arrow(88, 'M86 31L91 36L86 41', 'right', 1),
      { key: press, name: 'knob', send: (down, act) => act(part.id, down ? 'press' : 'release') },
    ];
    return Object.assign(({ state }) => {
      // 20 steps make one turn.
      knob.setAttribute('transform', `rotate(${18 * (state.at ?? 0)} 54 36)`);
      press.setAttribute('opacity', state.pressed ? 0.7 : 1);
      press.setAttribute('aria-pressed', state.pressed === true);
    }, { caps });
  },
  light(part, g) {
    board(part, g, 'blue', 158, 62, 38);
    lead(g, 'M14 25H42M14 35H42');
    // A ceramic disc with two flat sides, silver electrodes, and the thin track of cadmium sulphide between them.
    const disc = 'M7 20.4A13 13 0 0 1 25 20.4V39.6A13 13 0 0 1 7 39.6Z';
    draw('path', { d: disc, fill: '#c9bfa8', stroke: '#7d735c', 'stroke-width': 0.6 }, g);
    draw('path', { d: 'M9 23.4h14M23 23.4v2.6H9v2.6h14v2.6H9v2.6h14v2.6H9', fill: 'none', stroke: '#8f3b1f', 'stroke-width': 1.1, 'stroke-linejoin': 'round' }, g);
    draw('path', { d: disc, fill: 'url(#glaze)' }, g);
    for (const y of [20.6, 39.4]) draw('circle', { cx: 16, cy: y, r: 1.3, fill: '#d5d9dc', stroke: '#7f868c', 'stroke-width': 0.3 }, g);
    chip(g, 92, 32, 22, 16, 'LM393', 2);
    trimmer(g, 58, 18, 20);
    small(g, [[29, 5, 'r'], [29, 6.6, 'c'], [19, 13.4, 'r']]);
    const lit = lamp(g, 122, 48, '#dfe3dc');
    const read = draw('text', { class: 'sound', x: 92, y: 55, 'text-anchor': 'middle' }, g);
    return ({ state }) => {
      lit.setAttribute('fill', state.dark === false ? '#4ade80' : '#dfe3dc');
      read.textContent = Number.isFinite(state.lux) ? `${state.lux} lux` : '';
    };
  },
  gas(part, g) {
    const read = comparator(part, g, 'blue', state => (Number.isFinite(state.ppm) ? `${state.ppm} ppm` : ''));
    // The can of the sensor, with its steel mesh.
    draw('circle', { cx: 30, cy: 31, r: 24, fill: 'url(#metal)', stroke: '#6d747b' }, g);
    draw('circle', { cx: 30, cy: 31, r: 16.5, fill: 'url(#mesh)', stroke: '#7b8289', 'stroke-width': 1.2 }, g);
    return read;
  },
  flame(part, g) {
    const read = comparator(part, g, 'black', state => (Number.isFinite(state.level) ? `${state.level} %` : ''));
    // A black infrared photodiode that looks over the edge.
    draw('path', { class: 'leg', d: 'M22 27H40M22 35H40' }, g);
    draw('rect', { x: 2, y: 22, width: 24, height: 18, rx: 9, fill: '#14171a', stroke: '#5b6168' }, g);
    draw('circle', { cx: 11, cy: 31, r: 3, fill: 'url(#gloss)' }, g);
    return read;
  },
  sound(part, g) {
    const read = comparator(part, g, 'red', state => (Number.isFinite(state.level) ? `${state.level} %` : ''));
    const wide = part.size[0] > 180 ? 24 : 16;
    draw('path', { class: 'leg', d: 'M28 27H44M28 35H44' }, g);
    draw('circle', { cx: 26, cy: 31, r: wide, fill: 'url(#metal)', stroke: '#6d747b' }, g);
    draw('circle', { cx: 26, cy: 31, r: wide - 3, fill: '#17191b', stroke: '#858b90', 'stroke-width': 0.6 }, g);
    return read;
  },
  heart(part, g) {
    board(part, g, 'red', part.size[0], 62, 0);
    draw('path', { d: 'M36 45C14 30 18 13 28 13C33 13 36 18 36 20C36 18 39 13 44 13C54 13 58 30 36 45Z', fill: 'none', stroke: '#e3e5e2', 'stroke-width': 1.2 }, g);
    draw('circle', { cx: 36, cy: 27, r: 5.5, fill: '#17191b', stroke: '#c9ab5c', 'stroke-width': 1 }, g);
    draw('circle', { cx: 36, cy: 27, r: 2.6, fill: '#1f7a43' }, g);
    const beat = draw('circle', { cx: 80, cy: 22, r: 5, fill: '#dfe3dc' }, g);
    chip(g, 80, 42, 16, 12, '', 2);
    const read = draw('text', { class: 'sound', x: 108, y: 55, 'text-anchor': 'middle' }, g);
    return ({ state }) => {
      beat.setAttribute('fill', state.high ? '#4ade80' : '#dfe3dc');
      read.textContent = Number.isFinite(state.bpm) ? `${state.bpm} bpm` : '';
    };
  },
  tm1637(part, g) {
    const [w, h] = part.size, colon = part.attrs.type !== 'dp', lit = colour(part.attrs.color, LENS.red);
    board(part, g, 'black', w, h - 8, 0);
    box(g, 8, 4, w - 16, 62, { rx: 1, fill: '#121416', stroke: '#2c3034', 'stroke-width': 0.6 });
    const lamps = [];
    for (let n = 0; n < 4; n++) {
      const digit = draw('g', { transform: `translate(${14 + 37 * n + (colon && n > 1 ? 8 : 0)} 9) skewX(-5) scale(0.82)` }, g);
      const flat = y => `M6 ${y}l3 -3h14l3 3l-3 3h-14Z`, tall = (x, y) => `M${x} ${y}l3 3v20l-3 3l-3 -3v-20Z`;
      [flat(3), tall(28, 5), tall(28, 33), flat(61), tall(4, 33), tall(4, 5), flat(32)].forEach((d, bit) => lamps.push([n, bit, draw('path', { d, fill: '#33383d' }, digit)]));
      // Bit 7 is the colon after the second digit, or the point of its own digit.
      if (!colon) lamps.push([n, 7, draw('circle', { cx: 35, cy: 61, r: 2.8, fill: '#33383d' }, digit)]);
    }
    if (colon) for (const y of [27, 47]) lamps.push([1, 7, draw('circle', { cx: 90, cy: y, r: 2.6, fill: '#33383d' }, g)]);
    return ({ state }) => {
      // Pulse widths of the data sheet for the eight steps of brightness, in sixteenths.
      const share = [1, 2, 4, 10, 11, 12, 13, 14][state.brightness ?? 0];
      for (const [n, bit, one] of lamps) {
        const on = state.on && (state.segments?.[n] ?? 0) & (1 << bit);
        one.setAttribute('fill', on ? `color-mix(in srgb, ${lit} ${Math.round(55 + (45 * share) / 14)}%, #33383d)` : '#33383d');
      }
    };
  },
  dpdt(part, g) {
    const [w, h] = part.size;
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      draw('path', { class: 'leg', d: name.startsWith('COIL') ? `M${x} ${y}H14` : `M${x} ${y}V${h / 2}` }, g);
    }
    draw('rect', { class: 'case', x: 12, y: 8, width: w - 16, height: h - 16, rx: 3 }, g);
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      const coil = name.startsWith('COIL');
      words(g, coil ? 23 : x, coil ? y + 2 : y < 20 ? 16 : h - 12, name, 4.4, { fill: '#c9ced2' });
    }
    words(g, w / 2 + 4, h / 2 + 2, 'KS2E-M-DC5', 6, { fill: '#c9ced2' });
    const arms = [33.6, 72].map(() => draw('path', { d: '', stroke: '#e9ecee', 'stroke-width': 1.6, fill: 'none', 'stroke-linecap': 'round' }, g));
    return ({ state }) => arms.forEach((arm, i) => {
      const x = [33.6, 72][i];
      arm.setAttribute('d', `M${x} 54L${x + (state.on ? 14.4 : 0)} 22`);
    });
  },
  gate(part, g) {
    const kind = part.type.replace(/^wokwi-(gate-)?/, '').replace(/-2$/, '');
    // The outlines of the usual symbols: a triangle, a D, a shield and a trapezium.
    const outlines = { not: 'M22 10L54 24L22 38Z', and: 'M20 6H38A18 18 0 0 1 38 42H20Z', or: 'M18 6H32Q50 9 58 24Q50 39 32 42H18Q28 24 18 6Z', mux: 'M22 2L54 12V36L22 46Z' };
    const base = { nand: 'and', nor: 'or', xor: 'or', xnor: 'or' }[kind] ?? kind;
    const inverted = ['not', 'nand', 'nor', 'xnor'].includes(kind), end = { not: 54, and: 56, or: 58, mux: 54 }[base];
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      const to = name === 'OUT' ? end + (inverted ? 6 : 0) : name === 'SEL' ? x : base === 'or' ? 24 : 22;
      draw('path', { class: 'leg', d: name === 'SEL' ? `M${x} ${y}V40` : `M${x} ${y}H${to}` }, g);
    }
    draw('path', { d: outlines[base], fill: '#f7f4ec', stroke: '#2c3138', 'stroke-width': 1.6, 'stroke-linejoin': 'round' }, g);
    if (kind === 'xor' || kind === 'xnor') draw('path', { d: 'M13 6Q23 24 13 42', fill: 'none', stroke: '#2c3138', 'stroke-width': 1.6 }, g);
    if (inverted) draw('circle', { cx: end + 3, cy: 24, r: 3, fill: '#f7f4ec', stroke: '#2c3138', 'stroke-width': 1.4 }, g);
    if (base === 'mux') {
      ink(words(g, 29, 18, 'A', 6));
      ink(words(g, 29, 36, 'B', 6));
    }
    const dot = draw('circle', { cx: 38, cy: 24, r: 3.2, fill: '#cfcabd' }, g);
    return ({ state }) => dot.setAttribute('fill', state.out ? '#22a559' : '#cfcabd');
  },
  flipflop(part, g) {
    for (const [x, y] of Object.values(part.pins)) draw('path', { class: 'leg', d: `M${x} ${y}L${Math.min(58, Math.max(18, x))} ${Math.min(42, Math.max(6, y))}` }, g);
    draw('rect', { x: 18, y: 4, width: 40, height: 40, rx: 2, fill: '#f7f4ec', stroke: '#2c3138', 'stroke-width': 1.6 }, g);
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      const at = x === 0 ? [name === 'CLK' ? 30 : 24, y + 2] : x > 70 ? [name === 'NOTQ' ? 49 : 52, y + 2] : [x, y ? 41 : 11];
      ink(words(g, ...at, name === 'NOTQ' ? 'Q\u0305' : name === 'CLK' ? '' : name, 6.5));
    }
    // The mark of an edge-triggered input.
    const [, y] = part.pins.CLK;
    draw('path', { d: `M18 ${y - 4}L26 ${y}L18 ${y + 4}`, fill: 'none', stroke: '#2c3138', 'stroke-width': 1.2 }, g);
    const dot = draw('circle', { cx: 38, cy: 24, r: 3.2, fill: '#cfcabd' }, g);
    return ({ state }) => dot.setAttribute('fill', state.out ? '#22a559' : '#cfcabd');
  },
  clock(part, g) {
    draw('path', { class: 'leg', d: 'M38 19.2H48' }, g);
    draw('rect', { class: 'case', x: 1, y: 1, width: 38, height: 36, rx: 3 }, g);
    draw('path', { d: 'M7 19H12V11H20V19H28V11H33', fill: 'none', stroke: '#8fe3a9', 'stroke-width': 1.8 }, g);
    const read = draw('text', { x: 20, y: 31, 'text-anchor': 'middle', fill: '#c9ced2' }, g);
    read.style.fontSize = '6px';
    const hertz = text => (text >= 1e6 ? `${text / 1e6} MHz` : text >= 1e3 ? `${text / 1e3} kHz` : `${text} Hz`);
    return ({ state }) => { read.textContent = Number.isFinite(state.hz) ? hertz(state.hz) : ''; };
  },
  ntc(part, g) {
    board(part, g, 'blue', 122, 72, 0, 14);
    draw('path', { class: 'leg', d: 'M92 32H112M92 40H112' }, g);
    draw('circle', { cx: 118, cy: 36, r: 9, fill: '#1c2024', stroke: '#50575e' }, g);
    small(g, [[16, 5], [21, 14, 'c']]);
    const read = draw('text', { class: 'sound', x: 68, y: 40, 'text-anchor': 'middle' }, g);
    return ({ state }) => { read.textContent = Number.isFinite(state.temp) ? `${state.temp}°` : ''; };
  },
  motion(part, g) {
    board(part, g, 'pico', 91, 91);
    const key = draw('g', { class: 'pad-key' }, g);
    draw('circle', { cx: 45.5, cy: 42, r: 34, fill: '#d6d8d5', stroke: '#8b9096', 'stroke-width': 0.6 }, key);
    for (const [r, n] of [[26, 14], [16, 9], [6, 4]]) {
      for (let i = 0; i < n; i++) {
        const a = (2 * Math.PI * i) / n;
        draw('circle', { cx: 45.5 + r * Math.cos(a), cy: 42 + r * Math.sin(a), r: 5, fill: 'none', stroke: '#a9aeaa', 'stroke-width': 0.5 }, key);
      }
    }
    draw('circle', { cx: 45.5, cy: 42, r: 34, fill: 'url(#glaze)' }, key);
    const glow = draw('circle', { cx: 45.5, cy: 42, r: 34, fill: '#f0901e', opacity: 0, 'pointer-events': 'none' }, key);
    words(key, 45.5, 45, 'move', 9, { class: 'print' });
    return Object.assign(({ state }) => glow.setAttribute('opacity', state.high ? 0.45 : 0), { caps: [{ key, name: 'move', send: (down, act) => { if (down) act(part.id, 'move'); } }] });
  },
  relay(part, g) {
    board(part, g, 'black', 138, 70);
    // The cube is 19 by 15.5 mm, with print on its lid; the state of the contact is shown in that print.
    box(g, 33.4, 7.4, 63.2, 55.2, { rx: 1.4, fill: '#1b3a6d' });
    box(g, 35, 9, 60, 52, { rx: 1, fill: '#27549c' });
    box(g, 33.4, 7.4, 63.2, 55.2, { rx: 1.4, fill: 'url(#sheen)' });
    const print = { fill: '#c5cfdf' };
    words(g, 65, 19, 'SRD-05VDC-SL-C', 5.4, print);
    words(g, 65, 25.5, '10A 250VAC', 4, print);
    // Screw terminals: three wells with a slotted screw in each.
    box(g, 104, 10, 22, 50, { rx: 0.8, fill: '#234a8a', stroke: '#122a56', 'stroke-width': 0.5 });
    box(g, 104, 10, 22, 50, { rx: 0.8, fill: 'url(#sheen)' });
    [21, 35, 49].forEach((y, i) => {
      draw('circle', { cx: 114, cy: y, r: 5.4, fill: '#12264a' }, g);
      draw('circle', { cx: 114, cy: y, r: 4.4, fill: 'url(#metal)', stroke: '#5f666c', 'stroke-width': 0.4 }, g);
      draw('path', { d: 'M-3.6 0h7.2', stroke: '#4a5057', 'stroke-width': 1.1, transform: `translate(114 ${y}) rotate(${[28, -40, 75][i]})` }, g);
    });
    // The contact that moves, from COM in the middle.
    for (const [y, name] of [[36, 'NC'], [54, 'NO']]) { draw('circle', { cx: 76, cy: y, r: 1.1, ...print }, g); words(g, 83, y + 1.6, name, 4.2, print); }
    draw('circle', { cx: 54, cy: 45, r: 1.1, ...print }, g);
    const arm = draw('path', { d: 'M54 45L75.4 36.4', stroke: '#c5cfdf', 'stroke-width': 1, 'stroke-linecap': 'round' }, g);
    const lit = lamp(g, 24, 58, '#dfe3dc');
    return ({ state }) => {
      arm.setAttribute('d', state.on ? 'M54 45L75.4 53.6' : 'M54 45L75.4 36.4');
      lit.setAttribute('fill', state.on ? '#ff5a4d' : '#dfe3dc');
    };
  },
  dip(part, g) {
    const [w, h] = part.size;
    moulded(part, g);
    words(g, w / 2, h / 2 - 1, '74HC595', 6.6, { fill: '#a3a8ac' });
    const read = draw('text', { class: 'sound', x: w / 2, y: h / 2 + 8, 'text-anchor': 'middle' }, g);
    return ({ state }) => { read.textContent = Number.isInteger(state.held) ? state.held.toString(2).padStart(8, '0') : ''; };
  },
  dip8(part, g) {
    const [w, h] = part.size;
    moulded(part, g);
    const name = part.type === 'simple-dip8' ? String(part.attrs.model || 'IC') : part.type.replace('simple-', '').toUpperCase();
    words(g, w / 2 + 1.5, h / 2 + 2.5, name.slice(0, w > 50 ? 12 : 6), 6.2, { fill: '#a3a8ac' });
  },
  diode(part, g) {
    lead(g, 'M0 5.7H58.8');
    // DO-35: the slugs shine through the glass, the ring is at the cathode.
    const glass = { x: 21.5, y: 1.9, width: 16, height: 7.6, rx: 2.6 };
    draw('rect', { ...glass, fill: '#a9552f', 'fill-opacity': 0.92 }, g);
    box(g, 22.4, 3.4, 5.6, 4.6, { rx: 0.5, fill: '#6b3a24' });
    box(g, 29.2, 3.4, 7.4, 4.6, { rx: 0.5, fill: '#6b3a24' });
    box(g, 33, 1.9, 2.4, 7.6, { fill: '#17181a' });
    draw('rect', { ...glass, fill: 'url(#barrel)' }, g);
    draw('title', {}, g, `${part.id}: ${part.attrs.model ?? '1N4148'}`);
  },
  transistor(part, g) {
    for (const [x, y] of Object.values(part.pins)) lead(g, `M${x} ${y}V24`);
    // TO-92 from its flat side: 4.6 mm wide, a little narrower at the top.
    draw('path', { class: 'case', d: 'M4.6 25.4V8.8L6.2 6.4H22.6L24.2 8.8V25.4Z', fill: 'url(#mould)', stroke: '#0d0e0f', 'stroke-width': 0.5 }, g);
    draw('path', { d: 'M4.6 8.8L6.2 6.4H22.6L24.2 8.8Z', fill: '#4a4d50', 'fill-opacity': 0.7 }, g);
    words(g, 14.4, 16, String(part.attrs.model ?? (part.type === 'simple-pnp' ? '2N3906' : '2N3904')).slice(0, 7), 4.6, { fill: '#a3a8ac' });
    for (const [name, [x]] of Object.entries(part.pins)) words(g, x, 23.6, name, 4.2, { fill: '#7f858a' });
  },
  to220(part, g) {
    for (const [x, y] of Object.values(part.pins)) draw('path', { class: 'leg wide', d: `M${x} ${y}V44` }, g);
    box(g, 4, 1, 30.4, 18, { rx: 1.5, fill: 'url(#metal)', stroke: '#757c83', 'stroke-width': 0.6 });
    draw('circle', { cx: 19.2, cy: 8, r: 4, fill: '#4a5057' }, g);
    box(g, 3, 17, 32.4, 30, { rx: 1.5, fill: 'url(#plastic)' });
    words(g, 19.2, 31, String(part.attrs.model ?? 'IRLZ44N').slice(0, 8), 6, { fill: '#c9ced2' });
    for (const [name, [x]] of Object.entries(part.pins)) words(g, x, 43, name, 5.5, { fill: '#8d9299' });
  },
  capacitor(part, g) {
    for (const [x, y] of Object.values(part.pins)) lead(g, `M${x} ${y}V30L${x < 14 ? 10 : 18.8} 23.5`);
    const value = `${part.attrs.value ?? '100n'}F`, farads = Number.parseFloat(value) * ({ p: 1e-12, n: 1e-9, u: 1e-6, '\u00b5': 1e-6, m: 1e-3 }[value.match(/[pnu\u00b5m]/)?.[0]] ?? 1);
    if (farads >= 1e-6) {
      // From 1 uF an aluminium can in its sleeve. It has no stripe, as the model has no plus side.
      const can = { x: 4.4, y: 1.2, width: 20, height: 23.4, rx: 1.6 };
      draw('rect', { class: 'case', ...can, fill: '#25303f', stroke: '#0f151d', 'stroke-width': 0.5 }, g);
      draw('path', { d: 'M4.4 21.6h20', stroke: '#0f151d', 'stroke-width': 0.7 }, g);
      draw('rect', { ...can, fill: 'url(#upright)' }, g);
      words(g, 14.4, 14, value, 5.6, { fill: '#c3c9cf' });
      return;
    }
    // A ceramic disc in its dip of epoxy, which runs a little down the legs.
    const disc = 'M14.4 3.2a11 11 0 0 1 7.6 18.9c-.9 .9 -1.4 3.4 -3 3.4s-1.6 -1.2 -4.6 -1.2s-3 1.2 -4.6 1.2s-2.1 -2.5 -3 -3.4A11 11 0 0 1 14.4 3.2Z';
    draw('path', { class: 'case', d: disc, fill: '#b5834a', stroke: '#6d4a22', 'stroke-width': 0.5 }, g);
    draw('path', { d: disc, fill: 'url(#glaze)' }, g);
    words(g, 14.4, 16.6, value, 6.2, { fill: '#2b1b0b' });
  },
  switches(part, g) {
    const [w, h] = part.size;
    for (const [x, y] of Object.values(part.pins)) box(g, x - 1.3, y < h / 2 ? 0 : h - 7, 2.6, 7, { fill: '#a9aeb2', stroke: '#6f757a', 'stroke-width': 0.3 });
    draw('rect', { class: 'case', x: 1, y: 5, width: w - 2, height: h - 10, rx: 0.8, fill: '#96281f', stroke: '#4f130e', 'stroke-width': 0.4 }, g);
    box(g, 1, 5, w - 2, h - 10, { rx: 0.8, fill: 'url(#sheen)' });
    const closed = [];
    const caps = Array.from({ length: 8 }, (_, i) => {
      const x = part.pins[`${i + 1}a`][0], key = draw('g', { class: 'pad-key' }, g);
      box(key, x - 3, 12, 6, 22, { rx: 0.4, fill: '#121416' });
      const slide = box(key, x - 2.4, 23, 4.8, 10, { rx: 0.3, fill: '#d6d8d4', stroke: '#8d9299', 'stroke-width': 0.4 });
      words(g, x, 44, String(i + 1), 6);
      return { key, name: String(i + 1), slide, send: (down, act) => { if (down) act(`${part.id}:${i + 1}`, 'set', !closed[i]); } };
    });
    return Object.assign(({ piece }) => caps.forEach(({ key, slide }, i) => {
      closed[i] = piece(i + 1).closed === true;
      slide.setAttribute('y', closed[i] ? 13 : 23);
      key.setAttribute('aria-pressed', closed[i]);
    }), { caps });
  },
  bar(part, g) {
    const [w, h] = part.size;
    for (const [x, y] of Object.values(part.pins)) box(g, x < w / 2 ? 0 : w - 7, y - 1.6, 7, 3.2, { fill: '#c9ced2' });
    draw('rect', { class: 'case', x: 5, y: 1, width: w - 10, height: h - 2, rx: 1.5 }, g);
    const lamps = Array.from({ length: 10 }, (_, i) => box(g, 10, 3 + i * 9.6, w - 20, 6, { rx: 0.8 }));
    return ({ piece }) => lamps.forEach((one, i) => one.setAttribute('fill', glowing(piece(i + 1), '#4a2b2b')));
  },
  rgb(part, g) {
    for (const [x, y] of Object.values(part.pins)) lead(g, `M${22 + (x - 22) * 0.45} 40L${x} 50V${y}`);
    const glow = draw('circle', { class: 'glow', cx: 22, cy: 20, r: 24, opacity: 0 }, g);
    const dome = 'M11 36V16a11 11 0 0 1 22 0V36Z';
    const rim = 'M9.4 36h25.2v4a1 1 0 0 1 -1 1H10.4a1 1 0 0 1 -1 -1Z';
    const body = draw('path', { d: dome, fill: '#c9ccc9', 'fill-opacity': 0.88 }, g);
    draw('path', { d: rim, fill: '#b9bcb9' }, g);
    for (const d of [dome, rim]) draw('path', { d, fill: 'url(#upright)', opacity: 0.8 }, g);
    return ({ piece }) => {
      const levels = ['R', 'G', 'B'].map(name => ledLight(piece(name)).level), top = Math.max(...levels);
      const shine = `rgb(${levels.map(level => Math.round(top ? (255 * level) / top : 0)).join(' ')})`;
      glow.setAttribute('fill', shine);
      glow.setAttribute('opacity', (0.6 * top).toFixed(2));
      body.setAttribute('fill', top > 0 ? `color-mix(in srgb, ${shine} ${Math.round(100 * top)}%, #c9ccc9)` : '#c9ccc9');
    };
  },
  digits(part, g) {
    const [w, h] = part.size;
    for (const [x, y] of Object.values(part.pins)) box(g, x - 1.6, y < h / 2 ? 0 : h - 8, 3.2, y === 47 ? 0 : 8, { fill: '#c9ced2' });
    draw('rect', { class: 'case', y: 6, width: w, height: h - 12, rx: 2 }, g);
    const lamps = [];
    for (let n = 0; n < part.digits; n++) {
      const digit = draw('g', { transform: `translate(${48 * n + 9} 15) skewX(-5)` }, g);
      const flat = y => `M6 ${y}l3 -3h14l3 3l-3 3h-14Z`, tall = (x, y) => `M${x} ${y}l3 3v20l-3 3l-3 -3v-20Z`;
      // From A at the top, clockwise, to G in the middle.
      [flat(3), tall(28, 5), tall(28, 33), flat(61), tall(4, 33), tall(4, 5), flat(32)].forEach((d, i) => lamps.push([`${n + 1}${'ABCDEFG'[i]}`, draw('path', { d }, digit)]));
      lamps.push([`${n + 1}DP`, draw('circle', { cx: 35, cy: 61, r: 2.8 }, digit)]);
    }
    return ({ piece }) => { for (const [name, one] of lamps) one.setAttribute('fill', glowing(piece(name), '#33383d', 4)); };
  },
  ring(part, g) {
    const [w] = part.size, middle = w / 2, wide = 22;
    draw('circle', { cx: middle, cy: middle, r: part.radius, fill: 'none', stroke: '#1d2125', 'stroke-width': wide }, g);
    box(g, middle - 20, w - 8, 40, 14, { rx: 1, fill: '#1d2125' });
    for (const [x, y] of Object.values(part.pins)) draw('circle', { class: 'pad', cx: x, cy: y, r: 2.4 }, g);
    const lamps = Array.from({ length: part.pixels }, (_, i) => {
      const a = (360 * i) / part.pixels, at = { transform: `rotate(${a.toFixed(2)} ${middle} ${middle})` }, y = middle - part.radius;
      box(g, middle - 7, y - 7, 14, 14, { ...at, rx: 1, fill: '#f4f4f0' });
      return draw('circle', { ...at, cx: middle, cy: y, r: 5.2 }, g);
    });
    return ({ piece }) => lamps.forEach((one, i) => {
      const { level, rgb } = ledLight({ rgb: piece(i + 1).rgb ?? [0, 0, 0] });
      one.setAttribute('fill', level > 0 ? `color-mix(in srgb, rgb(${rgb.join(' ')}) ${Math.round(100 * level)}%, #d9dcd6)` : '#d9dcd6');
    });
  },
  imu(part, g) {
    const [w, h] = part.size;
    draw('rect', { class: 'pcb blue', width: w, height: h, rx: 3 }, g);
    for (const cx of [7, w - 7]) draw('circle', { cx, cy: h - 8, r: 3.6, fill: '#0d0f11', stroke: '#cdb06a', 'stroke-width': 1.4 }, g);
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: x, cy: y, r: 2.8 }, g);
      draw('circle', { cx: x, cy: y, r: 1.3, fill: '#b9bfc4' }, g);
      words(g, x, y + 7.5, name, 3.6, { fill: '#e8ecf0' });
    }
    chip(g, 34, 39, 18, 18, 'MPU6050');
    // The axes as they lie on the chip.
    draw('path', { d: 'M54 50H70M67 47.5L70 50L67 52.5M54 50V26M51.5 29L54 26L56.5 29', fill: 'none', stroke: '#e8ecf0', 'stroke-width': 0.9 }, g);
    words(g, 74, 52, 'X', 5, { fill: '#e8ecf0' });
    words(g, 54, 23, 'Y', 5, { fill: '#e8ecf0' });
    small(g, [[4, 9, 'r'], [4, 11.5, 'c'], [20, 9, 'c', true]]);
    words(g, w / 2, h - 5, 'GY-521', 5.5, { fill: '#e8ecf0' });
    const note = draw('text', { class: 'sound', x: 34, y: 57, 'text-anchor': 'middle' }, g);
    return ({ state }) => { note.textContent = state.asleep ? 'asleep' : ''; };
  },
  mux(part, g) {
    const [w, h] = part.size;
    plate(part, g, '#2b1b4d');
    chip(g, w / 2, 62, 18, 30, 'TCA9548A', 2);
    small(g, [[8, 8, 'c'], [12.4, 8, 'r'], [8, 26, 'r'], [12.4, 26, 'r']]);
    const note = reading(g, w / 2, 98);
    return ({ state }) => {
      const on = [0, 1, 2, 3, 4, 5, 6, 7].filter(n => (state.channels ?? 0) >> n & 1);
      note.textContent = on.length ? `ch ${on.join(' ')}` : '';
    };
  },
  laser(part, g) {
    const [w] = part.size;
    plate(part, g, '#3a1f56', 'above');
    // The sensor: two windows, one for the light that goes out and one for what comes back.
    box(g, w / 2 - 8.3, 6, 16.6, 9, { rx: 0.8, fill: '#17191c', stroke: '#3b4045', 'stroke-width': 0.5 });
    for (const [x, r] of [[-4.6, 1.3], [4, 2]]) draw('circle', { cx: w / 2 + x, cy: 10.5, r, fill: '#3b2230', stroke: '#6b5560', 'stroke-width': 0.4 }, g);
    for (const cx of [7, w - 7]) draw('circle', { cx, cy: 9, r: 3.8, fill: '#0d0f11', stroke: '#cdb06a', 'stroke-width': 1.2 }, g);
    small(g, [[5.4, 2.4, 'c'], [19.6, 2.4, 'r']]);
    const note = reading(g, w / 2, 22);
    return ({ state }) => { note.textContent = state.awake === false ? 'off' : state.distance === undefined ? '' : `${Math.round(state.distance)} mm`; };
  },
  dac(part, g) {
    const [w] = part.size;
    plate(part, g, '#2b1b4d', 'inside');
    chip(g, 66, 33, 17, 25, 'PCM5102', 2);
    // The socket for headphones stands over the edge.
    box(g, w - 22, 20, 24, 26, { rx: 1.5, fill: 'url(#round)', stroke: '#0c0e10', 'stroke-width': 0.6 });
    box(g, w + 2, 26.5, 5, 13, { rx: 1, fill: '#101214' });
    small(g, [[4, 6, 'c'], [4, 9, 'c'], [8.5, 6, 'r'], [8.5, 9, 'c']]);
    const note = reading(g, 27, 45);
    return ({ state }) => { note.textContent = state.on ? `${(state.rate / 1000).toFixed(1)} kHz` : ''; };
  },
  microphone(part, g) {
    const [w, h] = part.size;
    draw('circle', { cx: w / 2, cy: h / 2, r: w / 2, fill: '#2b1b4d' }, g);
    pads(part, g, 'inside');
    // The case with its hole.
    box(g, w / 2 - 7, h / 2 - 9, 14, 18, { rx: 1, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.6 });
    draw('circle', { cx: w / 2, cy: h / 2 - 4, r: 1.4, fill: '#0d0f11' }, g);
    const note = reading(g, w / 2, h / 2 + 5);
    return ({ state }) => { note.textContent = state.mode === 'normal' ? 'on' : ''; };
  },
  player(part, g) {
    const [w, h] = part.size;
    plate(part, g, '#17324f', 'small');
    // The slot for the card, and the chip behind it.
    box(g, 22, h - 45, 30, 43, { rx: 1.5, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.8 });
    draw('path', { d: `M26 ${h - 6}h22`, stroke: '#7c838a', 'stroke-width': 1 }, g);
    words(g, 37, h - 20, 'TF CARD', 5, { fill: '#3b4045' });
    chip(g, w / 2, 17, 25, 15, 'MP3', 2);
    const lamp = draw('circle', { cx: w / 2 + 19, cy: 5, r: 1.8, fill: '#39434d' }, g), note = words(g, 37, h - 30, '', 5, { fill: '#17324f' });
    return ({ state }) => {
      lamp.setAttribute('fill', state.state === 'playing' ? '#4aa3ff' : '#39434d');
      note.textContent = state.state === 'playing' ? `${Math.round(state.hz)} Hz` : state.state ?? '';
    };
  },
  amplifier(part, g) {
    const [w] = part.size;
    plate(part, g, '#20314a', 'above');
    // The screw terminal for the speaker.
    box(g, w / 2 - 14, 0, 28, 20, { rx: 1, fill: '#2f7a4f', stroke: '#1d4f33', 'stroke-width': 0.6 });
    for (const x of [31.2, 40.8]) draw('circle', { cx: x, cy: 6, r: 3.4, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 0.6 }, g);
    words(g, 31.2, 17, '+', 6, { fill: '#e8ecf0' });
    words(g, 40.8, 17, '-', 6, { fill: '#e8ecf0' });
    chip(g, w / 2, 35, 12, 12, 'MAX98357');
    small(g, [[4, 8, 'c'], [15, 8, 'c'], [4, 11, 'r']]);
    const note = reading(g, w / 2, 27);
    return ({ state }) => { note.textContent = state.on ? `${(state.rate / 1000).toFixed(1)} kHz` : ''; };
  },
  can(part, g) {
    plate(part, g, '#1d4a86', 'small');
    // The chip in its SO-8 case, a capacitor at its supply, and the terminator by the bus pins.
    chip(g, 41, 30, 15, 19, 'VP230', 2);
    small(g, [[10.8, 2.2, 'c']]);
    const terminator = draw('g', { transform: 'translate(59 28)' }, g);
    box(terminator, -3.5, -7, 7, 14, { rx: 0.5, fill: '#d5d9dc' });
    if (part.attrs.termination !== 'off') {
      box(terminator, -3.5, -4.5, 7, 9, { fill: '#1d2023' });
      words(terminator, 0, 1.4, '121', 3.8, { fill: '#e8ecf0', transform: 'rotate(90)' });
    }
    words(g, 59, 46, '120R', 4, { fill: '#e8ecf0' });
    const note = reading(g, 41, 9);
    return ({ state }) => { note.textContent = state.up === false ? 'off' : ''; };
  },
  canspi(part, g) {
    plate(part, g, '#1d4a86', 'small');
    // The controller, its crystal, the transceiver, the jumper and the screw terminal.
    chip(g, 52, 42, 18, 38, 'MCP2515', 2);
    box(g, 71, 20, 10, 24, { rx: 5, fill: '#c3c8cc' });
    words(g, 76, 33, '8.000', 4, { fill: '#1d2023', transform: 'rotate(90 76 32)' });
    chip(g, 98, 42, 15, 19, 'TJA1050', 2);
    box(g, 121, 58, 12, 8, { fill: '#1d2023' });
    if (part.attrs.termination !== 'off') box(g, 122, 59, 10, 6, { rx: 1, fill: '#d6b23c' });
    words(g, 127, 72, '120R', 4, { fill: '#e8ecf0' });
    box(g, 134, 25, 18, 25, { rx: 1.5, fill: '#2f7a4a' });
    const note = reading(g, 52, 11);
    return ({ state }) => { note.textContent = state.mode ?? ''; };
  },
  speaker(part, g) {
    draw('path', { class: 'leg', d: 'M55.2 112V128M64.8 112V128' }, g);
    // The steel basket with its four screw holes, the rubber ring, the paper cone and the dust cap.
    const ring = (r, fill, stroke, width) => draw('circle', { cx: 60, cy: 58, r, fill, stroke, 'stroke-width': width }, g);
    ring(57, 'url(#metal)', '#565d64', 1.2);
    for (const [x, y] of [[22, 20], [98, 20], [22, 96], [98, 96]]) draw('circle', { cx: x, cy: y, r: 2.6, fill: '#1b1e21', stroke: '#7b8289', 'stroke-width': 0.8 }, g);
    ring(49, '#191b1d', '#0c0e10', 1);
    ring(45, 'none', '#3a3e42', 2.4);
    ring(40, '#26292c', '#0f1113', 1.2);
    for (const r of [34, 28, 22]) ring(r, 'none', '#303438', 0.7);
    ring(40, 'url(#glaze)', 'none', 0);
    ring(16, '#1c1f21', '#0d0f10', 1);
    ring(16, 'url(#gloss)', 'none', 0);
    box(g, 48, 108, 24, 8, { rx: 1, fill: '#8a6b3d' });
    const note = draw('text', { class: 'sound', x: 60, y: 90, 'text-anchor': 'middle' }, g);
    return ({ state }) => { note.textContent = state.hz > 0 ? `${Math.round(state.hz)} Hz` : ''; };
  },
  rtc(part, g) {
    const [w, h] = part.size;
    draw('rect', { class: 'pcb blue', width: w, height: h, rx: 3 }, g);
    for (const cy of [7, h - 7]) draw('circle', { cx: w - 7, cy, r: 3.6, fill: '#0d0f11', stroke: '#cdb06a', 'stroke-width': 1.4 }, g);
    for (const [name, [x, y]] of Object.entries(part.pins)) {
      draw('circle', { class: 'pad', cx: x, cy: y, r: 2.8 }, g);
      draw('circle', { cx: x, cy: y, r: 1.3, fill: '#b9bfc4' }, g);
      words(g, x + 5, y + 1.6, name, 4.4, { fill: '#e8ecf0', 'text-anchor': 'start' });
    }
    chip(g, 41, 34, 18, 24, 'DS1307', 2);
    // The quartz of the clock, and the cell that keeps it going.
    box(g, 36, 8, 18, 7, { rx: 3.5, fill: 'url(#shell)', stroke: '#757c83', 'stroke-width': 0.5 });
    draw('circle', { cx: 82, cy: 35, r: 24, fill: 'url(#metal)', stroke: '#6d747b', 'stroke-width': 1 }, g);
    draw('circle', { cx: 82, cy: 35, r: 19, fill: 'none', stroke: '#9da4ab', 'stroke-width': 0.8 }, g);
    words(g, 82, 33, 'CR2032', 6, { fill: '#3b4045' });
    words(g, 82, 44, '+', 9, { fill: '#3b4045' });
    box(g, 21, h - 20, 74, 14, { rx: 2, fill: 'url(#glass)' });
    const read = draw('text', { class: 'sound', x: 58, y: h - 10.5, 'text-anchor': 'middle' }, g);
    read.style.fill = '#beebff';
    return ({ state }) => {
      // Date and time of day, and a mark when the clock stands.
      read.textContent = state.time ? `${state.time.slice(2)}${state.running === false ? ' II' : ''}` : '';
    };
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

/** A breadboard: square holes with a shaded rim, coloured rails, letters and column numbers. */
export function breadboard(g, [w, h], all, columns, first) {
  const id = `h${w}`;
  draw('rect', { class: 'breadboard', width: w, height: h, rx: 3 }, g);
  box(g, 0, h / 2 - 4.5, w, 9, { fill: '#e6e1d4' });
  draw('path', { d: `M0 ${h / 2 - 4.5}H${w}`, stroke: '#bdb7a7', 'stroke-width': 0.8 }, g);
  const rails = h > 150;
  if (rails) {
    for (const [y, kind, sign] of [[10.5, 'plus', '+'], [34, 'minus', '−'], [174, 'plus', '+'], [197.5, 'minus', '−']]) {
      draw('path', { class: kind, d: `M12 ${y}H${w - 12}` }, g);
      for (const x of [6, w - 6]) words(g, x, y + 2.8, sign, 8, { class: `sign ${kind}` });
    }
    draw('path', { d: `M0 40.5H${w}M0 167.5H${w}`, stroke: '#ddd7c8', 'stroke-width': 1 }, g);
  }
  const path = all.map(([x, y]) => `M${x.toFixed(1)} ${y.toFixed(1)}h0`).join('');
  draw('path', { class: 'holes rim', id, d: path }, g);
  draw('path', { class: 'holes', d: path }, g);
  const [left, top] = first, place = n => left + (n - 1) * 9.6;
  for (const n of Array.from({ length: columns }, (_, i) => i + 1).filter(n => n === 1 || n % 5 === 0)) {
    for (const y of [top - 5.2, top + 11 * 9.6 + 8.4]) words(g, place(n), y, String(n), 4.6, { class: 'mark' });
  }
  [...'abcdefghij'].forEach((letter, i) => {
    const y = top + (i + (i > 4 ? 2 : 0)) * 9.6 + 1.6;
    for (const x of [left - 8, place(columns) + 8]) words(g, x, y, letter, 5, { class: 'mark' });
  });
}
