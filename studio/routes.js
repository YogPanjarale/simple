// Ways for wires that nobody has laid: straight pieces around the parts. No browser objects.

/** Free room around a part, and between wires side by side. */
const ROOM = 9, LANE = 7;
/** What a corner costs, in pixels of way; and how many times longer it is over a part, or along another wire. */
const CORNER = 24, OVER = 40, ALONG = 6;
/** Beyond this the search takes too long to follow a hand. */
const MOST = 26;

/** Over a part, or so close to its edge that it looks like it. */
const CLOSE = 4;
const inside = ([x, y], [left, top, right, bottom]) => x > left - CLOSE && x < right + CLOSE && y > top - CLOSE && y < bottom + CLOSE;

/** Whether these corners lead over one of the boxes, other than close to the ends. */
export function crosses(points, boxes) {
  for (let i = 1; i < points.length; i++) {
    const [[x1, y1], [x2, y2]] = [points[i - 1], points[i]];
    for (const [left, top, right, bottom] of boxes) {
      const over = Math.min(Math.max(x1, x2), right) - Math.max(Math.min(x1, x2), left), up = Math.min(Math.max(y1, y2), bottom) - Math.max(Math.min(y1, y2), top);
      if (over >= 0 && up >= 0 && Math.max(over, up) > 16) return true;
    }
  }
  return false;
}

const lines = values => [...new Set(values.map(Math.round))].sort((a, b) => a - b).filter((value, i, all) => !i || value - all[i - 1] >= 1);

/**
 * Lays wires one after the other. `boxes` are `[left, top, right, bottom]` of the parts; `wires` have
 * `from`, `to` and perhaps `points` that stay. Answers the corners of each wire.
 */
export function layWires(wires, boxes) {
  if (boxes.length > MOST) return wires.map(({ points }) => points);
  const ends = wires.flatMap(({ from, to }) => [from, to]);
  const beside = [0, 1, 2].map(lane => ROOM + lane * LANE);
  const xs = lines([...boxes.flatMap(([left, , right]) => beside.flatMap(far => [left - far, right + far])), ...ends.map(([x]) => x)]);
  const ys = lines([...boxes.flatMap(([, top, , bottom]) => beside.flatMap(far => [top - far, bottom + far])), ...ends.map(([, y]) => y)]);
  const w = xs.length, h = ys.length, at = (x, y) => y * w + x;
  // The way from each crossing to the next one on the right, and to the next one below.
  const right = new Float32Array(w * h), down = new Float32Array(w * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const over = point => boxes.some(box => inside(point, box));
    if (x + 1 < w) right[at(x, y)] = (xs[x + 1] - xs[x]) * (over([(xs[x] + xs[x + 1]) / 2, ys[y]]) ? OVER : 1);
    if (y + 1 < h) down[at(x, y)] = (ys[y + 1] - ys[y]) * (over([xs[x], (ys[y] + ys[y + 1]) / 2]) ? OVER : 1);
  }
  // Another wire makes a way longer once, not once more for each: over a part is always worse.
  const crowd = { right: new Uint8Array(w * h).fill(1), down: new Uint8Array(w * h).fill(1) };
  const taken = points => {
    for (let i = 1; i < points.length; i++) {
      const [[x1, y1], [x2, y2]] = [points[i - 1], points[i]].map(point => point.map(Math.round));
      const flat = y1 === y2, along = flat ? xs : ys, across = (flat ? ys : xs), low = flat ? Math.min(x1, x2) : Math.min(y1, y2), high = flat ? Math.max(x1, x2) : Math.max(y1, y2), own = flat ? y1 : x1;
      for (let k = 0; k < across.length; k++) {
        const far = Math.abs(across[k] - own);
        if (far >= LANE - 1) continue;
        for (let n = 0; n + 1 < along.length; n++) if (along[n] < high && along[n + 1] > low) {
          const full = flat ? crowd.right : crowd.down, ways = flat ? right : down, i = flat ? at(n, k) : at(k, n), next = Math.max(full[i], far < 3 ? ALONG : 2);
          ways[i] *= next / full[i];
          full[i] = next;
        }
      }
    }
  };
  // Wires that are laid already come first; then the short ones, which have the least choice.
  const found = wires.map(({ points }) => points ?? null);
  found.forEach(points => { if (points) taken(points); });
  const length = ({ from, to }) => Math.abs(from[0] - to[0]) + Math.abs(from[1] - to[1]);
  for (const i of [...wires.keys()].filter(i => !found[i]).sort((a, b) => length(wires[a]) - length(wires[b]))) {
    found[i] = search(wires[i], { xs, ys, w, h, right, down });
    taken(found[i]);
  }
  return found;
}

