// What the measuring tools work out: names, scales, pictures and sentences. No browser objects.

/** Probes at once, and how many of them the oscilloscope draws. */
export const PROBES = 8, LINES = 4;
/** How long the picture is, in seconds. */
export const SPANS = [1e-5, 2e-5, 5e-5, 1e-4, 2e-4, 5e-4, 1e-3, 2e-3, 5e-3, 1e-2, 2e-2, 5e-2, 0.1, 0.2, 0.5, 1, 2, 5];
/** Speeds of a serial line to choose from; without one it is found out. */
export const BAUDS = [1200, 9600, 19200, 38400, 57600, 74880, 115200, 230400, 460800, 921600];

/** Speeds of CAN. */
export const CAN_BAUDS = [10000, 20000, 50000, 83333, 100000, 125000, 250000, 500000, 800000, 1000000];

/** The lines of each bus: the engine's name, the page's, whether it may be left out, and how pins are called. */
export const BUSES = {
  i2c: [['sda', 'SDA', false, /^sda\d*$|^(din|dio)$/i], ['scl', 'SCL', false, /^scl\d*$/i]],
  spi: [['clock', 'Clock', false, /^(sck|sclk|clk|scl)\d*$/i], ['out', 'To the part', true, /^(mosi|sdi|di|din|sda)$/i], ['back', 'From the part', true, /^(miso|sdo|do|dout)$/i], ['select', 'Select', true, /^(n?cs\d*|ss|ce|csn)$/i]],
  serial: [['line', 'Line', false, /^(u\d)?txd?\d*$/i]],
  onewire: [['line', 'Line', false, /^(dq|1-?w(ire)?|onewire|ow)\d*$/i]],
  can: [['line', 'From the transceiver', false, /^(can_?rxd?|crx|rxcan|rxd)\d*$/i]],
};

const split = end => [end.slice(0, end.indexOf(':')), end.slice(end.indexOf(':') + 1)];

/** The net at every end of a wire. `nets` knows the pins of parts; the holes of a breadboard follow from the wires. */
export function endNets(diagram, nets) {
  const kinds = new Map(diagram.parts.map(part => [part.id, part.type]));
  const key = end => { const [id, pin] = split(end); return /^wokwi-breadboard/.test(kinds.get(id) ?? '') ? `${id}:${pin.split('.')[0]}` : end; };
  const found = new Map(Object.entries(nets));
  for (let more = true; more;) {
    more = false;
    for (const { from, to } of diagram.wires) {
      const [a, b] = [key(from), key(to)];
      if (found.has(a) === found.has(b)) continue;
      found.set(found.has(a) ? b : a, found.get(a) ?? found.get(b));
      more = true;
    }
  }
  return end => found.get(key(end)) ?? null;
}

const RAIL = /^(gnd|vss|vcc|vdd|vbus|\+.*|\d+v\d*)$/i;
/**
 * The nets of an open board with names that a person knows: `{ net, name, pins }`. `names` are those of the
 * parts; `nets` belongs to a diagram, whose wires are called after a pin of the chip.
 */
export function netList(describe, names, nets) {
  const list = new Map();
  const add = (net, part, pin, chip) => {
    if (!net) return;
    if (!list.has(net)) list.set(net, { net, pins: [] });
    const { pins } = list.get(net);
    if (pins.some(known => known.part === part && known.pin === pin)) return;
    pins[chip ? 'unshift' : 'push']({ part, pin });
  };
  const chips = new Set(describe.parts.filter(part => part.status === 'chip').map(part => part.id));
  if (nets) {
    for (const [end, net] of Object.entries(nets)) {
      const [part, pin] = split(end);
      if (!part.startsWith('$')) add(net, part, pin, chips.has(describe.imported.names[part]));
    }
  } else {
    for (const part of describe.parts) for (const [number, name, net] of part.pins) if (names.has(part.id)) add(net, names.get(part.id), name || number, chips.has(part.id));
  }
  const named = [...list.values()].map(({ net, pins }) => {
    const [first, second] = pins, own = nets && !RAIL.test(net);
    return { net, pins, name: own ? `${first.part} ${first.pin}` : net, also: own && second ? `${second.part} ${second.pin}` : '' };
  });
  const last = ({ net }) => Number(RAIL.test(net));
  return named.sort((a, b) => last(a) - last(b) || a.name.localeCompare(b.name, 'en', { numeric: true }));
}

