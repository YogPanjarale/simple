// Parts of a KiCad board as they look from above, drawn by us from the datasheets. Sizes in mm, in
// the coordinates of the footprint; the light comes from the top left of the board.
import { draw, radio, BOARDS, FLAT } from './looks.js';

const MM = 96 / 25.4;
const TIN = '#c6cbce', GOLD = '#d8b65a', DARK = '#1f2225', CREAM = '#e9e4d4', INK = '#a9afb4';

// ---------------------------------------------------------------- placing

/** A point of the footprint turned as it lies on the board. KiCad turns against the clock. */
export function turned([x, y], angle) {
  const a = (angle * Math.PI) / 180, c = Math.cos(a), s = Math.sin(a);
  return [x * c + y * s, y * c - x * s];
}

/** A point of the footprint on the board. A part on the back lies mirrored. */
export function placed(part, [x, y]) {
  const [dx, dy] = turned([x, part.back ? -y : y], part.angle);
  return [part.at[0] + dx, part.at[1] + dy];
}

/** The rectangle of a drawing on the board: [x, y, width, height]. */
export function extentOf(part, [x1, y1, x2, y2]) {
  const corners = [[x1, y1], [x2, y1], [x1, y2], [x2, y2]].map(point => placed(part, point));
  const xs = corners.map(p => p[0]), ys = corners.map(p => p[1]);
  return [Math.min(...xs), Math.min(...ys), Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys)];
}

export const transformOf = part => `translate(${part.at[0]} ${part.at[1]}) rotate(${-part.angle})${part.back ? ' scale(1 -1)' : ''}`;

// ---------------------------------------------------------------- tools

const rect = (g, x, y, width, height, fill, more = {}) => draw('rect', { x, y, width, height, fill, ...more }, g);
const dot = (g, cx, cy, r, fill, more = {}) => draw('circle', { cx, cy, r, fill, ...more }, g);
const line = (g, d, stroke, width, more = {}) => draw('path', { d, stroke, 'stroke-width': width, fill: 'none', ...more }, g);

/** Gradients for the sheen on a body, one for each way a part can lie. */
export function sheens(svg) {
  const defs = draw('defs', {}, svg);
  for (const x of [0, 1]) {
    for (const y of [0, 1]) {
      const sheen = draw('linearGradient', { id: `sheen${x}${y}`, x1: x, y1: y, x2: 1 - x, y2: 1 - y }, defs);
      const dome = draw('radialGradient', { id: `dome${x}${y}`, cx: 0.34 + 0.32 * x, cy: 0.34 + 0.32 * y, r: 0.75 }, defs);
      for (const g of [sheen, dome]) {
        for (const [offset, color, opacity] of [[0, '#fff', 0.34], [0.45, '#fff', 0], [1, '#000', 0.34]]) draw('stop', { offset, 'stop-color': color, 'stop-opacity': opacity }, g);
      }
    }
  }
}

/** What the painting of one part needs: light, shadow and text that is never upside down. */
function tools(part) {
  const back = part.back ? -1 : 1;
  // Where the light goes, in the footprint: towards the lower right of the board.
  const [lx, ly0] = turned([1, 1], -part.angle), ly = ly0 * back;
  const way = `${lx > 0.001 ? 0 : 1}${ly > 0.001 ? 0 : 1}`;
  return {
    /** A body with its shadow and sheen. */
    block(g, x, y, w, h, fill, { rx = 0.15, high = 1, more } = {}) {
      const off = 0.1 + Math.min(0.55, high * 0.09);
      rect(g, x + lx * off, y + ly * off, w, h, '#000', { rx, opacity: 0.34 });
      const body = rect(g, x, y, w, h, fill, { rx, ...more });
      rect(g, x, y, w, h, `url(#sheen${way})`, { rx });
      return body;
    },
    /** A round body, seen from above. */
    round(g, cx, cy, r, fill, { high = 1, shade = true } = {}) {
      const off = 0.1 + Math.min(0.55, high * 0.09);
      if (shade) dot(g, cx + lx * off, cy + ly * off, r, '#000', { opacity: 0.34 });
      const body = dot(g, cx, cy, r, fill);
      dot(g, cx, cy, r, `url(#dome${way})`);
      return body;
    },
    /** Text on a part, in mm, readable from the front of the drawing. */
    say(g, x, y, text, size, fill = INK, along = 0) {
      if (!text) return null;
      const screen = (((part.angle - along) % 360) + 360) % 360, spin = along + (screen > 90 && screen <= 270 ? 180 : 0);
      const element = draw('text', { x: 0, y: 0, 'text-anchor': 'middle', transform: `translate(${x} ${y}) rotate(${spin})` }, g, text);
      element.style.fontSize = `${size}px`;
      element.style.fill = fill;
      element.setAttribute('dy', `${size * 0.36}`);
      return element;
    },
    way,
    turn: ((part.angle % 360) + 360) % 360 === 180,
  };
}

/** Text that fits into a width. */
const fit = (text, width, most) => Math.min(most, width / (0.62 * Math.max(1, String(text).length)));
/** The part of a value that would be printed on a case. */
const mark = (value, most = 10) => String(value ?? '').split(/[-_/ ]/)[0].slice(0, most);

// ---------------------------------------------------------------- chip resistors, capacitors, LEDs, diodes

/** The code on a resistor: two digits and the number of zeros, as 103 for 10k. */
export function code(value) {
  const [, number, unit] = String(value ?? '').match(/^\s*(\d+(?:\.\d+)?)\s*([kKMR]?)/) ?? [];
  const ohms = Number(number) * ({ k: 1e3, K: 1e3, M: 1e6 }[unit] ?? 1);
  if (number === undefined) return '';
  if (ohms < 10) return ohms === 0 ? '0' : String(ohms).replace('.', 'R').slice(0, 3);
  const zeros = Math.floor(Math.log10(ohms) + 1e-9) - 1;
  return `${Math.round(ohms / 10 ** zeros)}${zeros}`;
}

function passive(kind, l, w) {
  return {
    ext: [-l / 2, -w / 2, l / 2, w / 2], high: kind === 'R' ? 0.4 : 0.8,
    paint(g, t, part) {
      const end = l * 0.22;
      t.block(g, -l / 2, -w / 2, l, w, kind === 'R' ? '#17191b' : '#a87c4f', { rx: w * 0.08, high: this.high });
      for (const x of [-l / 2, l / 2 - end]) rect(g, x, -w / 2, end, w, TIN, { rx: w * 0.08 });
      // Parts of 0402 and smaller carry no code.
      if (kind === 'R' && l > 1.2) t.say(g, 0, 0, code(part.value), fit(code(part.value), l - 2 * end, w * 0.72), '#d9dde0');
    },
  };
}

const LAMPS = { red: '#ff4438', green: '#35d463', blue: '#4b86ff', yellow: '#f6cf2b', orange: '#ff9a2e', white: '#f6f6f0' };
const lampColour = value => LAMPS[String(value).toLowerCase()] ?? '#e8eadf';

function led0603() {
  return {
    ext: [-0.8, -0.4, 0.8, 0.4], high: 0.6, spots: { '': { kind: 'led', at: [0, 0], r: 0.42 } },
    paint(g, t) {
      t.block(g, -0.8, -0.4, 1.6, 0.8, '#eceee6', { rx: 0.08, high: 0.6 });
      for (const x of [-0.8, 0.5]) rect(g, x, -0.4, 0.3, 0.8, GOLD);
      // The green mark stands at the cathode.
      rect(g, -0.5, -0.4, 0.12, 0.8, '#2b7a44');
    },
  };
}

/** A 5050 LED with its chip and four contacts; the corner by pin 3 is cut. */
function ws2812(g, t) {
  for (const y of [-1.65, 1.65]) for (const x of [-2.75, 2.15]) rect(g, x, y - 0.45, 0.6, 0.9, TIN);
  t.block(g, -2.5, -2.5, 5, 5, '#f4f3ec', { rx: 0.25, high: 1.6 });
  draw('path', { d: 'M2.5 1.5V2.5H1.5Z', fill: '#8b8f92' }, g);
  dot(g, 0, 0, 2, '#dddfd8', { stroke: '#b4b8b0', 'stroke-width': 0.12 });
  rect(g, -0.55, -0.35, 1.1, 0.7, '#8f9480');
  line(g, 'M-1.5-1L-.5-.2M1.5 1L.5.2M1.5-1L.5-.2', '#bfa25a', 0.08);
}
const pixel = { ext: [-2.75, -2.5, 2.75, 2.5], high: 1.6, spots: { '': { kind: 'led', at: [0, 0], r: 2 } }, paint: (g, t) => ws2812(g, t) };

const sma = {
  ext: [-2.8, -1.45, 2.8, 1.45], high: 2.3,
  paint(g, t, part) {
    for (const x of [-2.75, 1.85]) rect(g, x, -0.75, 0.9, 1.5, TIN, { rx: 0.15 });
    t.block(g, -2.15, -1.35, 4.3, 2.7, '#202327', { high: 2.3, rx: 0.25 });
    rect(g, -1.75, -1.35, 0.6, 2.7, '#b9bec3');
    t.say(g, 0.35, 0, mark(part.value), 0.95);
  },
};

// ---------------------------------------------------------------- semiconductors

const SOT = {
  'SOT-23': [1.3, 2.9, [-0.95, 0.95], [0]],
  'SOT-23-5': [1.6, 2.9, [-0.95, 0, 0.95], [0.95, -0.95]],
  'SOT-23-6': [1.6, 2.9, [-0.95, 0, 0.95], [0.95, 0, -0.95]],
  'TSOT-23-6': [1.6, 2.9, [-0.95, 0, 0.95], [0.95, 0, -0.95]],
  'SOT-23-8': [1.6, 2.9, [-0.975, -0.325, 0.325, 0.975], [0.975, 0.325, -0.325, -0.975]],
};

function sot(name) {
  const [w, h, left, right] = SOT[name], reach = w / 2 + 0.6, leg = name === 'SOT-23-8' ? 0.3 : 0.4;
  return {
    ext: [-reach, -h / 2, reach, h / 2], high: 1.1,
    paint(g, t, part) {
      for (const y of left) rect(g, -reach, y - leg / 2, reach - w / 2 + 0.05, leg, TIN);
      for (const y of right) rect(g, w / 2 - 0.05, y - leg / 2, reach - w / 2 + 0.05, leg, TIN);
      t.block(g, -w / 2, -h / 2, w, h, '#232629', { high: 1.1 });
      if (left.length > 2) dot(g, -w / 2 + 0.3, -h / 2 + 0.3, 0.14, '#0e0f11');
      t.say(g, 0.05, 0, mark(part.value, 6), fit(mark(part.value, 6), h * 0.85, 0.62), INK, -90);
    },
  };
}

const SOT223 = {
  ext: [-4.2, -3.25, 4.2, 3.25], high: 1.8,
  paint(g, t, part) {
    for (const y of [-2.3, 0, 2.3]) rect(g, -4.2, y - 0.4, 2.5, 0.8, TIN);
    rect(g, 1.7, -1.55, 2.5, 3.1, TIN);
    t.block(g, -1.75, -3.25, 3.5, 6.5, '#232629', { high: 1.8 });
    t.say(g, 0, 0, mark(part.value), 1, INK, -90);
  },
};

