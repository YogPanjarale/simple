// What a finding means and what to do about it. No browser objects.
import { cause, findingText } from '../view.js';

const SERIES = [10, 12, 15, 18, 22, 27, 33, 39, 47, 56, 68, 82];
/** The next resistor that can be bought (E12), upwards. */
export function buyable(ohms) {
  const ten = 10 ** Math.floor(Math.log10(ohms)) / 10;
  return Number(((SERIES.find(step => step * ten >= ohms * 0.999) ?? 100) * ten).toPrecision(3));
}

/** 0.0290752, 'A' becomes "29.1 mA". */
export function amount(value, unit, digits = 3) {
  const [by, prefix] = unit !== 'A' || Math.abs(value) >= 0.9995 ? [1, ''] : Math.abs(value) >= 0.9995e-3 ? [1e3, 'm'] : [1e6, 'u'];
  return `${Number((value * by).toPrecision(digits))} ${prefix}${unit === 'K' ? 'degrees' : unit}`;
}

/** What a person types as a resistor or capacitor: 220, 4.7k, 4k7, 100nF. Answers what the engine reads, or null. */
export function valueOf(kind, text) {
  const plain = text.trim().replace(',', '.').replace('µ', 'u').replace(/\s*(ohms?|Ω)$/i, '').replace(/\s+/g, '');
  if (kind === 'capacitor') return /^\d+(\.\d+)?[pnum]F?$/.test(plain) && parseFloat(plain) > 0 ? plain.replace('F', '') : null;
  const [, whole, by, rest] = plain.replace(/^(\d+(?:\.\d+)?)K/, '$1k').match(/^(\d+(?:\.\d+)?)([kM]?)(\d*)$/) ?? [];
  if (!whole || (rest && whole.includes('.'))) return null;
  const ohms = Number(rest ? `${whole}.${rest}` : whole) * { '': 1, k: 1e3, M: 1e6 }[by];
  return ohms > 0 ? String(Number(ohms.toPrecision(6))) : null;
}
export const changeable = part => part?.kind === 'resistor' || part?.kind === 'capacitor';

/** A value for reading: "10" is "10 ohm", "4700" is "4.7 kohm". */
export function valueText({ kind, value }) {
  if (kind !== 'resistor' || !/^[\d.]+$/.test(value)) return value;
  const ohms = Number(value), [by, prefix] = ohms >= 1e6 ? [1e6, 'M'] : ohms >= 1e3 ? [1e3, 'k'] : [1, ''];
  return `${Number((ohms / by).toPrecision(3))} ${prefix}ohm`;
}

/**
 * The parts one current runs through: from part to part over nets that join only two pins.
 * `ends` are the nets where it comes in and goes out.
 */
function chain(parts, first) {
  const found = [first], ends = [];
  const follow = (part, net) => {
    const on = parts.filter(other => other.pins.some(pin => pin[2] === net));
    const next = on.find(other => other !== part);
    if (on.length !== 2 || next.pins.length !== 2 || found.includes(next)) return ends.push(net);
    found.push(next);
    follow(next, next.pins.find(pin => pin[2] !== net)?.[2]);
  };
  if (first.pins.length === 2) for (const [, , net] of first.pins) follow(first, net);
  return { found, ends };
}

/** The highest voltage that can drive this chain: a pin of a chip gives what its supply has. */
function drive({ parts, states, volts }, ends) {
  const chips = parts.filter(part => part.status === 'chip' && part.pins.some(pin => ends.includes(pin[2])));
  return Math.max(0, ...chips.map(chip => states[chip.id]?.volts ?? 0), ...ends.map(net => volts[net] ?? 0));
}

function tooMuchCurrent(finding, about) {
  const part = about.parts.find(({ id }) => id === finding.part);
  const { value, limit, across, source } = finding.measured, led = part?.kind === 'led';
  const words = {
    title: `Too much current through ${about.name(finding.part)}`,
    text: `${amount(value, 'A')} flows, ${amount(limit, 'A')} is allowed (${source}).`,
    advice: led ? 'An LED needs a resistor in series that is large enough.' : 'Use a part that is made for more current, or make the current smaller.',
  };
  if (!part) return words;
  const { found, ends } = chain(about.parts, part);
  const series = found.filter(other => other !== part);
  words.along = found.map(({ id }) => id).sort().join(' ');
  const resistor = series.find(({ kind }) => kind === 'resistor'), rest = drive(about, ends) - across;
  // Without other parts in between, what the LED leaves over falls at the resistor.
  if (!led || !(rest > 0) || series.length > 1 || (series.length && !resistor)) return words;
  const ohms = buyable(rest / (limit / 2)), much = `about ${amount(rest / ohms, 'A', 2)}`;
  words.advice = resistor
    ? `Make ${about.name(resistor.id)} larger: with ${valueText({ kind: 'resistor', value: String(ohms) })} it is ${much}.`
    : `Put a resistor of ${valueText({ kind: 'resistor', value: String(ohms) })} in series: then it is ${much}.`;
  if (resistor) words.fix = { part: resistor.id, value: String(ohms) };
  return words;
}

