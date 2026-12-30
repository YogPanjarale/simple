// The examples with an ESP32-C3 do what their one line on the page says.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { PROJECTS } from '../projects.js';
import { createWasmEngine } from '../wasm-engine.js';
import { module, start } from './start.js';

// Remarks on registers of the chip are no fault of the circuit.
const errors = findings => findings.filter(finding => finding.code !== 'unmodelled-register');

test('the code lock opens for its code only, and closes again', async () => {
  const { run, act, findings, text } = await start('lock');
  const type = keys => {
    for (const key of keys) {
      act('keys', 'press', key);
      run(0.1);
      act('keys', 'release', key);
      run(0.1);
    }
    return run(0.5);
  };
  let now = run(0.6);
  assert.match(now.lcd.lines[0], /^Enter the code/, JSON.stringify([now.lcd, text(), findings]));
  now = type('99');
  assert.match(now.lcd.lines[1], /^\*\* /);
  now = type('#');
  assert.match(now.lcd.lines[0], /^Wrong code/);
  assert.ok(now.door.angle < 5);
  run(1.5);
  now = type('1234#');
  assert.match(now.lcd.lines[0], /^Open/);
  assert.match(now.lcd.lines[1], /^ *$/);
  assert.ok(Math.abs(now.door.angle - 90) < 3, `${now.door.angle}`);
  now = run(5);
  assert.match(now.lcd.lines[0], /^Enter the code/);
  assert.ok(now.door.angle < 5);
  assert.deepEqual(errors(findings), []);
});

test('the parking sensor changes its light with the distance', async () => {
  const { run, act, findings, text } = await start('parking');
  const lit = now => ['red', 'yellow', 'green'].filter(id => now[id].amps > 0.001).join();
  assert.equal(lit(run(0.8)), 'green', text());
  act('sonar', 'distance', 50);
  assert.equal(lit(run(0.3)), 'yellow');
  act('sonar', 'distance', 5);
  assert.equal(lit(run(0.3)), 'red');
  const told = [...text().matchAll(/(\d+) cm/g)].map(match => Number(match[1]));
  for (const [i, cm] of [120, 50, 5].entries()) assert.ok(Math.abs(told[i] - cm) <= 2, `${told}`);
  assert.deepEqual(errors(findings), []);
});

test('the room climate is read, and the light warns when it is hot', async () => {
  const { run, act, findings, text } = await start('climate');
  let now = run(2.6);
  assert.match(text(), /22\.5C 48%/, text());
  assert.ok(now.warm.amps < 0.0001);
  act('sensor', 'temp', 31.2);
  now = run(2.2);
  assert.match(text(), /31\.2C 48%/);
  assert.ok(now.warm.amps > 0.001);
  assert.deepEqual(errors(findings), []);
});

test('the colour display is filled with rectangles and a gradient', async () => {
  const engine = createWasmEngine(module);
  const { files } = PROJECTS.find(project => project.id === 'colour');
  const { imported } = await engine.open({ id: 'colour', files: files.map(name => ({ name, bytes: fs.readFileSync(new URL(`../${name}`, import.meta.url)) })), rom: null });
  let text = '';
  for (let t = 0; t < 2 && !text.includes('drawn'); t += 0.05) {
    engine.run(0.05);
    text += (engine.snapshot().serial ?? []).filter(line => line.part === 'monitor').map(line => line.text).join('');
  }
  assert.match(text, /drawn/);
  const { width, height, rgb } = engine.screen(imported.names.tft);
  assert.deepEqual([width, height], [240, 320]);
  // A point of the landscape picture on the upright glass, which the drawing turns.
  const at = (x, y) => [...rgb.subarray(((319 - x) * 240 + y) * 3).subarray(0, 3)];
  assert.deepEqual([at(5, 5), at(60, 45), at(160, 45), at(260, 45)], [[0, 0, 121], [255, 0, 0], [0, 255, 0], [0, 0, 255]]);
});

for (const id of ['tilt', 'remote', 'scale', 'theremin']) {
  test(`the run-through of ${id} passes, and nothing is found wrong`, async () => {
    const engine = createWasmEngine(module);
    const { files } = PROJECTS.find(project => project.id === id);
    await engine.open({ id, files: files.map(name => ({ name, bytes: fs.readFileSync(new URL(`../${name}`, import.meta.url)) })), rom: null });
    engine.command({ do: 'play' });
    const findings = [];
    let play;
    for (let t = 0; t < 6 && !play?.finished; t += 0.05) {
      engine.run(0.05);
      const now = engine.snapshot();
      findings.push(...now.findings ?? []);
      play = now.play;
    }
    assert.ok(play.finished && play.passed, JSON.stringify(play));
    assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
  });
}

test('the mistake is found: too small a resistor for the red LED', async () => {
  const { run, findings } = await start('mistake');
  run(2);
  const [found, ...others] = errors(findings);
  assert.deepEqual(others, []);
  assert.match(found.detail, /LED of led1 carries 2\d\.\d+ mA, rated for 20\.0+ mA; usual for a small LED/);
});

test('the Blue Pill dims its LED with the knob and switches it with the button', async () => {
  const { run, act, findings, text } = await start('bluepill');
  run(0.6);
  assert.match(text(), /Blue Pill is running\r?\nknob 20\d\d, LED 48 %/);
  act('knob', 'set', 1);
  assert.ok(run(0.4).led.amps > 0.003);
  assert.match(text(), /knob 4095, LED 100 %/);
  act('button', 'press');
  run(0.1);
  act('button', 'release');
  assert.ok(run(0.4).led.amps < 1e-6);
  assert.match(text(), /LED off/);
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});

test('the Black Pill reads its sensor over I2C', async () => {
  const { run, act, findings, text } = await start('blackpill');
  run(0.7);
  act('imu', 'accelX', 0.6);
  run(0.6);
  assert.match(text(), /Black Pill is running\r?\ntilt 0 degrees[^]*tilt 31 degrees/);
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});

test('the XIAO SAMD21 measures the light', async () => {
  const { run, act, findings, text } = await start('xiaolight');
  run(0.3);
  act('light', 'lux', 1);
  run(0.7);
  assert.match(text(), /XIAO is running\r?\nlight 75 %\r?\nlight 3 %/);
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});
