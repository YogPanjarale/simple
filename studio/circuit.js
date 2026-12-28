// Where parts, wires and names go. No browser objects.

export const BOX_WIDTH = 104;
const PIN_STEP = 18, HEAD = 34, GAP = 22, MARGIN = 10, CHANNEL = 92;
export const WIDTH = MARGIN * 2 + BOX_WIDTH * 3 + CHANNEL * 2;

const GROUND = /^\/?(a|d)?gnd$|^\/?vss$/i;
const SUPPLY = /^\/?(\+.*|vcc|vdd|vbus|vbat|[0-9]+v[0-9]*)$/i;
const INPUTS = /^(button|switch|pot|encoder|ldr|ntc)$/;

/** Ground and supplies get a name at each pin instead of a wire. */
export const railName = net => (GROUND.test(net) || SUPPLY.test(net) ? net.replace(/^\//, '') : null);

/**
 * Three columns: what a person operates on the left, chips in the middle,
 * everything else on the right. `describe` as in README.md.
 */
export function layout(describe) {
  const columns = [[], [], []];
  for (const part of describe.parts ?? []) {
    const column = part.status === 'chip' ? 1 : INPUTS.test(part.kind ?? '') ? 0 : 2;
    columns[column].push(part);
  }
  const left = [0, 1, 2].map(c => MARGIN + c * (BOX_WIDTH + CHANNEL));

  // Which columns each net reaches, to turn pins towards their wires.
  const reach = new Map();
  columns.forEach((parts, c) => parts.forEach(part => (part.pins ?? []).forEach(([, , net]) => {
    if (!net || railName(net)) return;
    if (!reach.has(net)) reach.set(net, new Set());
    reach.get(net).add(c);
  })));

  const boxes = [], pins = new Map(), tags = [];
  let height = 0;
  columns.forEach((parts, c) => {
    let y = MARGIN;
    for (const part of parts) {
      const sides = [[], []];
      for (const [number, name, net] of part.pins ?? []) {
        let side = c === 0 ? 1 : 0;
        if (c === 1) side = reach.get(net)?.has(2) || SUPPLY.test(net ?? '') ? 1 : 0;
        sides[side].push({ number, name: name || number, net });
      }
      const h = HEAD + PIN_STEP * Math.max(1, sides[0].length, sides[1].length);
      const box = { id: part.id, value: part.value ?? '', kind: part.kind ?? '', status: part.status, x: left[c], y, w: BOX_WIDTH, h, pins: [] };
      sides.forEach((list, side) => list.forEach((pin, i) => {
        const at = { ...pin, side, x: box.x + side * BOX_WIDTH, y: y + HEAD + PIN_STEP * i + PIN_STEP / 2 };
        box.pins.push(at);
        const rail = pin.net && railName(pin.net);
        if (rail) tags.push({ x: at.x, y: at.y, side, text: rail });
        else if (pin.net) {
          if (!pins.has(pin.net)) pins.set(pin.net, []);
          pins.get(pin.net).push({ ...at, column: c });
        }
      }));
      boxes.push(box);
      y += h + GAP;
    }
    height = Math.max(height, y - GAP + MARGIN);
  });

  // Each net gets its own upright line in the channel beside its first pin.
  const wires = [], used = [0, 0];
  for (const [net, ends] of pins) {
    if (ends.length < 2) continue;
    // Channel 0 lies between the left and the middle column, 1 right of the middle.
    const channel = ends[0].column === 1 ? ends[0].side : ends[0].column === 0 ? 0 : 1;
    const slot = used[channel]++;
    const trunk = left[channel] + BOX_WIDTH + 16 + (slot % 9) * 8;
    const d = ends.slice(1).map(end => `M${ends[0].x} ${ends[0].y}H${trunk}V${end.y}H${end.x}`).join('');
    wires.push({ net, d });
  }
  return { width: WIDTH, height: Math.max(height, 60), boxes, wires, tags };
}
