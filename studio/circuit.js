// Where parts, wires and names go. No browser objects.

export const BOX_WIDTH = 120;
const PIN_STEP = 18, HEAD = 36, GAP = 22, MARGIN = 10, LANE = 9;
/** Free space beside the boxes for stubs and the names of rails. */
const LETTER = 6.6, STUB = 14;

const GROUND = /^\/?(a|d)?gnd$|^\/?vss$/i;
const SUPPLY = /^\/?(\+.*|vcc|vdd|vbus|vbat|[0-9]+v[0-9]*)$/i;
const INPUTS = /^(button|switch|pot|encoder|ldr|ntc)$/;

/** Ground and supplies get a name at each pin instead of a wire. */
export const railName = net => (GROUND.test(net) || SUPPLY.test(net) ? net.replace(/^\//, '') : null);

/**
 * Three columns: what a person operates on the left, chips in the middle,
 * everything else on the right. Wires run upright in the two channels between
 * them, beside the names of the rails, and cross to the other channel below all
 * chips. `describe` as in README.md.
 */
export function layout(describe) {
  const columns = [[], [], []];
  for (const part of describe.parts ?? []) {
    const column = part.status === 'chip' ? 1 : INPUTS.test(part.kind ?? '') ? 0 : 2;
    columns[column].push(part);
  }

  // Which columns each net reaches, to turn pins towards their wires.
  const reach = new Map();
  columns.forEach((parts, c) => parts.forEach(part => (part.pins ?? []).forEach(([, , net]) => {
    if (!net || railName(net)) return;
    if (!reach.has(net)) reach.set(net, []);
    reach.get(net).push(c);
  })));
  const sideOf = (c, net) => {
    if (c !== 1) return c === 0 ? 1 : 0;
    return reach.get(net)?.includes(2) || SUPPLY.test(net ?? '') ? 1 : 0;
  };

  // The channels of each net: 0 lies left of the chips, 1 right of them.
  const lanes = [new Map(), new Map()], below = new Map(), room = [STUB, STUB, STUB, STUB];
  columns.forEach((parts, c) => parts.forEach(part => (part.pins ?? []).forEach(([, , net]) => {
    if (!net) return;
    const channel = c === 0 ? 0 : c === 2 ? 1 : sideOf(c, net), rail = railName(net);
    // Rails are written beside the pin: on the left or right half of a channel.
    if (rail) {
      const half = channel * 2 + (c > channel ? 1 : 0);
      room[half] = Math.max(room[half], 18 + rail.length * LETTER);
    } else if (reach.get(net).length > 1 && !lanes[channel].has(net)) lanes[channel].set(net, lanes[channel].size);
  })));
  for (const net of lanes[0].keys()) if (lanes[1].has(net)) below.set(net, below.size);

  const wide = channel => room[channel * 2] + room[channel * 2 + 1] + Math.max(0, lanes[channel].size - 1) * LANE;
  // A column without parts takes no space.
  const left = [], right = [];
  for (const c of [0, 1, 2]) {
    left.push(c ? right[c - 1] + wide(c - 1) : MARGIN);
    right.push(left[c] + (columns[c].length ? BOX_WIDTH : 0));
  }
  const width = right[2] + MARGIN;

  const boxes = [], pins = new Map(), tags = [];
  let height = 0;
  columns.forEach((parts, c) => {
    let y = MARGIN;
    for (const part of parts) {
      const sides = [[], []];
      for (const [number, name, net] of part.pins ?? []) sides[sideOf(c, net)].push({ number, name: name || number, net });
      const h = HEAD + PIN_STEP * Math.max(1, sides[0].length, sides[1].length) + 4;
      const box = { id: part.id, value: part.value ?? '', kind: part.kind ?? '', status: part.status, x: left[c], y, w: BOX_WIDTH, h, pins: [] };
      sides.forEach((list, side) => list.forEach((pin, i) => {
        const at = { ...pin, side, x: box.x + side * BOX_WIDTH, y: y + HEAD + PIN_STEP * i + PIN_STEP / 2 };
        box.pins.push(at);
        const rail = pin.net && railName(pin.net);
        if (rail) tags.push({ x: at.x, y: at.y, side, text: rail });
        else if (pin.net) {
          if (!pins.has(pin.net)) pins.set(pin.net, []);
          pins.get(pin.net).push({ x: at.x, y: at.y, channel: c === 0 ? 0 : c === 2 ? 1 : side });
        }
      }));
      boxes.push(box);
      y += h + GAP;
    }
    height = Math.max(height, y - GAP + MARGIN);
  });

  const chipsEnd = Math.max(MARGIN, ...boxes.filter(box => box.x === left[1]).map(box => box.y + box.h));
  const wires = [];
  for (const [net, ends] of pins) {
    if (ends.length < 2) continue;
    const dots = [];
    let d = '';
    const crossing = below.has(net) ? chipsEnd + 12 + below.get(net) * LANE : null;
    const trunks = [];
    for (const channel of [0, 1]) {
      const here = ends.filter(end => end.channel === channel);
      if (!here.length) continue;
      const x = right[channel] + room[channel * 2] + lanes[channel].get(net) * LANE;
      trunks.push(x);
      const ys = here.map(end => end.y);
      if (crossing !== null) ys.push(crossing);
      d += `M${x} ${Math.min(...ys)}V${Math.max(...ys)}`;
      for (const end of here) d += `M${end.x} ${end.y}H${x}`;
      // A dot where a wire branches, as in any circuit diagram.
      const inner = here.filter(end => (end.y > Math.min(...ys) && end.y < Math.max(...ys)) || here.some(other => other !== end && other.y === end.y && ys.length > 2));
      for (const end of inner) dots.push([x, end.y]);
      if (crossing !== null && crossing < Math.max(...ys)) dots.push([x, crossing]);
    }
    if (crossing !== null) d += `M${trunks[0]} ${crossing}H${trunks[1]}`;
    wires.push({ net, d, dots });
  }
  height = Math.max(height, below.size ? chipsEnd + 12 + below.size * LANE : 0, 60);
  return { width, height, boxes, wires, tags };
}
