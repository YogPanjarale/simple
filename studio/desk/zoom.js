// Which piece of the circuit the window shows. No browser objects.

/** At most this many times larger than the whole circuit in the window. */
export const NEAREST = 12;

const clamp = (value, low, high) => Math.min(high, Math.max(low, value));

/** Keeps the middle of the piece on the circuit. */
function inside(base, { x, y, w, h }) {
  if (w >= base.w) return { ...base };
  return { x: clamp(x, base.x - w / 2, base.x + base.w - w / 2), y: clamp(y, base.y - h / 2, base.y + base.h - h / 2), w, h };
}

/** `factor` above 1 brings the circuit nearer; the point `at` stays where it is on the screen. */
export function zoomed(base, piece, factor, at = { x: piece.x + piece.w / 2, y: piece.y + piece.h / 2 }) {
  const w = clamp(piece.w / factor, base.w / NEAREST, base.w), share = w / piece.w;
  return inside(base, { x: at.x - (at.x - piece.x) * share, y: at.y - (at.y - piece.y) * share, w, h: base.h * w / base.w });
}

export const moved = (base, piece, dx, dy) => inside(base, { ...piece, x: piece.x + dx, y: piece.y + dy });

/** The piece around `box`, a part, with room to see what it is connected to. */
export function around(base, box) {
  const w = clamp(Math.max(box.w, box.h * base.w / base.h) * 5, base.w / 6, base.w), h = base.h * w / base.w;
  return inside(base, { x: box.x + box.w / 2 - w / 2, y: box.y + box.h / 2 - h / 2, w, h });
}
