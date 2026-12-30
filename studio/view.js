// From descriptions and snapshots to what the page shows. No browser objects.

/** Current at which an LED without a known rating is shown at full light. */
const FULL_MA = 20;
/** Serial text kept per port. */
export const SERIAL_KEEP = 20000;
/**
 * Simulated seconds that a USB port's text waits to be compared with the wires: a UART
 * may still hold 128 bytes, 11 ms at 115200 baud and 133 ms at 9600.
 */
const SERIAL_LAG = 0.2;

const COLOURS = {
  red: [255, 60, 50], green: [50, 220, 90], blue: [70, 130, 255], cyan: [40, 215, 230], yellow: [255, 210, 40],
  orange: [255, 140, 30], amber: [255, 170, 30], white: [255, 250, 235], ir: [150, 40, 60],
};

const clamp = x => Math.min(1, Math.max(0, Number.isFinite(x) ? x : 0));

/**
 * Light of an LED from its current. `level` is what to draw: the eye sees a
 * small current much brighter than its share, hence the root (a choice of this
 * page, not a measurement). `milliamps` is null for LEDs that report colours.
 */
export function ledLight(state) {
  if (Array.isArray(state.rgb)) {
    const top = Math.max(0, ...state.rgb);
    const rgb = state.rgb.map(v => (top ? Math.round((255 * v) / top) : 0));
    return { milliamps: null, level: clamp(top / 255) ** (1 / 2.2), rgb };
  }
  const milliamps = Math.max(0, (state.amps ?? 0) * 1000);
  // `light` is the current against the part's own rating, when the engine knows it.
  const share = clamp(typeof state.light === 'number' ? state.light : milliamps / FULL_MA);
  return { milliamps, level: share ** (1 / 2.2), rgb: COLOURS[String(state.color).toLowerCase()] ?? COLOURS.amber };
}

export function formatMilliamps(ma) {
  if (ma === null) return '';
  if (ma > 0 && ma < 0.01) return '<0.01 mA';
  return `${ma < 10 ? ma.toFixed(2) : ma.toFixed(1)} mA`;
}

/** Display bytes (three per pixel, row by row) to canvas pixels (four). */
export function rgbToRgba(rgb, width, height) {
  if (rgb.length !== width * height * 3) {
    throw new Error(`display picture of ${rgb.length} bytes does not fit ${width}x${height}`);
  }
  const out = new Uint8ClampedArray(width * height * 4);
  for (let i = 0, o = 0; i < rgb.length; i += 3, o += 4) {
    out[o] = rgb[i];
    out[o + 1] = rgb[i + 1];
    out[o + 2] = rgb[i + 2];
    out[o + 3] = 255;
  }
  return out;
}

export function createView() {
  return { t: 0, parts: {}, serial: new Map(), recent: new Map(), findings: new Map(), notes: [] };
}

/** Parts are replaced; serial text and findings only bring what is new. */
/** How long the eye mixes light, in simulated seconds: digits that take turns are seen together. */
const EYE = 0.02;

/** The LEDs as the eye sees them: their mean over the last moments, not over one short picture. */
function seen(before, now, seconds) {
  if (!(seconds > 0)) return now;
  const share = 1 - Math.exp(-seconds / EYE), mixed = {};
  for (const [id, state] of Object.entries(now)) {
    const old = before[id];
    mixed[id] = state;
    if (state.kind !== 'led' || !old) continue;
    mixed[id] = { ...state };
    for (const key of ['amps', 'light']) {
      if (Number.isFinite(state[key]) && Number.isFinite(old[key])) mixed[id][key] = old[key] + share * (state[key] - old[key]);
    }
  }
  return mixed;
}

export function applySnapshot(view, snapshot) {
  if (snapshot.parts) view.parts = seen(view.parts, snapshot.parts, snapshot.t - view.t);
  view.t = snapshot.t ?? view.t;
  for (const [key, pieces] of view.recent) {
    const late = pieces.filter(piece => piece.t > view.t - SERIAL_LAG);
    if (late.length) view.recent.set(key, late); else view.recent.delete(key);
  }
  for (const { part, port, text } of snapshot.serial ?? []) {
    const key = `${part} ${port}`;
    view.serial.set(key, ((view.serial.get(key) ?? '') + text).slice(-SERIAL_KEEP));
    view.recent.set(key, [...view.recent.get(key) ?? [], { t: view.t, length: text.length }]);
  }
  // A finding comes again under its number when it got worse or happened again.
  for (const finding of snapshot.findings ?? []) view.findings.set(finding.id, finding);
  view.notes.push(...(snapshot.notes ?? []));
  return view;
}

