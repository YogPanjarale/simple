// A KiCad board as a circuit for the schematic: symbols from reference, value and footprint, nets from the pads.
// No browser objects. A `.kicad_sch` beside the board is not read.

/** More parts than these, or more larger ones, and the large parts are joined by names instead of lines. */
const PARTS = 24, LARGE = 5;
/** A net with more pins than this has no lines between the large parts. */
const LANES = 4;

const GROUND = /^([ADPS]?GND[A-Z0-9_]*|VSS[A-Z]?|GROUND|EARTH)$/i;
const SUPPLY = /^(\+.*|\d+(\.\d+)?V\d*(_\w+)?|V(CC|DD|BUS|IN|SYS|BAT|BATT|USB|_USB|EE)(_\w+|\d+V\d*)?)$/i;
/** What the name of a net says about it: ground, supply or signal. */
export function kindOfNet(name) {
  const plain = name.replace(/^\//, '');
  return GROUND.test(plain) ? 'ground' : SUPPLY.test(plain) ? 'supply' : 'signal';
}

const prefix = id => /^[A-Za-z_]*/.exec(id)[0].toUpperCase();
const natural = (a, b) => a.localeCompare(b, 'en', { numeric: true });

/** The symbol of a part with two pins, as `{ symbol, a, b }`, or null for a box. */
function twoOf(ref, part, pins) {
  if (pins.length !== 2) return null;
  const text = `${part.value} ${part.footprint ?? ''}`, [one, two] = pins.map(pin => pin.number);
  const as = symbol => ({ symbol, a: one, b: two });
  // What the value or the footprint calls a button is one, whatever its reference: BT is also used for it.
  if (/push.?button|sw_push|tactile/i.test(text)) return as('button');
  if (ref === 'R') return as('resistor');
  if (ref === 'C') return as('capacitor');
  if (ref === 'L' || ref === 'FB') return as('inductor');
  if (ref === 'F') return as('fuse');
  if (ref === 'Y' || (ref === 'X' && /crystal|xtal|[km]hz/i.test(text))) return as('crystal');
  if (ref === 'BT') return as('battery');
  if (['SW', 'S', 'BTN', 'KEY'].includes(ref)) return as('button');
  if (ref === 'D' || ref === 'LED') {
    // KiCad's diodes have the cathode at pin 1; the pin names count more where they say it.
    const named = letter => pins.find(pin => new RegExp(`^${letter}($|_)`, 'i').test(pin.function))?.number;
    const anode = named('A') ?? (named('K') === two ? one : named('K') || one === '1' ? two : one);
    return { symbol: ref === 'LED' || /(^|[^a-z])led/i.test(text) ? 'led' : 'diode', a: anode, b: anode === one ? two : one };
  }
  return null;
}

/** The symbol in the box of a transistor or a connector. */
function boxOf(ref, part, pins) {
  if (ref === 'J' || ref === 'P' || ref === 'CN' || ref === 'CON' || /connector|pinheader|pinsocket|jst[_ -]/i.test(part.footprint ?? '')) return 'connector';
  if (ref !== 'Q' || pins.length !== 3) return undefined;
  const names = pins.map(pin => pin.function.replace(/_.*$/, '').toUpperCase()).sort().join('');
  if (names === 'BCE') return /pnp|3906|bc8[5-7]|bc32|s8550|bc55[6-8]/i.test(part.value) ? 'pnp' : 'npn';
  if (names === 'DGS') return /p-?ch|pmos|ao34(01|07|15)|bss84|si23[0-9]1|dmp/i.test(part.value) ? 'pmos' : 'nmos';
  return undefined;
}

/** The model of `schematic.js` for the parts of `describe.pcb`: `{ parts, nets, packed, lanes, skipped }`. */
export function boardModel(pcb) {
  const parts = [], nets = new Map(), skipped = [], used = new Set();
  for (const part of [...pcb.parts].sort((a, b) => natural(a.id, b.id))) {
    const pads = new Map();
    // One pin may have several pads, and one pad lies on both sides.
    for (const pad of part.pads) {
      if (!pad.name) continue;
      // Among several boards the names carry the board's, which the schematic of one leaves out.
      const own = pcb.name && pad.net?.startsWith(`${pcb.name}.`) ? pad.net.slice(pcb.name.length + 1) : pad.net;
      const net = own && !own.startsWith('unconnected-') ? own : '';
      // Pads of one number on different nets stay apart.
      let number = pad.name;
      for (let n = 2; pads.get(number)?.net && net && pads.get(number).net !== net; n++) number = `${pad.name}(${n})`;
      const old = pads.get(number);
      // "Pin_3" of a connector says no more than the number.
      const name = pad.function && !/^(~|pin_\d+)$/i.test(pad.function) ? pad.function : '';
      if (!old) pads.set(number, { number, function: name, net });
      else { old.net ||= net; old.function ||= name; }
    }
    const pins = [...pads.values()].sort((a, b) => natural(a.number, b.number));
    const ref = prefix(part.id.slice(part.id.lastIndexOf('.') + 1));
    let id = part.id || '?';
    for (let n = 2; used.has(id) || id.includes(':'); n++) id = `${part.id.replaceAll(':', '_')}#${n}`;
    if (!pins.length || (!pins.some(pin => pin.net) && ['H', 'MH', 'FID', 'REF', 'LOGO', 'G'].includes(ref))) { skipped.push(id); continue; }
    used.add(id);
    const two = twoOf(ref, part, pins);
    parts.push({
      id, type: 'footprint', value: part.value, name: part.value, footprint: part.footprint, two,
      three: two ? undefined : boxOf(ref, part, pins), pins: pins.map(pin => pin.number),
      // What stands in the box: the name of the pin, or its number.
      labels: Object.fromEntries(pins.map(pin => [pin.number, pin.function || pin.number])),
    });
    for (const { number, net } of pins) {
      if (!net) continue;
      if (!nets.has(net)) nets.set(net, { name: net, kind: kindOfNet(net), pins: [] });
      nets.get(net).pins.push({ id, pin: number });
    }
  }
  // The part with the most pins stands first.
  const main = parts.filter(part => !part.two).reduce((best, part) => (!best || part.pins.length > best.pins.length ? part : best), null);
  if (main) parts.unshift(...parts.splice(parts.indexOf(main), 1));
  const large = parts.filter(part => !part.two).length;
  return { parts, nets: [...nets.values()].sort((a, b) => natural(a.name, b.name)), packed: large > LARGE || parts.length > PARTS, lanes: LANES, skipped };
}
