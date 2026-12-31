import assert from 'node:assert/strict';

/** Reads the connections back from the drawn lines alone, as a person would, and compares them with the nets. */
export function drawn({ items, nets, box }) {
  const above = new Map();
  const root = key => { while (above.get(key) !== key) key = above.get(key); return key; };
  const join = (a, b) => { for (const key of [a, b]) if (!above.has(key)) above.set(key, key); above.set(root(a), root(b)); };
  const lines = items.filter(({ kind }) => kind === 'wire').flatMap(({ points }) => points.slice(1).map((b, i) => [points[i], b]));
  for (const [a, b] of lines) assert.ok(a[0] === b[0] || a[1] === b[1], 'a slanted line');
  const on = ([x, y], [[ax, ay], [bx, by]]) => x >= Math.min(ax, bx) && x <= Math.max(ax, bx) && y >= Math.min(ay, by) && y <= Math.max(ay, by);
  const spot = ([x, y]) => `at ${x} ${y}`;
  // An end of one line on another one joins them. Lines that only cross are not joined.
  lines.forEach((one, i) => {
    join(spot(one[0]), spot(one[1]));
    lines.forEach((other, j) => { if (i !== j) for (const end of one) if (on(end, other)) join(spot(end), spot(other[0])); });
  });
  const pins = new Map();
  for (const item of items) {
    for (const [end, x, y] of item.pins ?? []) {
      assert.ok(!pins.has(end), `${end} is drawn twice`);
      pins.set(end, spot([x, y]));
      join(spot([x, y]), spot([x, y]));
      for (const line of lines) if (on([x, y], line)) join(spot([x, y]), spot(line[0]));
    }
    if (['name', 'ground', 'supply'].includes(item.kind)) join(spot([item.x, item.y]), `net ${item.net}`);
    if (item.kind === 'dot') assert.ok(lines.filter(line => on([item.x, item.y], line)).length > 1, 'a dot on nothing');
  }
  const seen = new Map();
  for (const { name, pins: members } of nets) {
    const roots = new Set(members.map(({ id, pin }) => { assert.ok(pins.has(`${id}:${pin}`), `${id}:${pin} is missing`); return root(pins.get(`${id}:${pin}`)); }));
    assert.equal(roots.size, 1, `${name} is drawn in ${roots.size} pieces`);
    const [only] = roots;
    assert.ok(!seen.has(only), `${name} and ${seen.get(only)} are joined in the drawing`);
    seen.set(only, name);
  }
  for (const [end, place] of pins) if (!nets.some(({ pins }) => pins.some(({ id, pin }) => `${id}:${pin}` === end))) assert.ok(!seen.has(root(place)), `${end} is joined to ${seen.get(root(place))}`);
  assert.ok(Object.values(box).every(Number.isFinite));
  // No line and no other small part runs through a small part, and no two legs share a place.
  const bodies = items.filter(({ kind }) => kind === 'two').map(({ id, pins: [[, ax, ay], [, bx, by]] }) => ({ id, line: [[ax, ay], [bx, by]] }));
  const meet = ([[ax, ay], [bx, by]], [[cx, cy], [dx, dy]], inside) => Math.max(Math.min(ax, bx), Math.min(cx, dx) + inside * (cx !== dx)) < Math.min(Math.max(ax, bx), Math.max(cx, dx) - inside * (cx !== dx)) + 0.5 && Math.max(Math.min(ay, by), Math.min(cy, dy) + inside * (cy !== dy)) < Math.min(Math.max(ay, by), Math.max(cy, dy) - inside * (cy !== dy)) + 0.5;
  bodies.forEach(({ id, line: body }, i) => {
    for (const line of lines) assert.ok(!meet(line, body, 1), `a line runs through ${id}`);
    bodies.forEach((other, j) => assert.ok(i === j || !meet(other.line, body, 1), `${other.id} lies on ${id}`));
  });
  const legs = items.filter(({ kind }) => kind === 'block').flatMap(({ pins }) => pins.map(([, x, y]) => `${x} ${y}`));
  assert.equal(new Set(legs).size, legs.length, 'two legs at one place');
  // Boxes do not lie on each other.
  const blocks = items.filter(({ kind }) => kind === 'block');
  blocks.forEach((a, i) => blocks.slice(i + 1).forEach(b => assert.ok(a.x + a.w < b.x || b.x + b.w < a.x || a.y + a.h < b.y || b.y + b.h < a.y, `${a.id} lies on ${b.id}`)));
  return { items, nets };
}
