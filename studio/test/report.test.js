// The report says what was found, checked and not checked, and its PDF is a sound file.
import assert from 'node:assert/strict';
import test from 'node:test';

import { codes, pdf, widthOf, wrapped } from '../desk/pdf.js';
import { limitText, report } from '../desk/report.js';
import { start } from './start.js';

const names = describe => new Map(Object.entries(describe.imported.names).map(([id, name]) => [name, id]));
const under = (blocks, head) => { const at = blocks.findIndex(({ is, text }) => is === 'head' && text === head); return at < 0 ? null : (blocks[at + 1].items ?? blocks[at + 1].text); };
const base = { name: 'Lamp', when: 'today', seconds: 2, findings: [], names: new Map([['R1', 'r1'], ['X1', 'x1'], ['D1', 'led']]) };

test('Nothing found is not the same as nothing wrong: what was not checked is said', () => {
  const describe = { parts: [
    { id: 'R1', kind: 'resistor', value: '220', status: 'simulated' },
    { id: 'X1', kind: null, value: 'MYSTERY', status: 'not simulated', why: 'no rule fits.' },
    { id: 'D1', kind: 'led', value: 'red', status: 'simulated', checks: [{ what: 'LED', most: 0.02, unit: 'A', source: 'approximate, not checked against a data sheet' }] },
    { id: 'helper', kind: 'resistor', value: '10k', status: 'simulated' },
  ] };
  const blocks = report({ ...base, describe });
  assert.match(blocks[1].text, /^It ran for 2 seconds, and nothing wrong was found in what was checked\.$/);
  assert.deepEqual(under(blocks, 'Checked'), ['led, red led: current at most 20 mA']);
  const not = under(blocks, 'Not checked');
  assert.equal(not[0], 'x1, MYSTERY: is not simulated and does nothing here (no rule fits).');
  assert.equal(not[1], 'Simulated, but without limits of current or voltage: r1.');
  assert.match(not[2], /approximate.*: led\./);
  assert.ok(!JSON.stringify(blocks).includes('helper'));
  assert.equal(under(report({ ...base, describe: { parts: [] } }), 'Checked'), 'No part of this circuit has limits that SIMPLE knows.');
});

test('Findings, steps, changes and assumptions are in it', () => {
  const blocks = report({
    ...base, describe: { parts: [] }, notes: ['A note.'], changes: new Map([['r1', { was: '10', value: '220' }]]),
    findings: [{ severity: 'Error', title: 'Too much', text: 'By far.', advice: 'Take 220.', parts: ['D1', 'R1'], t: 0.05123 }, { severity: 'Warning', title: 'Hm', text: '', parts: [] }],
    steps: [{ text: 'Press SW1', mark: 'ok', why: '' }, { text: 'Check', mark: 'failed', why: '3 V' }, { text: 'Wait', mark: '', why: '' }],
  });
  assert.equal(blocks[1].text, 'It ran for 2 seconds, with 1 error and 1 warning.');
  assert.deepEqual(blocks.find(({ is }) => is === 'item'), { is: 'item', mark: 'Error', title: 'Too much', text: 'By far. The same for r1. First at 0.0512 s.', advice: 'Take 220.' });
  assert.deepEqual(under(blocks, 'Run-through'), ['Press SW1: done', 'Check: failed (3 V)', 'Wait: not reached']);
  assert.deepEqual(under(blocks, 'Changed here'), ['r1: 220 instead of 10']);
  assert.deepEqual(under(blocks, 'Assumed'), ['A note.']);
  assert.match(report({ ...base, describe: { parts: [] }, problem: 'no answer.' })[1].text, /^The simulation stopped after 2 seconds: no answer\.$/);
});

test('Limits in words', () => {
  assert.equal(limitText({ what: 'supply', least: 3, most: 3.6, unit: 'V' }), 'supply 3 V to 3.6 V');
  assert.equal(limitText({ what: 'diode', most: 100, unit: 'V', reverse: true }), 'diode: reverse voltage at most 100 V');
});

test('The engine names the limits it watches in a real example', async () => {
  const board = await start('wokwi-fade');
  board.run(0.1);
  const blocks = report({ ...base, describe: board.describe, names: names(board.describe) }), checked = under(blocks, 'Checked');
  assert.ok(checked.some(line => /^led1, .*current at most \d+/.test(line)), checked.join('\n'));
  assert.ok(checked.some(line => /^esp, .*supply/.test(line)), checked.join('\n'));
});

test('A PDF: every object is where the table says, and long text goes on over pages', () => {
  const blocks = [{ is: 'title', text: 'Größe (1) \\ Ω' }, { is: 'picture' }, { is: 'head', text: 'Checked' }, { is: 'list', items: Array.from({ length: 120 }, (_, i) => `Part ${i} with some more words so that a line is not enough for all of it, as happens often.`) }];
  const file = pdf(blocks, { title: 'T', picture: { bytes: Uint8Array.of(255, 216, 1, 2), width: 40, height: 20 } }), text = Buffer.from(file).toString('latin1');
  assert.ok(text.startsWith('%PDF-1.4') && text.endsWith('%%EOF\n'));
  const table = Number(text.match(/startxref\n(\d+)/)[1]), rows = text.slice(table).match(/\d{10} 00000 n /g);
  rows.forEach((row, i) => assert.ok(text.startsWith(`${i + 1} 0 obj`, Number(row.slice(0, 10))), `object ${i + 1}`));
  assert.ok(Number(text.match(/\/Count (\d+)/)[1]) > 2);
  for (const [, length, body] of text.matchAll(/<< \/Length (\d+) >>\nstream\n([\s\S]*?)\nendstream/g)) assert.equal(body.length, Number(length));
  // Nothing is written below the edge of the page.
  for (const [, y] of text.matchAll(/Tf [\d.]+ (-?[\d.]+) Td/g)) assert.ok(Number(y) >= 32, y);
  assert.deepEqual(codes('a€ß'), [97, 0x80, 0xdf]);
  assert.equal(String.fromCharCode(...codes('1 Ω✓')), '1  ohm?');
  assert.ok(wrapped('one two three '.repeat(9), 10, 100).every(line => widthOf(line, 10) <= 100));
  assert.ok(wrapped('x'.repeat(200), 10, 100).length > 5);
});
