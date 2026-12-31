import assert from 'node:assert/strict';
import { test } from 'node:test';

import { DEVICES, feedsDrawn, feedsOnBoard, leaving, placeFeeds, speakersBeside } from '../desk/feeds.js';

const box = { x: 0, y: 0, w: 600, h: 400 };
const within = (place, { x, y, w, h }) => place.x >= x && place.y >= y && place.x + place.w <= x + w && place.y + place.h <= y + h;

test('a device stands beside the circuit, on the side of its pins, and the window holds it', () => {
  for (const [x, side] of [[100, -1], [500, 1]]) {
    const { box: all, places: [place] } = placeFeeds(box, [{ type: 'bench', ends: [{ at: [x, 390] }, { at: [x + 10, 390] }] }]);
    assert.equal(place.side, side);
    assert.ok(side < 0 ? place.x + place.w < 0 : place.x > 600);
    assert.ok(within(place, all));
    // The cable comes to the side that looks to the circuit, from there.
    const [, , [cx], [ex]] = place.cables[0];
    assert.equal(ex, side < 0 ? place.x + place.w : place.x);
    assert.ok(side < 0 ? cx > ex : cx < ex);
    assert.ok(all.y + all.h > 400, 'the bend below the pins is in the window');
  }
});

test('a USB cable goes straight out of its socket and the window holds it, pulled out too', () => {
  for (const way of [[0, 1], [0, -1], [1, 0], [-1, 0]]) {
    const { box: all, places: [place] } = placeFeeds(box, [{ type: 'laptop', ends: [{ at: [300, 200], way }] }], 2);
    const long = way[0] ? place.w : place.h;
    assert.ok(long >= 2 * (146 + 34) && within(place, all));
    assert.ok(within({ x: 300, y: 200, w: 0, h: 0 }, place));
  }
});

test('two devices on one side do not lie on each other', () => {
  const at = y => ({ type: 'bench', ends: [{ at: [10, y] }, { at: [10, y + 10] }] });
  const { box: all, places } = placeFeeds(box, [at(210), at(200)]), [low, high] = places;
  assert.ok(high.y + high.h < low.y);
  assert.ok(places.every(place => within(place, all)));
});

test('two leads leave side by side over the nearer edge', () => {
  const way = (a, b) => leaving([{ at: a }, { at: b }], box);
  assert.deepEqual(way([50, 390], [50, 380]), [-1, 0]);
  assert.deepEqual(way([550, 100], [550, 110]), [1, 0]);
  assert.deepEqual(way([50, 390], [60, 390]), [0, 1]);
  assert.deepEqual(way([50, 20], [60, 20]), [0, -1]);
});

test('a USB cable goes to the socket, other supplies to the 5 V pin and the nearest ground', () => {
  const pins = [{ end: 'esp:5V.1', at: [0, 0] }, { end: 'esp:GND.1', at: [90, 0] }, { end: 'esp:GND.2', at: [0, 9] }, { end: 'vcc:VCC', at: [5, 50] }, { end: 'gnd:GND', at: [5, 70] }];
  const mouth = { at: [40, 80], way: [0, 1] }, feeds = (id, type) => feedsDrawn([{ id, name: 'V1', type }], pins, () => mouth);
  assert.deepEqual(feeds('esp:supply', 'laptop')[0].ends, [mouth]);
  assert.deepEqual(feeds('esp:supply', 'battery')[0].ends, [{ at: [0, 0] }, { at: [0, 9] }]);
  assert.deepEqual(feeds('vcc:supply', 'bench')[0].ends.map(({ at }) => at), [[5, 50], [5, 70]]);
  assert.deepEqual(feeds('none:supply', 'bench'), []);
  assert.deepEqual(feeds('esp:supply', ''), [], 'an ideal source is no thing');
});

test('on a KiCad board the leads go to the pads of the part, or to the connector on the net', () => {
  const pad = (net, x) => ({ net, at: [x, 0] }), pcb = {
    settings: { power: [{ net: '+5V', volts: 5, type: 'bench' }] },
    parts: [{ id: 'C1', pads: [pad('+5V', 1), pad('GND', 2)] }, { id: 'J2', pads: [pad('GND', 5), pad('+5V', 6)] }, { id: 'BT1', pads: [pad('CELL-', 8), pad('CELL+', 9)] }],
  };
  const places = (id, type) => feedsOnBoard([{ id, name: id, type }], pcb, ({ at }) => at, () => null).map(({ ends }) => ends.map(({ at }) => at[0]));
  assert.deepEqual(places('PS1', 'bench'), [[6, 5]]);
  assert.deepEqual(places('BT1', 'battery'), [[9, 8]]);
  assert.deepEqual(places('V9', 'bench'), []);
});

test('each supply that can be chosen has a device with its cables on it', () => {
  for (const { size: [wide, high] = [], out, below, cord } of Object.values(DEVICES)) assert.ok(cord ? !out : out ? out.every(y => y > 0 && y < high) : below.every(x => x > 0 && x < wide));
});

test('a speaker on a header stands beside the board with a wire to each pin, one on the board does not', () => {
  const pads = [{ name: '1', at: [590, 100] }, { name: '2', at: [590, 110] }], states = { J12: { kind: 'speaker' }, LS1: { kind: 'speaker' }, J5: { kind: 'touchpads' } };
  const parts = [{ id: 'J12', footprint: 'PinHeader_1x02', pads }, { id: 'LS1', footprint: 'Speaker_CUI', pads }, { id: 'J5', footprint: 'JST', pads }];
  const found = speakersBeside(states, { parts }, ({ at }) => at);
  assert.deepEqual(found.map(({ id }) => id), ['J12']);
  const { box: all, places: [place] } = placeFeeds(box, found);
  assert.equal(place.side, 1);
  assert.ok(place.x > 600 && within(place, all));
  assert.deepEqual(place.cables.map(([start]) => start), [[590, 100], [590, 110]]);
  assert.ok(place.cables.every(([, , , end]) => end[1] > place.y && end[1] <= place.y + place.h));
});
