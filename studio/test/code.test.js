// The code editor of a circuit: words get a kind, the next word is offered, lines and parts find each other.
import assert from 'node:assert/strict';
import test from 'node:test';
import { completions, lineOf, painted, subject } from '../desk/code.js';

const TEXT = 'circuit Lamp\nparts\n  esp  ESP32-C3\n  led1  LED red\n  bb  breadboard\nwires\n  # the lamp\n  esp.5 - led1.A green\n  led1.C - esp.GND.1 black\npicture\n  esp  at 0 0\n';
const offered = (line, block = 'wires') => { const text = `${TEXT.split('picture')[0].split('wires')[0]}${block === 'parts' ? '' : `${block}\n`}${line}`; return completions(text, text.length).items; };

test('nothing is lost when a text is painted', () => {
  assert.equal(painted(TEXT).map(line => line.map(([, text]) => text).join('')).join('\n'), TEXT);
  assert.deepEqual(painted(TEXT)[3].filter(([kind]) => kind !== 'plain'), [['name', 'led1'], ['type', 'LED']]);
  assert.deepEqual(painted(TEXT)[6].at(-1), ['remark', '# the lamp']);
  assert.deepEqual(painted(TEXT)[7].map(([kind]) => kind).filter(kind => kind !== 'plain'), ['name', 'sign', 'name', 'colour']);
});

test('what may come next is offered', () => {
  assert.deepEqual(offered('  led1.'), ['led1.A', 'led1.C']);
  assert.ok(offered('  le').includes('led1.'));
  assert.ok(offered('  esp.GN').every(item => item.startsWith('esp.GND')) && offered('  esp.GN').length);
  assert.deepEqual(offered('  esp.5 '), ['-', 'in']);
  assert.ok(offered('  esp.5 - led1.A gr').includes('green'));
  assert.ok(offered('  bb.12').includes('bb.12t.a'));
  assert.ok(offered('  r1 res', 'parts').includes('resistor'));
  assert.ok(offered('  led2 LED r', 'parts').includes('red'));
  assert.deepEqual(offered('  scope led1.A', 'tools'), []);
  assert.deepEqual(offered('  i2c sda=esp.8 ', 'tools'), ['scl=']);
});

test('a line leads to its part or wire, and back', () => {
  assert.deepEqual(subject(TEXT, 3), { id: 'led1' });
  assert.deepEqual(subject(TEXT, 8), { wire: 1 });
  assert.deepEqual(subject(TEXT, 10), { id: 'esp' });
  for (const line of [0, 1, 6, 9]) assert.equal(subject(TEXT, line), null);
  assert.equal(lineOf(TEXT, { wire: 0 }), 7);
  assert.equal(lineOf(TEXT, { id: 'bb' }), 4);
  assert.equal(lineOf(TEXT, { id: 'none' }), -1);
});