/** SOIC and TSSOP: a long case with bent legs on two sides. */
function gullwing(count, w, h, pitch) {
  const half = count / 2, ext = w > 6 ? 1.4 : w > 4.6 ? 1.3 : 1.05, reach = w / 2 + ext, leg = Math.min(0.42, pitch * 0.34);
  return {
    ext: [-reach, -h / 2, reach, h / 2], high: 1.7,
    paint(g, t, part) {
      for (let i = 0; i < half; i++) {
        const y = (i - (half - 1) / 2) * pitch;
        for (const side of [-1, 1]) {
          rect(g, side < 0 ? -reach : w / 2 - 0.05, y - leg / 2, ext + 0.05, leg, TIN);
          rect(g, side < 0 ? -reach : reach - 0.45, y - leg / 2, 0.45, leg, '#e2e5e7');
        }
      }
      t.block(g, -w / 2, -h / 2, w, h, '#24272a', { high: 1.7, rx: 0.2 });
      dot(g, -w / 2 + 0.6, -h / 2 + 0.65, 0.3, '#131517', { stroke: '#4a4f55', 'stroke-width': 0.08 });
      const name = mark(part.value);
      t.say(g, 0.1, 0, name, fit(name, h * 0.82, w * 0.24), INK, -90);
    },
  };
}

/** A flat square case: with legs (QFP), or with contacts that barely show (QFN, DFN, LGA). */
function square(count, size, pitch, { legs = false, sides = 4, height = 0.9, lga = false } = {}) {
  const reach = size / 2 + (legs ? 1 : 0.12), per = count / sides, leg = pitch * 0.46;
  return {
    ext: [-reach, -reach, reach, reach], high: height,
    paint(g, t, part) {
      let d = '';
      for (let i = 0; i < per; i++) {
        const at = (i - (per - 1) / 2) * pitch;
        d += `M${-reach} ${at}h${2 * reach}`;
        if (sides === 4) d += `M${at} ${-reach}v${2 * reach}`;
      }
      line(g, d, lga ? GOLD : TIN, leg);
      t.block(g, -size / 2, -size / 2, size, size, lga ? '#34383d' : '#222528', { high: height, rx: size * 0.03 });
      dot(g, -size / 2 + size * 0.13, -size / 2 + size * 0.13, size * 0.055, '#101214', { stroke: '#565c62', 'stroke-width': size * 0.012 });
      const name = mark(part.value, 12);
      t.say(g, 0, size * 0.04, name, fit(name, size * 0.86, size * 0.2), INK);
    },
  };
}

const TO220 = {
  ext: [-2.46, -19.46, 7.54, 0.5], high: 4.5,
  paint(g, t, part) {
    for (const x of [0, 2.54, 5.08]) {
      rect(g, x - 0.4, -4, 0.8, 4.4, TIN);
      rect(g, x - 0.65, -4, 1.3, 1.6, TIN);
    }
    // The tab of tinned copper with its screw, then the case.
    t.block(g, -2.46, -19.46, 10, 6.8, '#b3b8bc', { high: 1.4, rx: 0.5 });
    t.round(g, 2.54, -16.66, 2.6, '#c9ced1', { high: 1.5 });
    line(g, 'M1.3-16.66H3.78M2.54-17.9V-15.42', '#5b6166', 0.5);
    t.block(g, -2.46, -12.9, 10, 9.2, '#212427', { high: 4.5, rx: 0.3 });
    dot(g, -1.2, -11.6, 0.55, '#14161a');
    t.say(g, 2.54, -8.3, mark(part.value), fit(mark(part.value), 9, 1.5));
  },
};

// ---------------------------------------------------------------- other passive parts

const elko = (w, d) => ({
  ext: [-w / 2 - 0.6, -w / 2, w / 2 + 0.6, w / 2], high: 10,
  paint(g, t, part) {
    const e = w / 2, c = e * 0.35;
    for (const x of [-e - 0.6, e - 0.4]) rect(g, x, -0.5, 1, 1, TIN);
    // The two cut corners of the base are at the plus side.
    draw('path', { d: `M${-e + c} ${-e}H${e}V${e}H${-e + c}L${-e} ${e - c}V${-e + c}Z`, fill: '#1c1e21' }, g);
    t.round(g, 0, 0, d / 2, '#c3c8cc', { high: 6 });
    const r = d / 2 - 0.15;
    draw('path', { d: `M${r * 0.45} ${-r * 0.9}A${r} ${r} 0 0 1 ${r * 0.45} ${r * 0.9}Z`, fill: '#26292d' }, g);
    line(g, `M${-r * 0.55} 0h${r * 0.4}M${-r * 0.35} ${-r * 0.2}v${r * 0.4}`, '#70767c', 0.12);
    t.say(g, -r * 0.2, r * 0.45, String(part.value).replace(/[uµ]F/, ''), 1.6, '#2a2e33');
  },
});

const coil = size => ({
  ext: [-size / 2, -size / 2, size / 2, size / 2], high: 4,
  paint(g, t, part) {
    const e = size / 2;
    t.block(g, -e, -e, size, size, '#3b3f44', { high: 4, rx: size * 0.16 });
    t.round(g, 0, 0, e * 0.82, '#2c3035', { shade: false });
    const text = String(part.value).replace(/(\d+)\.(\d+)\s*[uµ]H/, '$1R$2').replace(/[uµ]H/, '');
    t.say(g, 0, 0, text, fit(text, size * 0.75, 1.4), '#c3c8cc');
  },
});

const crystal = (w, h) => ({
  ext: [-w / 2, -h / 2, w / 2, h / 2], high: 0.8,
  paint(g, t, part) {
    t.block(g, -w / 2, -h / 2, w, h, '#c3a866', { high: 0.8, rx: 0.3 });
    rect(g, -w / 2 + 0.22, -h / 2 + 0.22, w - 0.44, h - 0.44, '#c9ced2', { rx: 0.35 });
    const text = String(part.value).replace(/\s*MHz/i, '.000').replace(/(\.\d+)\.000/, '$1');
    t.say(g, 0, 0, text, fit(text, w * 0.78, 0.75), '#50565c');
  },
});

// ---------------------------------------------------------------- connectors

/** A strip of pins as a header has them, along y. */
function header(count, pitch = 2.54) {
  return {
    ext: [-pitch / 2, -pitch / 2, pitch / 2, (count - 0.5) * pitch], high: 8, through: true,
    paint(g, t) {
      t.block(g, -pitch / 2, -pitch / 2, pitch, count * pitch, DARK, { high: 2.5, rx: 0.25 });
      for (let i = 0; i < count; i++) {
        rect(g, -0.32, i * pitch - 0.32, 0.64, 0.64, GOLD);
        rect(g, -0.18, i * pitch - 0.18, 0.36, 0.36, '#f4e0a4');
      }
    },
  };
}

/** A socket strip: black, with a square mouth for each pin. */
function socket(count, pitch = 2.54) {
  return {
    ext: [-pitch / 2, -pitch / 2, pitch / 2, (count - 0.5) * pitch], high: 8.5, through: true,
    paint(g, t) {
      t.block(g, -pitch / 2, -pitch / 2, pitch, count * pitch, '#1a1c1f', { high: 8.5, rx: 0.2 });
      for (let i = 0; i < count; i++) {
        rect(g, -0.65, i * pitch - 0.65, 1.3, 1.3, '#4a4f55', { rx: 0.15 });
        rect(g, -0.42, i * pitch - 0.42, 0.84, 0.84, '#08090a');
      }
    },
  };
}

/** A socket that opens to the side, its pins bent down into the board. */
function sideSocket(count, pitch = 2.54) {
  const end = (count - 0.5) * pitch;
  return {
    ext: [-10, -pitch / 2, 0.4, end], high: 5, through: true,
    paint(g, t) {
      for (let i = 0; i < count; i++) rect(g, -1.6, i * pitch - 0.32, 1.95, 0.64, GOLD);
      t.block(g, -10, -pitch / 2, 8.5, count * pitch, '#1a1c1f', { high: 2.5, rx: 0.3 });
      for (let i = 0; i < count; i++) rect(g, -10, i * pitch - 0.6, 0.8, 1.2, '#000');
      line(g, `M-8.6 ${-pitch / 2 + 0.3}V${end - 0.3}`, '#33373c', 0.25);
    },
  };
}

/** JST XH and PH from above: the shroud, its slots and the pins inside. */
function jst(count, pitch) {
  const xh = pitch === 2.5, side = xh ? 2.45 : 1.95, top = xh ? -2.35 : -1.7, low = xh ? 3.4 : 2.8, x2 = (count - 1) * pitch + side;
  return {
    ext: [-side, top, x2, low], high: 7, through: true,
    paint(g, t) {
      t.block(g, -side, top, x2 + side, low - top, CREAM, { high: 7, rx: 0.25 });
      rect(g, -side + 0.55, top + 0.6, x2 + side - 1.1, low - top - 1.45, '#8f8a7c', { rx: 0.15 });
      rect(g, -side + 0.75, top + 0.85, x2 + side - 1.5, low - top - 1.9, '#c6c0ae', { rx: 0.1 });
      // Two slots in the wall, where the latch of the plug goes in.
      for (const x of count > 2 ? [0.5 * pitch, (count - 1.5) * pitch] : [pitch / 2]) rect(g, x - 0.45, low - 0.9, 0.9, 0.9, '#6f6a5e');
      for (let i = 0; i < count; i++) {
        rect(g, i * pitch - 0.3, -0.45, 0.6, 0.9, TIN);
        rect(g, i * pitch - 0.12, -0.45, 0.24, 0.9, '#f0f2f3');
      }
    },
  };
}

/** A block of screw terminals, `half` of its depth on each side of the pins; the wires go in at +y. */
function screws(count, pitch, half = 4) {
  return {
    ext: [-pitch / 2, -half, (count - 0.5) * pitch, half], high: 10, through: true,
    paint(g, t) {
      t.block(g, -pitch / 2, -half, count * pitch, 2 * half, '#2f7d4a', { high: 10, rx: 0.4 });
      for (let i = 0; i < count; i++) {
        const x = i * pitch;
        t.round(g, x, -0.6, pitch * 0.36, '#bfc4c8', { shade: false });
        line(g, `M${x - pitch * 0.25} -.6h${pitch * 0.5}`, '#4e545a', 0.45);
        rect(g, x - pitch * 0.3, half - 1.4, pitch * 0.6, 1.4, '#0d0f10');
      }
    },
  };
}

/** AMASS XT60 lying flat: the yellow case reaches out at -y, round behind the two contacts. */
const xt60 = {
  ext: [-4.15, -16.35, 11.35, 0.95], high: 8, through: true,
  paint(g, t) {
    const d = 'M-4.15-15.1L-2.9-16.35H10.1L11.35-15.1V-2.15C11.35-.45 10.6.6 9.88.95H-2.68C-3.4.6-4.15-.45-4.15-2.15Z';
    draw('path', { d, fill: '#000', opacity: 0.34, transform: 'translate(.5 .5)' }, g);
    draw('path', { d, fill: '#e9b91c', stroke: '#a67f0c', 'stroke-width': 0.2 }, g);
    draw('path', { d, fill: `url(#sheen${t.way})` }, g);
    // The mouth of the plug, then the ridge where the case is gripped.
    rect(g, -3.55, -15.5, 14.3, 5.6, '#f5cc38', { rx: 0.5, stroke: '#a67f0c', 'stroke-width': 0.18 });
    line(g, 'M-4.15-8.9H11.35M-4.15-7.6H11.35', '#a67f0c', 0.3);
    for (const x of [0, 7.2]) {
      dot(g, x, -3.6, 1.1, '#c99a10');
      rect(g, x - 1, -3.6, 2, 3.6, GOLD);
      t.round(g, x, 0, 2.05, GOLD, { shade: false });
      dot(g, x, 0, 0.9, '#f4e0a4', { stroke: '#8d7332', 'stroke-width': 0.2 });
    }
  },
};