/** The nets that look like the lines of a bus, by the names of the pins on them or by their own. */
export function guess(kind, list) {
  const lines = {};
  for (const [line, , , like] of BUSES[kind]) {
    const fits = ({ pins }) => pins.some(({ pin }) => like.test(pin.replace(/\.\d+$/, '')));
    lines[line] = (list.find(fits) ?? list.find(({ net }) => like.test(net.split(/[/_ ]/).at(-1))))?.net ?? '';
  }
  return lines;
}

const UNITS = [[1, ''], [1e-3, 'm'], [1e-6, 'µ'], [1e-9, 'n']];
const digits = value => String(Number(value.toPrecision(3)));
export function timeOf(seconds) {
  const size = Math.abs(seconds);
  if (!size) return '0 s';
  // Rounded first, so that 999.99 us is a millisecond.
  const [unit, sign] = UNITS.find(([unit]) => Number((size / unit).toPrecision(3)) >= 1) ?? UNITS.at(-1);
  return `${digits(seconds / unit)} ${sign}s`;
}
export const voltsOf = volts => `${(Math.abs(volts) < 0.005 ? 0 : volts).toFixed(2)} V`;
export function hertzOf(hertz) {
  const [unit, sign] = [[1e6, 'M'], [1e3, 'k'], [1, '']].find(([unit]) => Number((hertz / unit).toPrecision(3)) >= 1) ?? [1, ''];
  return `${digits(hertz / unit)} ${sign}Hz`;
}

/** What stands beside a probe. */
export function measured(measure) {
  if (!measure) return 'nothing yet';
  if (measure.max - measure.min < 0.1) return `steady at ${voltsOf(measure.mean)}`;
  const swing = `${voltsOf(measure.min)} to ${voltsOf(measure.max)}`;
  return measure.hertz ? `${swing}, ${hertzOf(measure.hertz)}, high ${Math.round(measure.duty * 100)}\u00a0%` : swing;
}

/** A round scale that holds all these voltages: `{ low, high, step }`. */
export function scale(tracks) {
  const all = tracks.flatMap(track => track.spans.filter(Boolean)).flat();
  const least = Math.min(0, ...all), most = Math.max(1, ...all);
  const step = [0.5, 1, 2, 5, 10, 20, 50, 100].find(step => (most - least) / step <= 5) ?? 200;
  return { low: Math.floor(least / step + 0.02) * step, high: Math.ceil(most / step - 0.02) * step, step };
}

/** The line of a track: each column goes from its lowest to its highest voltage. `y` places a voltage. */
export function linePath(spans, columns, width, y) {
  const place = value => value.toFixed(1);
  let path = '', last = null;
  spans.forEach((span, i) => {
    if (!span) { last = null; return; }
    const x = place((i + 0.5) * width / columns), [low, high] = span.map(y);
    // Along the shorter way, so that a slope stays a line.
    const [first, second] = last !== null && Math.abs(last - high) < Math.abs(last - low) ? [high, low] : [low, high];
    path += `${last === null ? 'M' : 'L'}${x} ${place(first)}${first === second ? '' : `V${place(second)}`}`;
    last = second;
  });
  return path;
}

/** High and low in a lane: a level is a line, a column with both is filled. */
export function lanePath(track, columns, width, top, height) {
  const { spans, high } = track, half = high / 2;
  return linePath(spans.map(span => span && [span[0] > half ? 1 : 0, span[1] > half ? 1 : 0]), columns, width, level => top + (1 - level) * height);
}

/** What a track does at a share of the picture. */
export function reading(track, share, columns, logic) {
  const span = track.spans[Math.floor(share * columns)];
  if (!span) return '';
  const [low, high] = span;
  if (logic) return low > track.high / 2 ? 'high' : high > track.high / 2 ? 'changes' : 'low';
  // Faster than the picture can show.
  return high - low > 0.2 ? `${low.toFixed(2)} to ${voltsOf(high)}` : voltsOf((low + high) / 2);
}

