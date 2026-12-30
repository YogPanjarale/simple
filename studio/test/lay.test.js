// Wires laid by hand: their corners, their moves in the file, and moving a piece.
import assert from 'node:assert/strict';
import test from 'node:test';

import { lineOf, movesOf, onward, pieceAt, pointsOf, shifted, tidy, wayOf } from '../desk/lay.js';
import { route } from '../wokwi.js';

let seed = 7;
const chance = n => { seed = (seed * 48271) % 2147483647; return seed % n; };
function some() {
  const points = [[chance(300), chance(300)]];
  for (let i = 0, way = chance(2); i < 1 + chance(7); i++, way = 1 - way) {
    const [x, y] = points.at(-1), far = (4 + chance(60)) * (chance(2) ? 1 : -1);
    points.push(way ? [x + far, y] : [x, y + far]);
  }
  return points;
}
const level = points => points.slice(1).every((point, i) => point[0] === points[i][0] || point[1] === points[i][1]);

test('What is laid is what the file draws', () => {
  for (let i = 0; i < 3000; i++) {
    const points = some();
    assert.deepEqual(route(points[0], points.at(-1), movesOf(points)), points, `${points}`);
    assert.deepEqual(pointsOf(lineOf(points)), points);
  }
});

test('A wire goes on with one corner, off the last piece, or the other one', () => {
  assert.deepEqual(onward([[0, 0]], [50, 20]), [[0, 0], [50, 0], [50, 20]]);
  assert.deepEqual(onward([[0, 0]], [20, 50]), [[0, 0], [0, 50], [20, 50]]);
  assert.deepEqual(onward([[0, 0]], [50, 20], true), [[0, 0], [0, 20], [50, 20]]);
  assert.deepEqual(onward([[0, 0], [10, 0]], [50, 20]), [[0, 0], [10, 0], [10, 20], [50, 20]]);
  assert.deepEqual(onward([[0, 0], [10, 0]], [50, 0]), [[0, 0], [50, 0]]);
});

test('A piece moves sideways, and the ends stay', () => {
  assert.deepEqual(shifted([[0, 0], [50, 0]], 0, { dx: 9, dy: 10 }), [[0, 0], [0, 10], [50, 10], [50, 0]]);
  assert.deepEqual(shifted([[0, 0], [50, 0], [50, 30]], 1, { dx: 10, dy: 9 }), [[0, 0], [60, 0], [60, 30], [50, 30]]);
  assert.deepEqual(shifted([[0, 0], [20, 0], [20, 30], [50, 30]], 1, { dx: -20, dy: 0 }), [[0, 0], [0, 30], [50, 30]]);
  for (let i = 0; i < 3000; i++) {
    const points = some(), piece = chance(points.length - 1), after = shifted(points, piece, { dx: chance(80) - 40, dy: chance(80) - 40 });
    if (after.length < 2) continue;
    assert.deepEqual([after[0], after.at(-1)], [points[0], points.at(-1)]);
    assert.ok(level(after), `${points} ${piece} ${after}`);
    assert.deepEqual(tidy(after), after);
  }
});

test('The piece below the pointer', () => {
  const points = [[0, 0], [50, 0], [50, 40]];
  assert.equal(pieceAt(points, { x: 20, y: 3 }), 0);
  assert.equal(pieceAt(points, { x: 47, y: 30 }), 1);
  assert.equal(wayOf([1, 1], [1, 1]), '');
});