/** The shell of a USB-C socket, its mouth at -y. */
function usbShell(g, t, x, y, w = 9, h = 7.3) {
  t.block(g, x - w / 2, y, w, h, '#b9bfc4', { high: 3.2, rx: 0.9 });
  rect(g, x - w / 2 - 0.15, y, w + 0.3, 0.55, '#dce0e3', { rx: 0.2, 'data-mouth': '0 -1' });
  line(g, `M${x - w / 2 + 1} ${y + 0.55}V${y + h - 1.4}M${x + w / 2 - 1} ${y + 0.55}V${y + h - 1.4}`, '#878e94', 0.2);
  for (const side of [-1, 1]) for (const at of [1.4, h - 2.4]) rect(g, x + side * (w / 2) - 0.35, y + at, 0.7, 1.2, '#9aa1a7', { rx: 0.3 });
}
const usbC = { ext: [-4.8, -3.7, 4.8, 3.7], high: 3.2, paint: (g, t) => usbShell(g, t, 0, -3.65) };

/** An SMA socket at the edge of the board: flange, hex and thread. */
const smaEdge = {
  ext: [-2.6, -4.9, 14, 4.9], high: 6, through: true,
  paint(g, t) {
    rect(g, -2.5, -0.65, 5.6, 1.3, GOLD);
    for (const y of [-4.25, 4.25]) rect(g, -2.5, y - 0.65, 5.6, 1.3, GOLD);
    t.block(g, 3, -4.75, 1.9, 9.5, GOLD, { high: 6, rx: 0.2 });
    t.block(g, 4.9, -3.9, 2.2, 7.8, '#c9a84e', { high: 6, rx: 0.3 });
    line(g, 'M4.9-1.95H7.1M4.9 1.95H7.1', '#8d7332', 0.18);
    t.block(g, 7.1, -3.1, 6.8, 6.2, '#d2b25c', { high: 5, rx: 0.3 });
    let d = '';
    for (let x = 8; x < 13.6; x += 0.72) d += `M${x} -3.1l.25 6.2`;
    line(g, d, '#96792f', 0.2);
  },
};

/** A holder for one cell, along x, and the cell in it. */
function cell(x1, y1, x2, y2) {
  return {
    ext: [x1, y1, x2, y2], high: 18, through: true,
    paint(g, t, part) {
      const w = x2 - x1, h = y2 - y1;
      t.block(g, x1, y1, w, h, '#17191b', { high: 6, rx: 1 });
      t.block(g, x1 + w * 0.07, y1 + h * 0.12, w * 0.84, h * 0.76, '#3f7f9e', { high: 4, rx: h * 0.12 });
      rect(g, x1 + w * 0.91, y1 + h * 0.36, w * 0.03, h * 0.28, '#d5d9dc');
      t.say(g, x1 + w / 2, y1 + h / 2, mark(part.value), Math.min(3, h * 0.2), '#e8eef2');
    },
  };
}

// ---------------------------------------------------------------- what a hand or an eye finds

function slide() {
  return {
    ext: [-2.2, -2.6, 8.2, 2.6], high: 5, through: true,
    spots: { '': { kind: 'slide', at: [3, 0], travel: 1.5 } },
    paint(g, t) {
      flat(g, -2.2, -2.6, 10.4, 5.2);
      rect(g, -0.2, -1.6, 6.4, 3.2, FLAT.well, { rx: 0.3 });
    },
  };
}

/** The case of what a hand operates: flat, with the same outline everywhere. */
const flat = (g, x, y, w, h, rx = 0.35) => rect(g, x, y, w, h, FLAT.body, { rx, stroke: FLAT.edge, 'stroke-width': Math.min(0.3, 0.05 * Math.min(w, h)) });
const rimmed = r => ({ stroke: FLAT.rim, 'stroke-opacity': 0.75, 'stroke-width': Math.min(0.3, r * 0.12) });

/** A switch with four legs on a square. */
const tact = (size, reach, rows, button) => ({
  ext: [-reach, -size / 2, reach, size / 2], high: 4.3,
  spots: { '': { kind: 'tact', at: [0, 0], r: button } },
  paint(g, t) {
    for (const x of [-reach, size / 2 - 0.2]) for (const y of rows) rect(g, x, y - 0.35, reach - size / 2 + 0.2, 0.7, TIN);
    flat(g, -size / 2, -size / 2, size, size);
    dot(g, 0, 0, button * 1.25, FLAT.well);
  },
});

const PTS810 = {
  ext: [-2.6, -1.6, 2.6, 1.6], high: 2.5,
  spots: { '': { kind: 'tact', at: [0, 0], r: 0.75 } },
  paint(g, t) {
    for (const x of [-2.6, 1.9]) for (const y of [-1.05, 1.05]) rect(g, x, y - 0.3, 0.7, 0.6, TIN);
    flat(g, -2.1, -1.6, 4.2, 3.2);
  },
};

const push12 = {
  ext: [-6.6, -6.15, 6.6, 6.2], high: 7.5, through: true,
  spots: { '': { kind: 'push', at: [0, 0], r: 4.4 } },
  paint(g, t) {
    for (const x of [-6.6, 5.6]) for (const y of [-2.5, 2.5]) rect(g, x, y - 0.5, 1, 1, TIN);
    // A black case with its four pegs and the bevel of its lid; the ring is the gap around the cap.
    t.block(g, -6, -6, 12, 12, '#17191b', { high: 3, rx: 0.7 });
    rect(g, -5.55, -5.55, 11.1, 11.1, '#24272a', { rx: 0.5, stroke: '#4d545b', 'stroke-width': 0.12 });
    for (const x of [-4.55, 4.55]) for (const y of [-4.55, 4.55]) dot(g, x, y, 0.55, '#111315', { stroke: '#4d545b', 'stroke-width': 0.1 });
    dot(g, 0, 0, 4.75, '#08090a');
  },
};

/** The EC11 encoder: a square case, the bushing and the knurled shaft, which turns. */
const encoder = {
  ext: [-0.2, -3.6, 15.2, 8.6], high: 20, through: true,
  spots: { '': { kind: 'shaft', at: [7.5, 2.5], r: 3 } },
  paint(g, t) {
    for (const [x, y] of [[0, 0], [0, 2.5], [0, 5], [14.5, 0], [14.5, 5]]) rect(g, x < 1 ? x - 0.2 : x - 1.6, y - 0.45, 1.8, 0.9, TIN);
    for (const y of [-3.55, 7.2]) rect(g, 6.3, y, 2.4, 1.35, TIN, { rx: 0.2 });
    flat(g, 1.5, -3.3, 12, 11.6, 0.6);
    dot(g, 7.5, 2.5, 4.4, FLAT.well);
  },
};

const buzzer = {
  ext: [-2.2, -6, 9.8, 6], high: 9.5, through: true,
  paint(g, t, part) {
    t.round(g, 3.8, 0, 6, '#1d2023', { high: 6 });
    dot(g, 3.8, 0, 5.3, 'none', { stroke: '#3b4046', 'stroke-width': 0.2 });
    dot(g, 3.8, 0, 1.1, '#050607', { stroke: '#4a5056', 'stroke-width': 0.35 });
    line(g, 'M-.9 0h1.6M-.1-.8v1.6', '#c9ced2', 0.3);
    t.say(g, 3.8, 3.3, mark(part.value), 1.2);
  },
};

/** A bare solder jumper: its pads are the drawing, and solder bridges them. */
const solder = three => ({
  ext: [three ? -2 : -1.4, -0.9, three ? 2 : 1.4, 0.9], high: 0.1, through: true,
  spots: { '': { kind: 'solder', at: [three ? -0.65 : 0, 0], wide: 1.3 } },
  paint() {},
});

// ---------------------------------------------------------------- modules

