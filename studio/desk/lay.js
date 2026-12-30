// Laying a wire by hand: corners, bends, and moving one piece of it. Every piece is level or upright. No browser objects.
import { PITCH } from '../wokwi.js';

const same = (a, b) => Math.abs(a - b) < 0.05;
const round = n => Math.round(n * 10) / 10;
/** The way of the piece from a to b: 'h', 'v', or '' if they are one place. */
export const wayOf = (a, b) => (same(a[1], b[1]) ? (same(a[0], b[0]) ? '' : 'h') : 'v');

/** Without doubled places and without bends that are none. */
export function tidy(points) {
  const out = [];
  for (const point of points) {
    if (out.length && !wayOf(out.at(-1), point)) continue;
    if (out.length > 1 && wayOf(out.at(-2), out.at(-1)) === wayOf(out.at(-1), point)) out.pop();
    if (!out.length || wayOf(out.at(-1), point)) out.push(point);
  }
  return out;
}

/** The way on from the last point to `to`, with one corner. It turns off the last piece; `flip` takes the other corner. */
export function onward(points, to, flip = false) {
  const last = points.at(-1), before = points.at(-2), dx = Math.abs(to[0] - last[0]), dy = Math.abs(to[1] - last[1]);
  const first = before ? (wayOf(before, last) === 'h' ? 'v' : 'h') : dx >= dy ? 'h' : 'v';
  const corner = (first === 'h') !== flip ? [to[0], last[1]] : [last[0], to[1]];
  return tidy([...points, corner, to]);
}

/** A place for a bend: in steps of half a hole from the last point. */
export function step(from, { x, y }) {
  const near = (a, b) => round(a + Math.round((b - a) / (PITCH / 2)) * (PITCH / 2));
  return [near(from[0], x), near(from[1], y)];
}

/**
 * The points as the moves of a diagram, h and v with a length. The last two pieces are left out, for they
 * follow from the ends: so the wire keeps its shape when a part is moved.
 */
export function movesOf(points) {
  const all = tidy(points), moves = [];
  for (let i = 1; i < all.length; i++) {
    const way = wayOf(all[i - 1], all[i]);
    moves.push(way + round(way === 'h' ? all[i][0] - all[i - 1][0] : all[i][1] - all[i - 1][1]));
  }
  return moves.slice(0, Math.max(1, moves.length - 2));
}

/** Which piece is nearest to a place. */
export function pieceAt(points, { x, y }) {
  let best = 0, least = Infinity;
  for (let i = 1; i < points.length; i++) {
    const [a, b] = [points[i - 1], points[i]], inside = (v, p, q) => Math.min(Math.max(v, Math.min(p, q)), Math.max(p, q));
    const far = Math.hypot(x - inside(x, a[0], b[0]), y - inside(y, a[1], b[1]));
    if (far < least) { least = far; best = i - 1; }
  }
  return best;
}

/** The wire with one piece moved sideways. The ends stay where they are. */
export function shifted(points, piece, { dx, dy }) {
  const all = points.map(point => [...point]), way = wayOf(all[piece], all[piece + 1]), first = piece === 0, last = piece === all.length - 2;
  const moved = [piece, piece + 1].map(i => (way === 'h' ? [all[i][0], round(all[i][1] + dy)] : [round(all[i][0] + dx), all[i][1]]));
  return tidy([...all.slice(0, piece), ...(first ? [all[0]] : []), ...moved, ...(last ? [all.at(-1)] : []), ...all.slice(piece + 2)]);
}

/** The points of a drawn line. */
export const pointsOf = d => [...d.matchAll(/[ML](-?[\d.]+) (-?[\d.]+)/g)].map(([, x, y]) => [Number(x), Number(y)]);
export const lineOf = points => points.map(([x, y], i) => `${i ? 'L' : 'M'}${x} ${y}`).join('');
