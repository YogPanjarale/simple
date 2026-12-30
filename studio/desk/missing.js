// Parts that SIMPLE does not know: left open, or treated as one that it knows. No browser objects.
import { lookOf } from '../wokwi.js';
import { CATALOG, isBoard, isBreadboard } from './catalog.js';
import { withBoardValue } from './findings.js';

const NONE = 'no rule matches this part';

/**
 * The unknown parts, those of one kind together: `{ what, ids, choices }`. `ids` are the person's names.
 * `choices` are the parts of the list that have all pins in use here; null means any name that is typed.
 */
export function unknownParts({ parts, imported }, diagram) {
  const groups = new Map(), put = (what, id, choices) => { const group = groups.get(what) ?? { what, ids: [], choices }; group.ids.push(id); groups.set(what, group); };
  if (!diagram) {
    for (const { id, value, status, why } of parts) if (status === 'not simulated' && why === NONE) put(value || 'without a value', id, null);
    return [...groups.values()];
  }
  const missing = new Set((imported?.missing ?? []).map(words => words.slice(0, words.lastIndexOf(' ('))));
  const strange = diagram.parts.filter(({ id }) => missing.has(id));
  for (const { id, type } of strange) put(type, id, null);
  for (const group of groups.values()) group.choices = replacements(usedPins(diagram, group.ids));
  return [...groups.values()];
}

const usedPins = ({ wires }, ids) => [...new Set(wires.flatMap(({ from, to }) => [from, to]).filter(end => ids.includes(end.slice(0, end.indexOf(':')))).map(end => end.slice(end.indexOf(':') + 1)))];
/** Parts of the list with all these pins. Boards are left out: they bring a program. */
export function replacements(pins) {
  return CATALOG.filter(({ type }) => !isBoard(type) && !isBreadboard(type)).filter(({ type }) => { const own = lookOf(type)?.pins; return own && Object.keys(own).length && pins.every(pin => Object.hasOwn(own, pin)); });
}

/** The files with these parts of a diagram turned into another type. */
export function withType(files, ids, type) {
  return files.map(file => {
    if (file.name.split('/').pop() !== 'diagram.json') return file;
    const diagram = JSON.parse(new TextDecoder().decode(file.bytes));
    diagram.parts = diagram.parts.map(part => (ids.includes(part.id) ? { ...part, type } : part));
    return { ...file, bytes: new TextEncoder().encode(JSON.stringify(diagram, null, 2)) };
  });
}
/** A board takes a part for what its value says; the pins are matched by their names. */
export function withKnown(files, settings, ids, value) {
  let now = settings;
  for (const id of ids) {
    files = withBoardValue(files, now, id, value);
    now = JSON.parse(new TextDecoder().decode(files[0].bytes));
  }
  return files;
}

/** Pins that should lead somewhere: `led1.C` for a part with one end in the air, `led1` for one without any wire. */
export function looseEnds({ parts, wires }) {
  const used = new Set(wires.flatMap(({ from, to }) => [from, to])), loose = [];
  for (const { id, type, attrs } of parts) {
    const pins = Object.keys(lookOf(type, attrs)?.pins ?? {});
    if (!pins.length || isBreadboard(type)) continue;
    const open = pins.filter(pin => !used.has(`${id}:${pin}`));
    if (open.length === pins.length) loose.push(id);
    // With more than two pins it may be meant.
    else if (pins.length === 2 && open.length) loose.push(`${id}.${open[0]}`);
  }
  return loose;
}