function search({ from, to }, { xs, ys, w, h, right, down }) {
  const place = ([x, y]) => ys.indexOf(Math.round(y)) * w + xs.indexOf(Math.round(x)), start = place(from), goal = place(to);
  // Two states for each crossing: come along (0) or up and down (1).
  const cost = new Float32Array(w * h * 2).fill(Infinity), before = new Int32Array(w * h * 2).fill(-1);
  const heap = [], put = (state, value, rank) => {
    let i = heap.length;
    heap.push([rank, state, value]);
    while (i) { const up = (i - 1) >> 1; if (heap[up][0] <= heap[i][0]) break; [heap[up], heap[i]] = [heap[i], heap[up]]; i = up; }
  };
  const take = () => {
    const top = heap[0], last = heap.pop();
    if (heap.length) {
      heap[0] = last;
      for (let i = 0; ;) {
        let next = 2 * i + 1;
        if (next >= heap.length) break;
        if (next + 1 < heap.length && heap[next + 1][0] < heap[next][0]) next++;
        if (heap[i][0] <= heap[next][0]) break;
        [heap[i], heap[next]] = [heap[next], heap[i]];
        i = next;
      }
    }
    return top;
  };
  const gx = xs[goal % w], gy = ys[Math.floor(goal / w)], left = node => Math.abs(xs[node % w] - gx) + Math.abs(ys[Math.floor(node / w)] - gy);
  const reach = (state, value, came) => {
    if (value >= cost[state]) return;
    cost[state] = value;
    before[state] = came;
    put(state, value, value + left(state >> 1));
  };
  reach(start * 2, 0, -1);
  reach(start * 2 + 1, 0, -1);
  let end = -1;
  while (heap.length) {
    const [, state, value] = take();
    if (value > cost[state]) continue;
    const node = state >> 1, way = state & 1, x = node % w, y = Math.floor(node / w);
    if (node === goal) { end = state; break; }
    const flat = value + (way ? CORNER : 0), steep = value + (way ? 0 : CORNER);
    if (x + 1 < w) reach((node + 1) * 2, flat + right[node], state);
    if (x) reach((node - 1) * 2, flat + right[node - 1], state);
    if (y + 1 < h) reach((node + w) * 2 + 1, steep + down[node], state);
    if (y) reach((node - w) * 2 + 1, steep + down[node - w], state);
  }
  const points = [];
  for (let state = end; state >= 0; state = before[state]) points.unshift([xs[(state >> 1) % w], ys[Math.floor((state >> 1) / w)]]);
  // The ends lie on the pins to the pixel; a corner stands only where the way turns.
  const turns = (point, i) => points[i - 1][0] !== points[i + 1][0] && points[i - 1][1] !== points[i + 1][1];
  const corners = points.filter((point, i) => !i || i === points.length - 1 || turns(point, i));
  if (corners.length < 3) return [from, to];
  const line = (end, next, exact) => { const way = end[0] === next[0] ? 0 : 1; next[way] = exact[way]; };
  line(corners[0], corners[1], from);
  line(corners.at(-1), corners.at(-2), to);
  corners[0] = from;
  corners[corners.length - 1] = to;
  return corners;
}