const hex = value => value.toString(16).toUpperCase().padStart(2, '0');
/** Text without the codes for colours, which programs send to a terminal. */
const signs = bytes => bytes.map(byte => (byte > 31 && byte < 127 ? String.fromCharCode(byte) : '·')).join('').replace(/·\[[\d;]*m/g, '');
export const BUS_HEAD = {
  i2c: ['Time', 'Address', 'Way', 'Bytes', 'Answered'],
  spi: ['Time', 'To the part', 'From the part', ''],
  serial: ['Time', 'Text', 'Bytes', ''],
  onewire: ['Time', 'Asked', 'Bytes', 'Answered'],
  can: ['Time', 'Identifier', 'Bytes', 'Acknowledged'],
};

// The commands of the DS18B20 (its data sheet); the first of each message are the same for all 1-Wire parts.
const TO_WHOM = { 0xcc: 'all', 0x33: 'the only one: who are you?', 0x55: 'one', 0xf0: 'search', 0xec: 'search for alarms' };
const TO_DO = { 0x44: 'measure', 0xbe: 'read', 0x4e: 'set', 0x48: 'keep the settings', 0xb8: 'load the settings', 0xb4: 'how are you fed?' };
function asked({ bytes: [first, ...rest], back }) {
  if (first === undefined) return 'is anybody there?';
  if (!TO_WHOM[first]) return '-';
  if (back.length) return `search: ${back.map(hex).join(' ')}`;
  const does = TO_DO[rest[first === 0x55 ? 8 : 0]];
  return `${TO_WHOM[first]}${does && (first === 0xcc || first === 0x55) ? `: ${does}` : ''}`;
}

/** A message as the cells of its row. */
export function busRow(kind, message) {
  const at = `${(message.from * 1000).toFixed(3)} ms`, bytes = message.bytes.map(hex).join(' '), open = message.open ? 'goes on' : '';
  const trouble = [message.trouble, open].filter(Boolean).join(', ');
  if (kind === 'serial') return [at, signs(message.bytes.filter(byte => byte !== 10 && byte !== 13)), bytes, trouble];
  if (kind === 'onewire') return [at, asked(message), bytes || '-', [message.answered[0] ? 'yes' : 'nobody', trouble].filter(Boolean).join(', ')];
  if (kind === 'can') {
    if (message.address === null) return [at, '-', '-', trouble];
    const id = message.address.toString(16).toUpperCase().padStart(message.extended ? 8 : 3, '0');
    return [at, `0x${id}`, message.read ? 'asks for it' : bytes || '-', [message.answered[0] ? 'yes' : 'nobody', trouble].filter(Boolean).join(', ')];
  }
  if (kind === 'spi') return [at, bytes || '-', message.back.map(hex).join(' ') || '-', trouble];
  const [address, ...rest] = message.answered;
  // The reader does not answer the last byte: that is how it ends.
  const missed = (message.read ? rest.slice(0, -1) : rest).indexOf(false);
  const answer = address === undefined ? '' : !address ? 'no answer' : missed >= 0 ? `not byte ${missed + 1}` : 'yes';
  return [at, message.address === null ? '-' : `0x${hex(message.address)}`, message.address === null ? '' : message.read ? 'read' : 'write', bytes || '-', [answer, trouble].filter(Boolean).join(', ')];
}

/** What a list of messages amounts to, in one sentence. */
export function busSays(kind, { messages, about, lost }, ran) {
  if (!messages.length) {
    if (!ran) return 'Press Run. What is said on the bus is listed here.';
    if (kind === 'can') return 'No frame yet. Listen on the wire from the transceiver to the chip, not on CANH or CANL.';
    return kind === 'serial' && !about ? 'Nothing that reads like serial text. Is it the right wire?' : 'Nothing was said yet.';
  }
  const silent = kind === 'i2c' ? [...new Set(messages.filter(({ answered }) => answered[0] === false).map(({ address }) => `0x${hex(address)}`))] : [];
  return [
    `${messages.length} message${messages.length > 1 ? 's' : ''}${lost ? ', older ones are left out' : ''}.`,
    about?.baud ? `${about.baud} baud.` : '',
    ['onewire', 'can'].includes(kind) && messages.every(({ answered }) => !answered[0]) ? (kind === 'can' ? 'Nobody acknowledges: is a second device on the bus?' : 'Nobody answers.') : '',
    silent.length ? `Nobody answers at ${silent.join(', ')}.` : '',
  ].filter(Boolean).join(' ');
}