const EXPLAIN = {
  'over-current': tooMuchCurrent,
  'over-voltage': ({ part, measured: { value, limit, source } }, { name }) => ({
    title: `Too much voltage across ${name(part)}`,
    text: `It got ${amount(value, 'V')}, ${amount(limit, 'V')} is allowed (${source}).`,
    advice: 'Use a part that is made for more volts, or lower the voltage.',
  }),
  'supply-high': ({ net, measured: { value, limit, source } }, { wire }) => ({
    title: `The supply is too high on ${wire(net)}`,
    text: `It has ${amount(value, 'V')}, at most ${amount(limit, 'V')} is allowed (${source}).`,
    advice: `Feed it with at most ${amount(limit, 'V')}, or put a regulator before it.`,
  }),
  'supply-low': ({ net, measured: { value, limit, source } }, { wire }) => ({
    title: `The supply is too low on ${wire(net)}`,
    text: `It only has ${amount(value, 'V')}, ${amount(limit, 'V')} is needed (${source}).`,
    advice: `Look at what feeds ${wire(net)}: is it too weak, for a lower voltage, or not connected?`,
  }),
  'pin-voltage': ({ net, part, measured: { value, limit } }, { name, wire }) => ({
    title: `Too much voltage on a pin of ${name(part)}`,
    text: `${wire(net)} has ${amount(value, 'V')}, the pin stands ${amount(limit, 'V')}.`,
    advice: 'Put a level shifter or two resistors as a divider between them.',
  }),
  python: ({ detail }) => {
    const [, line, file, error] = detail.match(/line (\d+) of (.+?): (.*)$/) ?? [];
    return {
      title: 'The Python program stopped',
      text: line ? `Line ${line}${file === 'main.py' ? '' : ` of ${file}`}: ${error}.` : `${detail[0].toUpperCase()}${detail.slice(1)}.`,
      advice: 'Correct it under Python, then press Save and run.',
    };
  },
  'weak-level': ({ net, measured: { value } }, { wire }) => ({
    title: `Neither high nor low on ${wire(net)}`,
    text: `It stands at ${amount(value, 'V')}. The part that reads it may see either.`,
    advice: 'Look for two outputs on this wire, a divider, or a pull-up that is too weak.',
  }),
  'track-current': ({ net, measured: { value }, detail }) => ({
    title: `A copper track of ${net} gets hot`,
    text: `About ${amount(value, 'K')} warmer than the board: ${detail.split(';')[0]}.`,
    advice: 'Make this track wider, or use a copper area.',
  }),
  'i2c-no-pullup': ({ net }, { wire }) => ({
    title: 'The I2C lines have no pull-ups',
    text: `Without them ${net.split(', ').map(wire).join(' and ')} cannot get high.`,
    advice: 'Put a resistor of 4.7 kohm from each of them to the supply of the chip.',
  }),
};

/**
 * What the page shows for a finding. `about` holds the parts as described, their states, the volts of
 * the nets, `name(id)` as the person calls a part and `wire(net)`. Findings with the same key have one cause.
 */
export function explain(finding, about) {
  const { severity, text } = findingText(finding);
  const known = EXPLAIN[finding.code], full = known && (finding.measured || finding.code === 'i2c-no-pullup' || finding.code === 'python');
  const words = full ? known(finding, about) : plain(finding, text, about);
  const where = words.along ?? finding.net;
  const key = full && where ? `${finding.code} ${where}` : `${cause(finding, about.states).key} ${finding.net ?? ''}`;
  return { ...words, key, severity, parts: finding.part ? [finding.part] : [], t: finding.t };
}

/** Findings without words of their own: the last piece of the engine's sentence is its source. */
function plain({ part }, text, { name }) {
  const cut = text.lastIndexOf('; ');
  const [said, source] = cut > 0 ? [text.slice(0, cut), text.slice(cut + 2)] : [text, ''];
  return { title: part ? name(part) : 'The circuit', text: `${said[0].toUpperCase()}${said.slice(1)}.`.replace(/([.!?])\.$/, '$1') + (source ? ` (${source})` : ''), advice: '' };
}

/** Adds a finding to those shown, by cause. Answers the entry. The worst severity and the first moment stay. */
export function gather(shown, finding, about) {
  const next = explain(finding, about), old = shown.get(next.key);
  if (!old) {
    shown.set(next.key, next);
    return next;
  }
  if (next.severity === 'Error') old.severity = 'Error';
  for (const part of next.parts) if (!old.parts.includes(part)) old.parts.push(part);
  return old;
}

/** The files of a diagram with another value for one part. */
export function withDiagramValue(files, part, value) {
  return files.map(file => {
    if (file.name.split('/').pop() !== 'diagram.json') return file;
    const diagram = parsed(file);
    diagram.parts = diagram.parts.map(each => (each.id === part ? { ...each, attrs: { ...each.attrs, value } } : each));
    return { ...file, bytes: new TextEncoder().encode(JSON.stringify(diagram, null, 2)) };
  });
}
/** The same for a board: the value stands in the project file, the board file stays as it is. */
export function withBoardValue(files, settings, part, value) {
  const at = files.find(isSettings) ?? files.find(file => file.name.split('/').pop() === 'project.json') ?? { name: 'project.json' };
  const now = settings ?? (at.bytes ? parsed(at) : {}), old = now.parts?.[part];
  const parts = { ...now.parts, [part]: { ...(typeof old === 'string' ? { kind: old } : old), value } };
  const file = { ...at, bytes: new TextEncoder().encode(JSON.stringify({ ...now, parts }, null, 2)) };
  return [file, ...files.filter(other => other !== at)];
}
const parsed = file => JSON.parse(new TextDecoder().decode(file.bytes));
const isSettings = file => { if (!file.name.endsWith('.json')) return false; try { return typeof parsed(file).board === 'string'; } catch { return false; } };