const WORDS = { error: 'Error', warning: 'Warning', note: 'Note' };

export function findingText(finding) {
  const where = [];
  if (finding.part) where.push(`part ${finding.part}`);
  if (finding.net) where.push(`net ${finding.net}`);
  if (typeof finding.t === 'number') where.push(`first at ${finding.t.toFixed(3)} s`);
  if (finding.count > 1) where.push(`happened ${finding.count} times`);
  if (finding.rule) where.push(`limit from: ${finding.rule}`);
  return { severity: WORDS[finding.severity] ?? 'Note', text: short(finding.detail || finding.code), where: where.join(', ') };
}

/** Three decimals are enough to read: 3.299357 V is 3.299 V. */
const short = text => text.replace(/(\d+\.\d{3})\d+/g, '$1');

/**
 * Findings that differ only in the part they name have one cause: `key` is the same for them.
 * `named` are the parts in this one.
 */
export function cause(finding, parts) {
  const named = [];
  const text = short(finding.detail || finding.code).replace(/[A-Za-z_][\w-]*(?:\.[\w-]+)*/g, word => {
    if (!Object.hasOwn(parts, word)) return word;
    named.push(word);
    return '\0';
  });
  return { key: [finding.severity, finding.code, finding.net ?? '', text].join('\n'), named };
}

/** What the description alone says is not covered. */
export function gaps(describe) {
  const skipped = (describe.parts ?? [])
    .filter(part => part.status === 'not simulated')
    .map(part => `${part.id} is not simulated${part.why ? `: ${part.why}` : '.'}`);
  return [...skipped, ...(describe.mismatches ?? [])];
}

/** `pace` as the host measured it: real seconds and the recent speed. */
export function timeText(simulated, pace) {
  const factor = pace?.factor;
  return {
    simulated: `${simulated.toFixed(2)} s`,
    real: `${(pace?.real ?? 0).toFixed(2)} s`,
    speed: factor === null || factor === undefined ? 'not measured yet' : `${factor.toFixed(2)} x real time`,
  };
}

/**
 * Which of these serial texts say nothing new: an ESP32 prints the same on its
 * wire and on USB. One of the two may be a few letters behind.
 */
export function echoes(texts) {
  const news = [];
  return texts.map(text => {
    const echo = text !== '' && news.some(other => other.startsWith(text) || text.startsWith(other));
    if (text !== '' && !echo) news.push(text);
    return echo;
  });
}

/** The text of a port without what has arrived too lately to be compared. */
function settled(view, key) {
  const recent = view.recent.get(key) ?? [];
  const text = view.serial.get(key);
  return text.slice(0, Math.max(0, text.length - recent.reduce((sum, piece) => sum + piece.length, 0)));
}

/**
 * The lines of a chip's USB port that none of the wires has said: by default ESP-IDF
 * prints its console on the first serial port and again on USB. The last line may be
 * half a line.
 */
function beyond(usb, wires) {
  const lines = text => plainText(text).replaceAll('\r', '').split('\n');
  const said = new Set(), open = [];
  for (const wire of wires) {
    const all = lines(wire);
    open.push(all.pop());
    for (const line of all) said.add(line);
  }
  const own = lines(usb.text);
  // Once the start is cut off, the first line is half a line and matches nothing.
  if (usb.cut) own.shift();
  const last = own.pop();
  const news = own.filter(line => !said.has(line)).map(line => `${line}\n`);
  if (last && ![...said, ...open].some(line => line.startsWith(last))) news.push(last);
  return news.join('');
}

/**
 * What each serial box shows, or null for a box that says nothing new. `usb` are the
 * keys of the chips' own USB ports; lines of one source stay together in its own box.
 */
export function serialShown(view, usb, boardOf = () => '') {
  const { serial } = view;
  const all = [...serial.keys()].filter(key => !usb.has(key));
  return new Map([...serial].map(([key, text]) => {
    // Two boards may well say the same: only the ports of one board repeat each other.
    const wires = all.filter(other => boardOf(other) === boardOf(key));
    const texts = wires.map(other => serial.get(other));
    const repeats = echoes(texts);
    let shown = repeats[wires.indexOf(key)] ? '' : text;
    // Without a wire that says anything, there is nothing to wait for.
    if (usb.has(key)) shown = texts.some(Boolean) ? beyond({ text: settled(view, key), cut: text.length >= SERIAL_KEEP }, texts) : text;
    return [key, shown === '' && text !== '' ? null : plainText(shown)];
  }));
}

/** Serial text without the colour codes that programs send for terminals. */
export function plainText(text) {
  return text.replace(/\x1b\[[0-9;]*m/g, '');
}