/** The pads of a module with their names towards the middle. */
function headerPads(g, t, list, middle, ink = '#e8ecf0') {
  for (const [x, y, name] of list) {
    dot(g, x, y, 0.85, GOLD);
    rect(g, x - 0.32, y - 0.32, 0.64, 0.64, '#e9d28c');
    if (name) t.say(g, x + (x < middle ? 1 : -1) * (1.3 + name.length * 0.3), y, name, 0.95, ink);
  }
}
const nameOf = pad => String(pad.function || pad.name).replace(/_\d+$/, '').split(/[/{]/)[0].replace(/^GPIO(?=\d)/, '').slice(0, 4);

/** Parts of looks.js are drawn in pixels: this group takes them in mm. */
const pixels = (g, x, y) => draw('g', { transform: `translate(${x} ${y}) scale(${1 / MM})`, class: 'px' }, g);

const devkit = {
  ext: [-1.25, -7, 26.65, 47.4], high: 5,
  spots: { BOOT: { kind: 'tact', at: [18.45, 41.4], r: 0.85 }, EN: { kind: 'tact', at: [6.95, 41.4], r: 0.85 }, POWER: { kind: 'led', at: [7.75, 34.5], r: 0.6 } },
  paint(g, t, part) {
    t.block(g, -1.25, -7, 27.9, 54.4, '#191b1e', { high: 4, rx: 0.8 });
    BOARDS.esp32(pixels(g, -1.25, -7), 27.9, 54.4);
    for (const x of [0, 25.4]) {
      for (let i = 0; i < 19; i++) {
        dot(g, x, i * 2.54, 0.85, TIN);
        rect(g, x - 0.32, i * 2.54 - 0.32, 0.64, 0.64, '#e8eaec');
      }
    }
  },
};

const superMini = {
  ext: [0, -1, 18, 22.5], high: 4,
  spots: { BOOT: { kind: 'tact', at: [5.3, 8.4], r: 0.7 }, RESET: { kind: 'tact', at: [12.7, 8.4], r: 0.7 }, POWER: { kind: 'led', at: [4.6, 17.4], r: 0.5 }, LED: { kind: 'led', at: [13.4, 17.4], r: 0.5 } },
  paint(g, t, part) {
    t.block(g, 0, 0, 18, 22.5, '#17191c', { high: 1.5, rx: 0.6 });
    headerPads(g, t, part.pads.filter(p => p.local).map(p => [p.local[0], p.local[1], nameOf(p)]), 9);
    for (const x of [5.3, 12.7]) t.block(g, x - 1.2, 7.2, 2.4, 2.4, '#c2c7cb', { high: 1.5, rx: 0.3 });
    usbShell(g, t, 9, -1);
    square(32, 4.6, 0.5, { height: 0.9 }).paint(draw('g', { transform: 'translate(9 12.2)' }, g), t, { value: 'ESP32-C3' });
    crystal(2, 1.6).paint(draw('g', { transform: 'translate(9 16.9)' }, g), t, { value: '40' });
    // The ceramic aerial and the matching parts before it.
    t.block(g, 6.4, 19.9, 5.2, 1.8, '#d9d4c3', { high: 1, rx: 0.2 });
    rect(g, 6.4, 19.9, 0.7, 1.8, TIN);
    rect(g, 10.9, 19.9, 0.7, 1.8, TIN);
    for (const [x, y] of [[7.2, 18.6], [9, 18.6], [10.8, 18.6], [5.4, 14], [12.6, 14], [5.4, 11], [12.6, 11]]) passive('C', 1, 0.5).paint(draw('g', { transform: `translate(${x} ${y})` }, g), t, {});
    for (const x of [4.6, 13.4]) led0603().paint(draw('g', { transform: `translate(${x} 17.4)` }, g), t);
    for (const [x, text] of [[5.3, 'BOOT'], [12.7, 'RST']]) t.say(g, x, 10.5, text, 0.8, '#e8ecf0');
  },
};

const charger = {
  ext: [0, -1, 17.2, 28], high: 4,
  spots: { RED: { kind: 'led', at: [2.6, 6.6], r: 0.55 }, BLUE: { kind: 'led', at: [14.6, 6.6], r: 0.55 } },
  paint(g, t, part) {
    t.block(g, 0, 0, 17.2, 28, '#1f4f9c', { high: 1.5, rx: 0.5 });
    const labels = ['IN+', 'IN-', 'OUT+', 'B+', 'B-', 'OUT-'];
    for (const [i, pad] of part.pads.entries()) {
      if (!pad.local) continue;
      const [x, y] = pad.local;
      dot(g, x, y, 1.15, GOLD);
      dot(g, x, y, 0.55, '#e9d28c');
      t.say(g, x, y < 14 ? y + 2 : y - 2, labels[Number(pad.name) - 1] ?? labels[i], 1, '#f1f4f8');
    }
    usbShell(g, t, 8.6, -1);
    for (const x of [2.6, 14.6]) led0603().paint(draw('g', { transform: `translate(${x} 6.6) scale(1.2)` }, g), t);
    gullwing(8, 3.9, 4.9, 1.27).paint(draw('g', { transform: 'translate(8.6 12.6)' }, g), t, { value: 'TP4056' });
    sot('SOT-23-6').paint(draw('g', { transform: 'translate(4.2 19.4) rotate(90)' }, g), t, { value: 'DW01' });
    gullwing(8, 3, 4.4, 0.65).paint(draw('g', { transform: 'translate(11.6 19.4) rotate(90)' }, g), t, { value: '8205' });
    for (const [x, y] of [[3, 10], [3, 12], [14.2, 10], [14.2, 12], [14.2, 14], [3, 15.4], [8.6, 17.6], [8, 21.4]]) passive(x > 8 ? 'C' : 'R', 1.6, 0.8).paint(draw('g', { transform: `translate(${x} ${y})` }, g), t, {});
  },
};

/** The PAM8403 board on its row of pins: the amplifier, two volume wheels and its parts. */
const amplifier = {
  ext: [-1.5, -1.8, 18.5, 27.2], high: 4,
  spots: { KNOBL: { kind: 'wheel', at: [14.2, 5.4], r: 3.4 }, KNOBR: { kind: 'wheel', at: [14.2, 20], r: 3.4 } },
  paint(g, t, part) {
    t.block(g, -1.5, -1.8, 20, 29, '#4c8a2f', { high: 2, rx: 0.8 });
    headerPads(g, t, part.pads.filter(p => p.local).map(p => [p.local[0], p.local[1], '']), 8);
    for (const [i, name] of ['', '', 'OUT+', 'OUT-', '', 'GND', 'VCC'].entries()) if (name) t.say(g, 2.9, i * 2.54, name, 1, '#f4f8ef');
    gullwing(16, 3.9, 9.9, 1.27).paint(draw('g', { transform: 'translate(7.6 12.7)' }, g), t, { value: 'PAM8403' });
    for (const y of [3.2, 22.2]) elko(3.4, 3.2).paint(draw('g', { transform: `translate(6.2 ${y})` }, g), t, { value: '' });
    for (const [x, y] of [[4.8, 7], [10.6, 7], [4.8, 18.4], [10.6, 18.4], [11.6, 12.7]]) passive('C', 1.6, 0.8).paint(draw('g', { transform: `translate(${x} ${y}) rotate(90)` }, g), t, {});
    for (const [y, name] of [[0.4, 'L'], [25.4, 'R']]) t.say(g, 14.2, y, name, 1.6, '#f4f8ef');
  },
};

/** The radio module of the ESP32-C3 boards of looks.js, its antenna at -y. */
const wroom02 = {
  ext: [-9, -13.1, 9, 6.9], high: 3,
  paint(g, t) {
    rect(g, -8.7, -12.7, 18, 20, '#000', { opacity: 0.3 });
    const art = pixels(g, -9, -13.1);
    radio(art, 9 * MM, 0, { w: 18 * MM, h: 20 * MM, aerial: 6 * MM, name: 'ESP32-C3-WROOM-02' });
    // The print on the lid, turned so that it can be read.
    if (!t.turn) return;
    const print = art.querySelector('.print');
    if (!print) return;
    const size = parseFloat(print.style.fontSize);
    const x = Number(print.getAttribute('x')) + 0.31 * size * print.textContent.length, y = Number(print.getAttribute('y')) - 0.36 * size;
    print.setAttribute('transform', `rotate(180 ${x} ${y})`);
  },
};

const rfm = {
  ext: [-8, -8, 8, 8], high: 2,
  paint(g, t, part) {
    t.block(g, -8, -8, 16, 16, '#1c5e43', { high: 1.5, rx: 0.3 });
    for (let y = -7; y <= 7; y += 2) {
      for (const x of [-8, 8]) {
        rect(g, x < 0 ? x : x - 1.3, y - 0.6, 1.3, 1.2, GOLD);
        dot(g, x, y, 0.45, '#10331f');
      }
    }
    square(28, 5, 0.65).paint(draw('g', { transform: 'translate(-1.2 1.4)' }, g), t, { value: 'SX1276' });
    crystal(3.2, 2.5).paint(draw('g', { transform: 'translate(3.6 -1.8)' }, g), t, { value: '32' });
    for (const [x, y] of [[-3.6, -3.4], [-1.6, -3.4], [0.4, -3.4], [3.6, 2], [3.6, 4], [-1.2, 5.6], [0.8, 5.6]]) passive('C', 1, 0.5).paint(draw('g', { transform: `translate(${x} ${y})` }, g), t, {});
    t.say(g, 0, -5.8, mark(part.value), 1.7, '#eef4f0');
  },
};

/** The Ra-02 radio module: a dark board with half holes on two sides, the shield and the aerial socket. */
const ra02 = {
  ext: [-8.5, -8.5, 8.5, 8.5], high: 3,
  paint(g, t, part) {
    t.block(g, -8.5, -8.5, 17, 17, '#1b2226', { high: 1.5, rx: 0.3 });
    for (let x = -7; x <= 7; x += 2) {
      for (const side of [-1, 1]) {
        rect(g, x - 0.6, side < 0 ? -8.5 : 7, 1.2, 1.5, GOLD);
        draw('path', { d: `M${x - 0.42} ${side * 8.5}a.42 .42 0 0 ${side < 0 ? 0 : 1} .84 0Z`, fill: '#6f5a22' }, g);
      }
    }
    // The shield leaves a corner free for the aerial socket.
    const d = 'M-7-6H7V6H-3V2H-7Z';
    draw('path', { d, fill: '#000', opacity: 0.34, transform: 'translate(.3 .3)' }, g);
    draw('path', { d, fill: '#c9ced1', stroke: '#8d9398', 'stroke-width': 0.2, 'stroke-linejoin': 'round' }, g);
    draw('path', { d, fill: `url(#sheen${t.way})` }, g);
    t.block(g, -7.4, 3.6, 2.8, 2.8, '#b9bfc4', { high: 1.2, rx: 0.3 });
    t.round(g, -6, 5, 1.05, GOLD, { shade: false });
    dot(g, -6, 5, 0.7, '#e8e6dc');
    dot(g, -6, 5, 0.3, GOLD);
    t.say(g, 0.6, -0.6, 'Ra-02', 2.6, '#33383d', part.angle);
  },
};

/** The 0.96 inch OLED module: its board with four holes, the glass and the lit area in it. */
const oled96 = {
  ext: [-9.84, -1.9, 17.46, 25.9], high: 4,
  spots: { '': { kind: 'screen', box: [-7.05, 5.6, 21.74, 10.86], turn: 0 } },
  paint(g, t, part) {
    t.block(g, -9.84, -1.9, 27.3, 27.8, '#1d4386', { high: 2, rx: 0.8 });
    for (const x of [-7.7, 15.32]) for (const y of [0.3, 23.8]) dot(g, x, y, 1.2, '#0b1830', { stroke: '#c9ced2', 'stroke-width': 0.5 });
    for (const [i, name] of ['GND', 'VCC', 'SCL', 'SDA'].entries()) {
      dot(g, i * 2.54, 0, 0.85, GOLD);
      rect(g, i * 2.54 - 0.32, -0.32, 0.64, 0.64, '#f0dc9c');
      t.say(g, i * 2.54, 1.9, name, 0.9, '#eef2f8');
    }
    t.block(g, -8.9, 3.4, 25.4, 16, '#0b0e12', { high: 1.5, rx: 0.3 });
    // The flexible cable folded round the lower edge.
    rect(g, -0.8, 19.4, 9.2, 3, '#a8641f', { opacity: 0.9 });
    let d = '';
    for (let x = 0; x < 8; x += 0.7) d += `M${x} 19.6v2.6`;
    line(g, d, '#e2b45c', 0.2);
  },
};

/** The 0.91 inch OLED module, 128 by 32, long along y; its pins are at the near end. */
const oled91 = {
  ext: [-2.19, -1.5, 9.81, 36.5], high: 4,
  spots: { '': { kind: 'screen', box: [7.71, 5.6, 22.38, 5.58], turn: 90 } },
  paint(g, t) {
    t.block(g, -2.19, -1.5, 12, 38, '#1d4386', { high: 2, rx: 0.6 });
    for (const [i, name] of ['GND', 'VCC', 'SCL', 'SDA'].entries()) {
      dot(g, i * 2.54, 0, 0.85, GOLD);
      rect(g, i * 2.54 - 0.32, -0.32, 0.64, 0.64, '#f0dc9c');
      t.say(g, i * 2.54, 1.8, name, 0.85, '#eef2f8', -90);
    }
    t.block(g, -1.7, 3.2, 11.5, 30, '#0b0e12', { high: 1.5, rx: 0.3 });
    rect(g, 0.6, 33.2, 6.8, 2.2, '#a8641f');
  },
};

// ---------------------------------------------------------------- through-hole parts; KiCad's names carry their sizes

/** A round pin of tin at each pad. */
const pins = (g, part, r = 0.5) => { for (const { local: at } of part.pads) if (at) dot(g, ...at, r, TIN); };

/** A DIP case on the middle of its pads, which need not start at the origin; in a socket if the name says so. */
function dipAt(count, w, part, socketed) {
  const half = Math.ceil(count / 2), [x1, y1, x2, y2] = boxOfPads(part, 0, 0);
  const round = v => Math.round(v * 100) / 100 || 0;
  const dx = round((x1 + x2 - w) / 2), dy = round((y1 + y2) / 2 - (half - 1) * 1.27);
  const chip = dip(count, w), [a, b, c, d] = socketed ? [-1.6, -1.27, w + 1.6, (half - 1) * 2.54 + 1.27] : chip.ext;
  return {
    ext: [a + dx, b + dy, c + dx, d + dy], high: chip.high,
    paint(g, t) {
      const at = dx || dy ? draw('g', { transform: `translate(${dx} ${dy})` }, g) : g;
      if (socketed) {
        t.block(at, a, b, c - a, d - b, '#121416', { high: 2.5, rx: 0.3 });
        rect(at, a + 0.35, b + 0.35, c - a - 0.7, d - b - 0.7, 'none', { stroke: '#3b4046', 'stroke-width': 0.18, rx: 0.2 });
      }
      chip.paint(at, t, part);
    },
  };
}

/** A DIP case: pin 1 at the origin, the rows `w` apart. */
function dip(count, w) {
  const half = Math.ceil(count / 2), h = half * 2.54 - 0.3, y = -1.27 + 0.15, x = 0.62, wide = w - 2 * x;
  return {
    ext: [-0.4, y, w + 0.4, y + h], high: 3.5,
    paint(g, t, part) {
      for (let i = 0; i < half; i++) {
        for (const side of [0, 1]) {
          rect(g, side ? w - x - 0.05 : -0.2, i * 2.54 - 0.72, x + 0.25, 1.44, TIN, { rx: 0.1 });
          rect(g, side ? w - 0.25 : -0.25, i * 2.54 - 0.25, 0.5, 0.5, '#e8eaec');
        }
      }
      t.block(g, x, y, wide, h, '#232629', { high: 3.5, rx: 0.2 });
      draw('path', { d: `M${w / 2 - 0.8} ${y}a.8 .8 0 0 0 1.6 0Z`, fill: '#0e0f11' }, g);
      dot(g, x + 0.8, y + 1.1, 0.35, '#111315', { stroke: '#4a4f55', 'stroke-width': 0.08 });
      const name = mark(part.value, 12);
      t.say(g, w / 2, y + h / 2, name, fit(name, h * 0.82, Math.min(1.5, wide * 0.3)), INK, -90);
    },
  };
}

/** A body on two wires, from pad 1 at the origin to pad 2 at `pitch`. */
function axial(l, d, pitch, body) {
  const x = (pitch - l) / 2;
  return {
    ext: [-0.5, -d / 2, pitch + 0.5, d / 2], high: d,
    paint(g, t, part) {
      line(g, `M0 0H${pitch}`, '#8f9599', 0.7);
      line(g, `M0-.12H${pitch}`, '#e2e5e7', 0.25);
      body(g, t, part, x, l, d);
    },
  };
}
const RINGS = ['#17181a', '#6b4021', '#b3302a', '#d07a2c', '#d8b93a', '#2f7d45', '#2f58a8', '#74489a', '#7f858a', '#e6e6e0'];
function axialResistor(g, t, part, x, l, d) {
  t.block(g, x, -d / 2, l, d, '#c5a87c', { high: d, rx: d * 0.35 });
  const digits = code(part.value).match(/^\d{3}$/) ? [...code(part.value)] : [];
  for (const [i, digit] of digits.entries()) rect(g, x + l * (0.17 + 0.17 * i), -d / 2, l * 0.08, d, RINGS[digit], { opacity: 0.88 });
  rect(g, x + l * 0.76, -d / 2, l * 0.08, d, '#a8853a', { opacity: 0.88 });
}
/** The ring is at the cathode, which is pad 1. */
const axialDiode = glass => (g, t, part, x, l, d) => {
  t.block(g, x, -d / 2, l, d, glass ? '#a9552f' : '#232629', { high: d, rx: glass ? d * 0.35 : 0.2 });
  rect(g, x + l * 0.12, -d / 2, l * 0.13, d, glass ? '#17181a' : '#b9bec3');
  if (!glass) t.say(g, x + l * 0.62, 0, mark(part.value), fit(mark(part.value), l * 0.66, d * 0.45));
};
/** Stands on one end: its body over pad 1, the wire bent over to the other. */
const upright = (d, pitch, fill) => ({
  ext: [-d / 2, -d / 2, pitch + 0.5, d / 2], high: 6,
  paint(g, t) { t.round(g, 0, 0, d / 2, fill, { high: 6 }); line(g, `M0 0H${pitch}`, '#c6cbce', 0.6); },
});
const DIODES = { 'DO-35': [4, 2, true], 'DO-34': [3, 1.7, true], 'DO-41': [5.2, 2.7], 'DO-15': [7.6, 3.6], 'DO-201AD': [9.5, 5.3], 'A-405': [5.2, 2.7] };
const diode = (name, pitch) => { const [l, d, glass] = DIODES[name] ?? []; return l && axial(l, d, pitch, axialDiode(glass)); };

/** Capacitors that stand between two pads. */
const discCap = (d, w, pitch) => ({
  ext: [(pitch - d) / 2, -w / 2, (pitch + d) / 2, w / 2], high: 6,
  paint(g, t, part) { pins(g, part); t.block(g, (pitch - d) / 2, -w / 2, d, w, '#b5834a', { high: 5, rx: w / 2 }); },
});
const boxCap = (l, w, pitch) => ({
  ext: [(pitch - l) / 2, -w / 2, (pitch + l) / 2, w / 2], high: 7,
  paint(g, t, part) {
    pins(g, part);
    t.block(g, (pitch - l) / 2, -w / 2, l, w, '#9c2f27', { high: 6, rx: 0.2 });
    t.say(g, pitch / 2, 0, mark(part.value), fit(mark(part.value), l * 0.8, w * 0.4), '#ecd9d5');
  },
});
/** An aluminium can from above: the scored lid, and the sleeve with its stripe at the minus pad, which is pad 2. */
const can = (d, pitch) => ({
  ext: [(pitch - d) / 2, -d / 2, (pitch + d) / 2, d / 2], high: 11,
  paint(g, t) {
    const c = pitch / 2, r = d / 2, a = r * 0.5, b = r * 0.866;
    t.round(g, c, 0, r, '#25303f', { high: 7 });
    draw('path', { d: `M${c + b} ${-a}A${r} ${r} 0 0 1 ${c + b} ${a}Z`, fill: '#b9bfc5' }, g);
    dot(g, c, 0, r * 0.84, '#b7bcc0');
    dot(g, c, 0, r * 0.84, `url(#dome${t.way})`);
    line(g, `M${c - r * 0.5} 0h${r}M${c} ${-r * 0.5}v${r}`, '#858b90', r * 0.05);
  },
});

const lamp = d => ({
  ext: [1.27 - d / 2 - 0.4, -d / 2, 1.27 + d / 2 + 0.4, d / 2], high: 8, spots: { '': { kind: 'led', at: [1.27, 0], r: d * 0.42 } },
  paint(g, t, part) {
    const color = Object.keys(LAMPS).find(name => String(part.value).toLowerCase().includes(name));
    // A value without a colour is a red LED, as the engine takes it; a clear case stays grey until lit.
    const tint = color ?? (/clear|white|ir/i.test(part.footprint.split(':').pop().slice(4)) ? null : 'red');
    const fill = tint ? `color-mix(in srgb, ${LAMPS[tint]} ${d <= 3 ? 75 : 55}%, #26282a)` : '#b9bcb9', r = d / 2 + 0.4;
    pins(g, part);
    // The rim, flat on the side of the cathode.
    draw('path', { d: `M${1.27 - r * 0.88} ${-r * 0.47}A${r} ${r} 0 1 1 ${1.27 - r * 0.88} ${r * 0.47}Z`, fill }, g);
    t.round(g, 1.27, 0, d / 2, fill, { high: 5 });
  },
});

const to92 = {
  high: 5,
  paint(g, t, part) {
    pins(g, part);
    const [cx] = middle0(part), d = `M${cx - 2.1} 1.5A2.4 2.4 0 1 1 ${cx + 2.1} 1.5Z`;
    draw('path', { d, fill: '#000', opacity: 0.34, transform: 'translate(.3 .3)' }, g);
    draw('path', { d, fill: '#25282b' }, g);
    draw('path', { d, fill: `url(#sheen${t.way})` }, g);
    t.say(g, cx, 0.4, mark(part.value, 8), fit(mark(part.value, 8), 3.9, 0.8));
  },
};
const middle0 = part => { const xs = part.pads.map(pad => pad.local?.[0] ?? 0); return [(Math.min(...xs) + Math.max(...xs)) / 2]; };
/** TO-220 that stands: the case and the edge of its tab. */
const to220up = {
  ext: [-2.46, -3.15, 7.54, 1.25], high: 12,
  paint(g, t, part) {
    pins(g, part, 0.55);
    t.block(g, -2.46, -3.15, 10, 1.3, '#b3b8bc', { high: 7, rx: 0.1 });
    t.block(g, -2.46, -1.85, 10, 3.1, '#232629', { high: 7, rx: 0.2 });
    t.say(g, 2.54, -0.3, mark(part.value), fit(mark(part.value), 9, 1.3));
  },
};
/** DPAK and D2PAK: the legs from `end` to the case at `front`, the tab at +x. */
const dpak = (end, front, tab, w) => ({
  ext: [end, -w / 2, tab, w / 2], high: 2.3,
  paint(g, t, part) {
    for (const { local: at } of part.pads) if (at && at[0] < front) rect(g, end, at[1] - 0.4, front - end + 0.1, 0.8, TIN);
    t.block(g, tab - 3, -w * 0.42, 3, w * 0.84, '#b3b8bc', { high: 1, rx: 0.2 });
    t.block(g, front, -w / 2, tab - 1.3 - front, w, '#232629', { high: 2.3, rx: 0.2 });
    t.say(g, (tab - 1.3 + front) / 2, 0, mark(part.value), fit(mark(part.value), w * 0.85, 1.3), INK, -90);
  },
});
/** A diode in a small case: the ring at pad 1. */
const smallDiode = (l, w, reach) => ({
  ext: [-reach, -w / 2, reach, w / 2], high: 1.2,
  paint(g, t, part) {
    for (const x of [-reach, reach - 0.7]) rect(g, x, -w * 0.22, 0.7, w * 0.44, TIN);
    t.block(g, -l / 2, -w / 2, l, w, '#202327', { high: 1.2, rx: 0.1 });
    rect(g, -l * 0.38, -w / 2, l * 0.13, w, '#b9bec3');
    t.say(g, l * 0.1, 0, mark(part.value, 8), fit(mark(part.value, 8), l * 0.58, w * 0.4));
  },
});
/** A moulded tantalum capacitor: the band is at the plus side, pad 1. */
const tantalum = (l, w) => ({
  ext: [-l / 2, -w / 2, l / 2, w / 2], high: 1.9,
  paint(g, t, part) {
    for (const x of [-l / 2 - 0.1, l / 2 - 0.4]) rect(g, x, -w * 0.32, 0.5, w * 0.64, TIN);
    t.block(g, -l / 2 + 0.05, -w / 2, l - 0.1, w, '#c79a3a', { high: 1.9, rx: 0.12 });
    rect(g, -l / 2 + 0.05, -w / 2, l * 0.17, w, '#6a4a12');
    t.say(g, l * 0.07, 0, mark(part.value), fit(mark(part.value), l * 0.62, w * 0.34), '#3a2808');
  },
});
/** An LED of a metric size, as the one of 0603. */
const lampOf = (l, w) => ({ ext: [-l / 2, -w / 2, l / 2, w / 2], high: 0.7, spots: { '': { kind: 'led', at: [0, 0], r: w * 0.5 } }, paint: (g, t) => led0603().paint(draw('g', { transform: `scale(${l / 1.6} ${w / 0.8})` }, g), t) });
const hc49 = (pitch = 4.88) => ({
  ext: [pitch / 2 - 5.5, -2.3, pitch / 2 + 5.5, 2.3], high: 4,
  paint(g, t, part) {
    pins(g, part);
    t.block(g, pitch / 2 - 5.5, -2.3, 11, 4.6, '#aeb4b8', { high: 3.5, rx: 2.3 });
    rect(g, pitch / 2 - 4.9, -1.75, 9.8, 3.5, '#c3c8cb', { rx: 1.75 });
    t.say(g, pitch / 2, 0, mark(part.value), fit(mark(part.value), 7, 1.2), '#50565c');
  },
});
/** A trimmer: a blue block, its screw is what turns. */
const trimpot = (x, y, w, h, sx, sy) => ({
  ext: [x, y, x + w, y + h], high: 6, spots: { '': { kind: 'knob', at: [sx, sy], r: 1.1 } },
  paint(g, t) {
    t.block(g, x, y, w, h, '#27508f', { high: 5, rx: 0.2 });
  },
});
/** The cube of a relay such as the SRD. */
const cube = (x, y, w, h) => ({
  ext: [x, y, x + w, y + h], high: 15,
  paint(g, t, part) {
    t.block(g, x, y, w, h, '#27549c', { high: 7, rx: 0.3 });
    rect(g, x + 0.5, y + 0.5, w - 1, h - 1, 'none', { stroke: '#1b3a6d', 'stroke-width': 0.2, rx: 0.2 });
    t.say(g, x + w / 2, y + h / 2, mark(part.value, 14), fit(mark(part.value, 14), w * 0.85, 1.7), '#c5cfdf');
  },
});
/** A socket in a shell of sheet metal, open towards `way`: 1 for +y, -1 for -y, 0 for +x. */
const shell = ([x1, y1, x2, y2], way) => ({
  ext: [x1, y1, x2, y2], high: 4,
  paint(g, t) {
    t.block(g, x1, y1, x2 - x1, y2 - y1, '#bfc4c8', { high: 3, rx: 0.3 });
    const lip = 0.5;
    if (way) rect(g, x1, way > 0 ? y2 - lip : y1, x2 - x1, lip, '#dfe2e4', { 'data-mouth': `0 ${way}` });
    else rect(g, x2 - lip, y1, lip, y2 - y1, '#dfe2e4', { 'data-mouth': '1 0' });
    line(g, `M${(x1 + x2) / 2} ${y1 + 0.5}V${(y1 + y2) / 2}`, '#8a9198', 0.15);
  },
});
/** An Espressif module: its board, lid and aerial, with the aerial at -y. */
const espModule = (w, top, h, aerial, name) => ({
  ext: [-w / 2, top, w / 2, top + h], high: 3.1,
  paint(g) {
    rect(g, -w / 2 + 0.3, top + 0.4, w, h, '#000', { opacity: 0.3 });
    radio(pixels(g, -w / 2, top), (w / 2) * MM, 0, { w: w * MM, h: h * MM, aerial: aerial * MM, name });
  },
});
const ESP = [
  [/^ESP32-WROOM-32/, 18, -15.74, 25.5], [/^ESP32-S3-WROOM/, 18, -12.75, 25.5], [/^ESP32-S2-WROOM|^ESP32-S2-WROVER/, 18, -15.5, 31],
  [/^ESP32-C6-WROOM/, 18, -12.75, 25.5], [/^ESP32-C3-WROOM/, 18, -13.1, 20], [/^ESP-?(?:12|WROOM-02)/, 16, -12, 24],
];
const esp = (match, part) => {
  const [, w, top, h] = ESP.find(([pattern]) => pattern.test(match.input)) ?? [];
  // Drawn only where the pads lie as in KiCad's own footprint.
  const [x1, y1, x2, y2] = w ? boxOfPads(part, 0, 0) : [];
  return w && x1 > -w / 2 - 1.5 && x2 < w / 2 + 1.5 && y1 > top && y2 < top + h + 1.5 ? espModule(w, top, h, 6, match.input.split('_')[0]) : null;
};
/** A Raspberry Pi Pico on its pins, the first one at the origin. */
const pico = {
  ext: [-1.61, -2.67, 19.39, 49.63], high: 4,
  paint(g, t) {
    t.block(g, -1.61, -1.37, 21, 51, '#1a6b3c', { high: 2, rx: 0.5 });
    for (const x of [0, 17.78]) for (let i = 0; i < 20; i++) { dot(g, x, i * 2.54, 0.8, GOLD); rect(g, x - 0.3, i * 2.54 - 0.3, 0.6, 0.6, '#e9d28c'); }
    usbShell(g, t, 8.89, -2.67);
    square(56, 7, 0.4).paint(draw('g', { transform: 'translate(8.89 22.5)' }, g), t, { value: 'RP2040' });
    gullwing(8, 3.9, 4.9, 1.27).paint(draw('g', { transform: 'translate(8.89 33) scale(.8)' }, g), t, { value: 'FLASH' });
    crystal(3.2, 2.5).paint(draw('g', { transform: 'translate(8.89 15.4)' }, g), t, { value: '12' });
    t.block(g, 4.2, 9.2, 3.2, 4.2, '#e6e8e6', { high: 1.5, rx: 0.3 });
    for (const [x, y] of [[12, 8], [12, 10], [12, 12], [5, 17.5], [12.8, 17.5], [5, 28], [12.8, 28]]) passive('C', 1, 0.5).paint(draw('g', { transform: `translate(${x} ${y})` }, g), t, {});
  },
};
/** Pins in two rows. */
const doubleHeader = (count, pitch) => ({
  ext: [-pitch / 2, -pitch / 2, pitch * 1.5, (count - 0.5) * pitch], high: 8, through: true,
  paint(g, t) { for (const x of [0, pitch]) header(count, pitch).paint(draw('g', { transform: `translate(${x} 0)` }, g), t); },
});

/** A GY-521 style MPU6050 board on a row of eight pins along +x, its body towards +y. */
const gyro = {
  ext: [-1.7, -1.8, 19.5, 14.2], high: 3, through: true,
  paint(g, t) {
    t.block(g, -1.7, -1.8, 21.2, 16, '#1d4f9c', { high: 2, rx: 0.6 });
    for (const [i, name] of ['INT', 'AD0', 'XCL', 'XDA', 'SDA', 'SCL', 'GND', 'VCC'].entries()) {
      headerPads(g, t, [[i * 2.54, 0]], 0);
      t.say(g, i * 2.54, 2.7, name, 0.95, '#e8ecf0', -90);
    }
    for (const x of [1, 16.8]) dot(g, x, 11.6, 1.5, '#0b1830', { stroke: GOLD, 'stroke-width': 0.4 });
    square(24, 4, 0.5).paint(draw('g', { transform: 'translate(8.9 9)' }, g), t, { value: 'MPU6050' });
    for (const [x, y] of [[4.8, 7], [4.8, 9], [4.8, 11], [13, 7], [13, 9], [13, 11]]) passive('C', 1.6, 0.8).paint(draw('g', { transform: `translate(${x} ${y})` }, g), t, {});
  },
};
/** A DRV8833 board of twelve pins: outputs at x 1.27, inputs and supply at x 16.51. */
const bridgeBoard = {
  ext: [0, -15.6, 17.8, 0.4], high: 3, through: true,
  paint(g, t) {
    t.block(g, 0, -15.6, 17.8, 16, '#6a2c8a', { high: 2, rx: 0.6 });
    headerPads(g, t, ['EEP', 'OUT1', 'OUT2', 'OUT3', 'OUT4', 'ULT'].map((name, i) => [1.27, -13.97 + i * 2.54, name]), 8.89);
    headerPads(g, t, ['IN1', 'IN2', 'VCC', 'GND', 'IN3', 'IN4'].map((name, i) => [16.51, -1.27 - i * 2.54, name]), 8.89);
    square(16, 4, 0.65).paint(draw('g', { transform: 'translate(8.9 -8.6)' }, g), t, { value: 'DRV8833' });
    for (const y of [-13, -3.4]) passive('C', 2, 1.25).paint(draw('g', { transform: `translate(8.9 ${y})` }, g), t, {});
  },
};
/** A resistor in a box, on two pads `pitch` apart. */
const boxResistor = (l, w, pitch) => ({
  ext: [(pitch - l) / 2, -w / 2, (pitch + l) / 2, w / 2], high: 3,
  paint(g, t, part) {
    pins(g, part);
    axialResistor(g, t, part, (pitch - l) / 2, l, w);
  },
});

// ---------------------------------------------------------------- which drawing

const number = text => Number(text);
/** Footprint names, without their library, and the drawing for each. */
const RULES = [
  [/^R_\d+_(\d\d)(\d\d)Metric/, m => passive('R', m[1] / 10, m[2] / 10)],
  [/^C_\d+_(\d\d)(\d\d)Metric/, m => passive('C', m[1] / 10, m[2] / 10)],
  [/^LED_0603/, () => led0603()],
  [/^LED_WS2812B.*5\.0x5\.0/, () => pixel],
  [/^D_SMA/, () => sma],
  [/^(T?SOT-23(?:-[568])?)(?:_|$)/, m => SOT[m[1]] && sot(m[1])],
  [/^SOT-223/, () => SOT223],
  [/^(?:SOIC|TSSOP|SSOP|MSOP)-(\d+)W?(?:-\dEP)?_([\d.]+)x([\d.]+)mm_P([\d.]+)mm/, m => gullwing(number(m[1]), number(m[2]), number(m[3]), number(m[4]))],
  [/^(?:L|T)?QFP-(\d+)_([\d.]+)x[\d.]+mm_P([\d.]+)mm/, m => square(number(m[1]), number(m[2]), number(m[3]), { legs: true, height: 1.5 })],
  [/^QFN-(\d+).*?_([\d.]+)x[\d.]+mm_P([\d.]+)mm/, m => square(number(m[1]), number(m[2]), number(m[3]))],
  [/^DFN-(\d+).*?_([\d.]+)x[\d.]+mm_P([\d.]+)mm/, m => square(number(m[1]), number(m[2]), number(m[3]), { sides: 2 })],
  [/^LGA-(\d+)_([\d.]+)x[\d.]+mm_P([\d.]+)mm/, m => square(number(m[1]), number(m[2]), number(m[3]), { lga: true })],
  [/^TO-220-3_Horizontal/, () => TO220],
  [/^CP_Elec_([\d.]+)x/, m => elko(number(m[1]) + 0.3, number(m[1]))],
  [/^L_.*?(?:FNR|_)(\d\d)\d\d/, m => coil(m[1] / 10)],
  [/^L_\d+_(\d\d)(\d\d)Metric/, m => coil(m[1] / 10)],
  [/^Crystal_SMD_(\d\d)(\d\d)/, m => crystal(m[1] / 10, m[2] / 10)],
  [/^PinHeader_1x(\d+)_P([\d.]+)mm_Vertical/, (m, part) => (/PAM8403/i.test(part.value) ? amplifier : header(number(m[1]), number(m[2])))],
  [/^PinSocket_1x(\d+)_P([\d.]+)mm_Vertical/, m => socket(number(m[1]), number(m[2]))],
  [/^PinSocket_1x(\d+)_P([\d.]+)mm_Horizontal/, m => sideSocket(number(m[1]), number(m[2]))],
  [/^JST_XH_B(\d+)B/, m => jst(number(m[1]), 2.5)],
  [/^JST_PH_B(\d+)B/, m => jst(number(m[1]), 2)],
  [/^TerminalBlock.*?_1x(\d+).*?_P([\d.]+)mm/, m => screws(number(m[1]), number(m[2]))],
  [/^TerminalBlock_bornier-(\d+)_P([\d.]+)mm/, m => screws(number(m[1]), number(m[2]), 3.75)],
  [/^AMASS_XT60IPW-[MF]/, () => xt60],
  [/(?:^|[_-])RA-0[12](?:[_-]|$)/i, () => ra02],
  [/^USB_C_/, () => usbC],
  [/^SMA_.*Edge/, () => smaEdge],
  [/^Battery(?:Holder)?_/, (m, part) => cell(...boxOfPads(part, 6, 4))],
  [/^Slide_Switch_SPDT_P3mm/, () => slide()],
  [/^SW_SPST_PTS645/, () => tact(6, 4.6, [-2.25, 2.25], 1.7)],
  [/^SW_SPST_PTS810/, () => PTS810],
  [/^SW_(?:PUSH|SPST)[-_]?6(?:x6|mm)/i, () => tact(6, 4.6, [-2.25, 2.25], 1.7)],
  [/^Push_Button_W12mm/, () => push12],
  [/^RotaryEncoder_Alps_EC11/, () => encoder],
  [/^Buzzer_12x9\.5/, () => buzzer],
  [/^SolderJumper-([23])_/, m => solder(m[1] === '3')],
  [/^ESP32-DevKitC/, () => devkit],
  [/^ESP32-C3-SuperMini/, () => superMini],
  [/^TP4056_USBC/, () => charger],
  [/^ESP32-C3-WROOM-02/, () => wroom02],
  [/^HOPERF_RFM9X/, () => rfm],
  [/^OLED_SSD1306_0\.96/, () => oled96],
  [/^ER_OLEDM0\.91/, () => oled91],
  [/^R_Box_L([\d.]+)mm_W([\d.]+)mm_P([\d.]+)mm/, m => boxResistor(number(m[1]), number(m[2]), number(m[3]))],
  [/^MPU6050_Breakout/, (m, part) => (part.pads.length === 8 ? gyro : null)],
  [/^DRV8833$/, (m, part) => (part.pads.length === 12 ? bridgeBoard : null)],
  [/^MountingHole/, () => ({ ext: null })],
  // Common parts of KiCad's libraries, with the sizes from their names.
  [/^(?:CER)?P?DIP-(\d+)_W([\d.]+)mm/, (m, part) => dipAt(number(m[1]), number(m[2]), part, /Socket/i.test(m.input))],
  [/^R_Axial_.*?_L([\d.]+)mm_D([\d.]+)mm_P([\d.]+)mm_Horizontal/, m => axial(number(m[1]), number(m[2]), number(m[3]), axialResistor)],
  [/^R_Axial_.*?_D([\d.]+)mm_P([\d.]+)mm_Vertical/, m => upright(number(m[1]), number(m[2]), '#c5a87c')],
  [/^D_(DO-\d+(?:AD)?|A-405).*?_P([\d.]+)mm_Horizontal/, m => diode(m[1], number(m[2]))],
  [/^C_Disc_D([\d.]+)mm_W([\d.]+)mm_P([\d.]+)mm/, m => discCap(number(m[1]), number(m[2]), number(m[3]))],
  [/^C_Rect_L([\d.]+)mm_W([\d.]+)mm_P([\d.]+)mm/, m => boxCap(number(m[1]), number(m[2]), number(m[3]))],
  [/^CP?_Radial_D([\d.]+)mm_(?:H[\d.]+mm_)?P([\d.]+)mm/, m => can(number(m[1]), number(m[2]))],
  [/^LED_D([\d.]+)mm(?:_(?:Clear|FlatTop|IR\w+|H\w+))?(?:-2)?$/, m => lamp(number(m[1]))],
  [/^TO-92/, (m, part) => { const [cx] = middle0(part); return { ...to92, ext: [cx - 2.4, -2.5, cx + 2.4, 1.5] }; }],
  [/^TO-220(?:F)?-3_Vertical/, () => to220up],
  [/^TO-252-[23]/, () => dpak(-5.81, -3.1, 4.11, 6.5)],
  [/^TO-263-[23]/, () => dpak(-9.32, -4.6, 5.62, 10)],
  [/^D_SOD-123/, () => smallDiode(2.8, 1.8, 1.9)],
  [/^D_SOD-323/, () => smallDiode(1.8, 1.3, 1.3)],
  [/^D_SMB/, () => smallDiode(4.6, 4, 2.8)],
  [/^D_SMC/, () => smallDiode(7, 6, 4)],
  [/^D_\d+_(\d\d)(\d\d)Metric/, m => smallDiode(m[1] / 10, m[2] / 10, m[1] / 20)],
  [/^LED_\d+_(\d\d)(\d\d)Metric/, m => lampOf(m[1] / 10, m[2] / 10)],
  [/^CP_EIA-(\d\d)(\d\d)/, m => tantalum(m[1] / 10, m[2] / 10)],
  [/^Fuse_\d+_(\d\d)(\d\d)Metric/, m => passive('C', m[1] / 10, m[2] / 10)],
  [/^Crystal_HC(?:49|18|50|51).*Vertical/, (m, part) => hc49(boxOfPads(part, 0, 0)[2])],
  [/^PinHeader_2x(\d+)_P([\d.]+)mm_Vertical/, m => doubleHeader(number(m[1]), number(m[2]))],
  [/^USB_(?:Micro|Mini)-?A?B/i, (m, part) => { const [x1, y1, x2] = boxOfPads(part, 0, 0); return shell([Math.max(x1, -3.75), y1 + 0.4, Math.min(x2, 3.75), y1 + 5.4], 1); }],
  [/^USB_B_OST/, () => shell([-1.49, -4.8, 15.01, 7.3], 0)],
  [/^USB_A_.*48037/, () => shell([-9.38, -6, 9.38, 6], 1)],
  [/^Relay_SPDT_SANYOU_SRD/, () => cube(-1.3, -7.7, 19.6, 15.4)],
  [/^Potentiometer_Bourns_3296W/, () => trimpot(-7.3, -2.41, 9.53, 4.83, 1, 1.2)],
  [/^ESP(?:32|-)/, esp],
  [/^RaspberryPi_Pico(?:_W)?_Common/, (m, part) => (Math.abs(part.pads[0]?.local?.[0] ?? 9) < 0.1 && part.pads.length >= 40 ? pico : null)],
];

/** The pads of a part in its own coordinates, with some room around them. */
function boxOfPads(part, x, y) {
  const points = part.pads.map(pad => pad.local).filter(Boolean);
  const xs = points.map(p => p[0]), ys = points.map(p => p[1]);
  return [Math.min(...xs) - x, Math.min(...ys) - y, Math.max(...xs) + x, Math.max(...ys) + y];
}

/** The centre of a pad, from its outline. */
export function centre(pad) {
  // Points are written as M or L and two numbers; a round pad adds a line of no length.
  const points = [...pad.d.matchAll(/[ML](-?[\d.]+) (-?[\d.]+)/g)];
  const xs = points.map(m => Number(m[1])), ys = points.map(m => Number(m[2]));
  return [(Math.min(...xs) + Math.max(...xs)) / 2, (Math.min(...ys) + Math.max(...ys)) / 2];
}

/** A pad's centre in the coordinates of its footprint. */
function local(part, pad) {
  const [x, y] = centre(pad), [u, v] = turned([x - part.at[0], y - part.at[1]], -part.angle);
  return [u, part.back ? -v : v];
}

/**
 * The drawing of a part: `ext` in footprint coordinates (null if there is nothing to draw), its height
 * `high`, `spots` where it moves or shines, `through` if its pins stay reachable through it, and
 * `paint(g)`. Answers null for a footprint that is not known.
 */
export function plan(part) {
  const name = String(part.footprint).split(':').pop();
  const withPads = () => ({ ...part, pads: part.pads.map(pad => ({ ...pad, local: local(part, pad) })) });
  for (const [pattern, make] of RULES) {
    const match = name.match(pattern);
    if (!match) continue;
    const full = withPads(), made = make(match, full);
    if (!made) continue;
    return { spots: {}, high: 0, ...made, paint: g => made.paint?.(g, tools(part), full) };
  }
  return null;
}

/** The middle of a part's pads, in its own coordinates. */
export function middle(part) {
  const points = part.pads.map(pad => local(part, pad)), xs = points.map(p => p[0]), ys = points.map(p => p[1]);
  return [(Math.min(...xs) + Math.max(...xs)) / 2, (Math.min(...ys) + Math.max(...ys)) / 2];
}

/** What the letters of a reference say about a part with two pads. */
const TWO = { R: 'R', RN: 'R', RV: 'R', TH: 'R', FB: 'C', C: 'C', F: 'C' };
/** For a footprint without a drawing: a resistor, capacitor or diode by its reference, or a case with legs at its pads. */
export function unknown(part) {
  const [x, y, w, h] = part.box, long = Math.max(w, h), short = Math.min(w, h);
  const letters = String(part.ref ?? part.id ?? '').match(/^[A-Z]+/)?.[0] ?? '';
  const two = part.pads.length === 2 && long > short * 1.2;
  return {
    spots: {}, high: 1,
    paint(g) {
      const t = tools({ ...part, at: [0, 0], angle: 0, back: false }), spots = part.pads.map(centre);
      if (two && (TWO[letters] || letters === 'D')) {
        const [a, b] = spots, turn = (Math.atan2(b[1] - a[1], b[0] - a[0]) * 180) / Math.PI;
        const l = Math.max(long * 0.86, Math.hypot(b[0] - a[0], b[1] - a[1])), thick = Math.min(short, l * 0.5);
        const inner = draw('g', { transform: `translate(${x + w / 2} ${y + h / 2}) rotate(${turn})` }, g);
        const made = letters === 'D' ? smallDiode(l * 0.8, thick, l / 2) : passive(TWO[letters], l, thick);
        made.paint(inner, { ...t, say: () => null }, part);
        return;
      }
      // Pads at the edge get a leg each; the case leaves them in sight.
      const inset = part.pads.length > 2 ? short * 0.16 : 0, cx = x + w / 2, cy = y + h / 2;
      // Balls and pads under the case stay hidden.
      const under = spots.filter(([px, py]) => Math.abs(px - cx) < w * 0.38 && Math.abs(py - cy) < h * 0.38).length > Math.max(2, spots.length * 0.2);
      const flat = under || (part.pads.length > 2 && short < long * 0.22) ? 0 : inset;
      const [bx, by, bw, bh] = [x + flat, y + flat, w - 2 * flat, h - 2 * flat], leg = Math.min(0.5, short * 0.08);
      if (flat) {
        // A pad at a corner goes the way of its row: the side that has more pads.
        const kinds = i => new Set(spots.map(at => at[i].toFixed(1))).size, wide = kinds(0) < kinds(1);
        for (const [px, py] of spots) {
          const dx = w / 2 - Math.abs(px - cx), dy = h / 2 - Math.abs(py - cy), across = Math.abs(dx - dy) < 0.6 ? wide : dx < dy;
          line(g, across ? `M${px} ${py}H${cx}` : `M${px} ${py}V${cy}`, TIN, leg);
        }
      }
      if (/^SW|^S$|^BTN/.test(letters) && part.pads.length <= 6 && short > long * 0.5) {
        t.block(g, bx, by, bw, bh, '#aeb4b8', { high: 1.6, rx: Math.min(0.3, short * 0.06) });
        dot(g, cx, cy, Math.min(bw, bh) * 0.32, FLAT.cap, rimmed(Math.min(bw, bh) * 0.32));
        return;
      }
      t.block(g, bx, by, bw, bh, '#232629', { high: 1.4, rx: Math.min(0.3, short * 0.08) });
      if (part.pads.length > 3) {
        const [px, py] = spots[0], r = Math.min(0.35, short * 0.06);
        const near = (at, low, size) => Math.min(low + size - r * 2.4, Math.max(low + r * 2.4, at));
        dot(g, near(px, bx, bw), near(py, by, bh), r, '#0e0f11', { stroke: '#4a4f55', 'stroke-width': r * 0.25 });
      }
      t.say(g, cx, cy, mark(part.value, 14), fit(mark(part.value, 14), bw * 0.86, Math.min(1.6, bh * 0.4)));
    },
    box: true,
  };
}

// ---------------------------------------------------------------- what moves

/**
 * The moving piece at a spot, drawn into `g` in footprint coordinates. Answers how it follows:
 * closed or not for a switch, an angle in degrees for a knob.
 */
export function mover(g, spot, part) {
  const t = tools(part), [x, y] = spot.at;
  const cap = (r, fill) => {
    const piece = draw('g', { class: 'cap' }, g);
    dot(piece, x, y, r, fill, rimmed(r));
    return piece;
  };
  if (spot.kind === 'tact' || spot.kind === 'push') {
    const piece = cap(spot.r, spot.kind === 'push' ? '#2b2f33' : FLAT.cap);
    // The flat top inside the round edge of a large cap.
    if (spot.kind === 'push') dot(piece, x, y, spot.r * 0.8, '#33383d', { stroke: '#454b51', 'stroke-width': 0.12 });
    // Pressed, the cap goes down: it looks a little smaller.
    return closed => {
      piece.setAttribute('transform', closed ? `translate(${x * 0.1} ${y * 0.1}) scale(0.9)` : '');
      piece.classList.toggle('low', closed);
    };
  }
  if (spot.kind === 'mushroom') {
    // The head of an emergency stop: it stays down when pushed, and its contacts are open then.
    const piece = draw('g', { class: 'cap' }, g);
    dot(piece, x, y, spot.r, '#e0b400', rimmed(spot.r));
    const head = draw('g', {}, piece);
    const face = dot(head, x, y, spot.r * 0.74, '#c62828', rimmed(spot.r));
    dot(head, x, y, spot.r * 0.34, '#e04a4a');
    return closed => {
      head.setAttribute('transform', closed ? '' : `translate(${x * 0.18} ${y * 0.18}) scale(0.82)`);
      face?.setAttribute('fill', closed ? '#c62828' : '#6d1616');
      piece.classList.toggle('low', !closed);
    };
  }
  if (spot.kind === 'slide') {
    const piece = draw('g', { class: 'cap' }, g);
    rect(piece, x - 1.6, y - 1.5, 3.2, 3, FLAT.cap, { rx: 0.3, ...rimmed(1.6) });
    line(piece, `M${x - 0.7} ${y - 1.1}v2.2M${x} ${y - 1.1}v2.2M${x + 0.7} ${y - 1.1}v2.2`, FLAT.edge, 0.2);
    return closed => piece.setAttribute('transform', `translate(${closed ? -spot.travel : spot.travel} 0)`);
  }
  if (spot.kind === 'solder') {
    const blob = draw('g', { class: 'cap' }, g);
    draw('ellipse', { cx: x, cy: y, rx: spot.wide * 0.82, ry: 0.55, fill: '#c3c8cc' }, blob);
    draw('ellipse', { cx: x - 0.2, cy: y - 0.15, rx: spot.wide * 0.4, ry: 0.18, fill: '#eef0f1' }, blob);
    return closed => blob.setAttribute('opacity', closed ? 1 : 0);
  }
  if (spot.kind === 'shunt') {
    const piece = draw('g', { class: 'cap' }, g), ghost = 'translate(3.2 0)';
    t.block(piece, x - 1.25, y - 2.45, 2.5, 4.9, '#2b5fae', { high: 6, rx: 0.3 });
    rect(piece, x - 0.7, y - 1.9, 1.4, 1.2, '#0c1d38');
    rect(piece, x - 0.7, y + 0.7, 1.4, 1.2, '#0c1d38');
    // Open, the jumper is parked beside its pins.
    return closed => piece.setAttribute('transform', closed ? '' : ghost);
  }
  if (spot.kind === 'rocker') {
    const r = spot.r ?? 1.6, piece = draw('g', { class: 'cap' }, g);
    flat(piece, x - r, y - r * 1.4, 2 * r, 2.8 * r, r * 0.3);
    const lever = rect(piece, x - r * 0.7, y - r * 1.1, r * 1.4, r * 1.1, '#e2e5e7', { rx: r * 0.2 });
    return closed => {
      lever.setAttribute('y', closed ? y - r * 1.1 : y);
      lever.setAttribute('fill', closed ? '#e2e5e7' : '#8a9096');
    };
  }
  if (spot.kind === 'wheel' || spot.kind === 'knob') {
    const r = spot.r, piece = draw('g', { class: 'cap' }, g);
    dot(piece, x, y, r, FLAT.body, { stroke: FLAT.edge, 'stroke-width': Math.min(0.3, r * 0.1) });
    const turning = draw('g', {}, piece);
    let teeth = '';
    for (let a = 0; a < 360; a += 20) {
      const [dx, dy] = turned([0, 1], a);
      teeth += `M${x + dx * r * 0.82} ${y + dy * r * 0.82}L${x + dx * r} ${y + dy * r}`;
    }
    line(turning, teeth, FLAT.edge, r * 0.08);
    dot(turning, x, y, r * 0.62, FLAT.cap);
    line(turning, `M${x} ${y}v${-r * 0.92}`, '#f4f6f8', Math.max(0.3, r * 0.16), { 'stroke-linecap': 'round' });
    // The mark stands upright on the board, however the part lies.
    return angle => turning.setAttribute('transform', `rotate(${angle + part.angle} ${x} ${y})`);
  }
  // The shaft of an encoder: knurled, with a flat.
  const r = spot.r, piece = draw('g', { class: 'cap' }, g);
  const turning = draw('g', {}, piece);
  dot(turning, x, y, r, FLAT.cap, rimmed(r));
  let teeth = '';
  for (let a = 0; a < 360; a += 15) {
    const [dx, dy] = turned([0, 1], a);
    teeth += `M${x + dx * r * 0.76} ${y + dy * r * 0.76}L${x + dx * r} ${y + dy * r}`;
  }
  line(turning, teeth, FLAT.edge, 0.2);
  line(turning, `M${x} ${y - r * 0.3}v${-r * 0.5}`, '#fff', 0.5, { 'stroke-linecap': 'round' });
  return angle => turning.setAttribute('transform', `rotate(${angle + part.angle} ${x} ${y})`);
}

// ---------------------------------------------------------------- the LED strip

const STRIP = 10;

/**
 * Where a strip of `count` LEDs lies if the project does not say: a row beside its plug that covers no
 * other part, or else below the board. Answers the first and the last LED, in board coordinates.
 */
export function stripPlace(plug, count, others, edge) {
  const pitch = 7, length = (count - 1) * pitch, [px, py, pw, ph] = plug.box, cx = px + pw / 2, cy = py + ph / 2;
  const [bx, by, bw, bh] = edge;
  const free = ([x1, y], [x2]) => {
    const area = [x1 - 4, y - STRIP / 2, x2 + 4, y + STRIP / 2];
    if (area[0] < bx || area[2] > bx + bw || area[1] < by || area[3] > by + bh) return false;
    return others.every(([x, oy, w, h]) => x > area[2] || x + w < area[0] || oy > area[3] || oy + h < area[1]);
  };
  for (const gap of [6, 10, 16, 24]) {
    const tries = [[px + pw + gap, cy], [px - gap - length, cy], [cx - length / 2, py - gap - 2], [cx - length / 2, py + ph + gap + 2], [px + pw + gap, cy + gap], [px - gap - length, cy + gap]];
    for (const [x, y] of tries) {
      const from = [x, y], to = [x + length, y];
      if (free(from, to)) return { from, to };
    }
  }
  return { from: [bx + 6, by + bh + 9], to: [bx + 6 + length, by + bh + 9] };
}

/** The first and last LED of a strip: as project.json says under "view", or found. */
export function stripOf(part, count, pcb) {
  const own = pcb.settings?.view?.[part.id]?.strip;
  if (own?.from && own?.to) return own;
  return stripPlace(part, count, pcb.parts.filter(other => other.id !== part.id).map(other => other.box), pcb.box);
}

export const lampsAlong = ({ from, to }, count) => Array.from({ length: count }, (_, i) => [from[0] + ((to[0] - from[0]) * i) / Math.max(1, count - 1), from[1] + ((to[1] - from[1]) * i) / Math.max(1, count - 1)]);

/** The band with its LEDs and the three wires to its plug. */
export function strip(g, place, count, plug) {
  const lamps = lampsAlong(place, count), [x1, y1] = lamps[0], [x2, y2] = lamps[count - 1];
  const length = Math.hypot(x2 - x1, y2 - y1), angle = (Math.atan2(y2 - y1, x2 - x1) * 180) / Math.PI;
  const t = tools({ angle: 0, at: [0, 0] });
  // The wires go from the pins of the plug to the near end of the band.
  const ux = length ? (x2 - x1) / length : 1, uy = length ? (y2 - y1) / length : 0;
  const ends = plug.pads.map(centre);
  for (const [i, colour] of ['#d0392f', '#35a85a', '#eceee8'].entries()) {
    const [px, py] = ends[i] ?? ends[0], ex = x1 - ux * 4 - uy * (i - 1) * 2.2, ey = y1 - uy * 4 + ux * (i - 1) * 2.2;
    const d = `M${px} ${py}C${px + 4} ${py} ${ex - ux * 4} ${ey - uy * 4} ${ex} ${ey}`;
    line(g, d, '#000', 1, { opacity: 0.3, transform: 'translate(.4 .5)' });
    line(g, d, colour, 0.9, { 'stroke-linecap': 'round' });
  }
  for (const [px, py] of ends.slice(0, 1)) t.block(g, px - 1.3, py - 1.3, 2.6, 7.7, '#202326', { high: 3, rx: 0.3 });
  const band = draw('g', { transform: `translate(${x1} ${y1}) rotate(${angle})` }, g);
  t.block(band, -5, -STRIP / 2, length + 10, STRIP, '#e9ebe4', { high: 1, rx: 0.4 });
  for (const y of [-STRIP / 2 + 0.9, STRIP / 2 - 0.9]) line(band, `M-4.6 ${y}H${length + 4.6}`, '#c9a24c', 0.55, { opacity: 0.7 });
  for (let i = 0; i < count; i++) {
    const x = (length * i) / Math.max(1, count - 1);
    ws2812(draw('g', { transform: `translate(${x} 0)` }, band), t);
    if (i < count - 1) {
      // Copper pads and the small capacitor between two LEDs.
      const gap = length / (count - 1);
      for (const y of [-2.2, 0, 2.2]) rect(band, x + gap / 2 - 0.9, y - 0.7, 1.8, 1.4, '#d1a54b', { rx: 0.4 });
      passive('C', 1.6, 0.8).paint(draw('g', { transform: `translate(${x + 4.1} 0) rotate(90)` }, band), t, {});
    }
  }
  t.say(band, -3.6, -1.9, 'DIN', 0.9, '#3a4046');
  return lamps;
}
