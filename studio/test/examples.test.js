// The examples with an ESP32-C3 do what their one line on the page says.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { readCircuit, toDiagram } from '../desk/circuit-text.js';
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

// f = 1.44 / ((RA + 2 RB) C), from the data sheet of the NE555.
test('the 555 flasher flashes at the calculated rate, and the knob changes it', async () => {
  const { run, act, findings } = await start('flasher');
  const rate = () => {
    const rises = [];
    let lit = true, now = run(1);
    for (let i = 0; rises.length < 5 && i < 800; i++) {
      now = run(0.01);
      const on = now.led1.amps > 0.001;
      if (on && !lit) rises.push(i);
      lit = on;
    }
    return { hertz: (rises.length - 1) / ((rises.at(-1) - rises[0]) * 0.05), amps: now.led1.amps };
  };
  // The knob shortens the resistor RB as it is turned up: 10 k and what is left of 10 k.
  for (const at of [0, 0.5, 1]) {
    act('knob', 'turn', at);
    const expected = 1.44 / ((1000 + 2 * (10000 + (1 - at) * 10000)) * 33e-6), { hertz } = rate();
    assert.ok(Math.abs(hertz / expected - 1) < 0.1, `knob ${at}: ${hertz} Hz, calculated ${expected} Hz`);
  }
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});

// IN+ is at 5 V through 10 k and ground through 10 k; 100 k goes to the output, which 4.7 k pulls up.
test('the light threshold switches at the calculated voltages', async () => {
  const { run, act, findings } = await start('threshold');
  const node = (volts, ohms) => (5 / 10e3 + volts / ohms) / (2 / 10e3 + 1 / ohms);
  const on = node(5, 104.7e3), off = node(0.15, 100e3);
  const lit = volts => {
    act('sensor', 'turn', volts / 5);
    return run(0.1).led1.amps > 0.001;
  };
  assert.equal(lit(1.5), false);
  const sweep = (from, to, wanted) => {
    for (let mv = from; mv !== to; mv += Math.sign(to - from) * 5) if (lit(mv / 1000) === wanted) return mv / 1000;
    return NaN;
  };
  const up = sweep(2450, 2800, true), down = sweep(2550, 2200, false);
  assert.ok(Math.abs(up - on) < 0.03, `on at ${up} V, calculated ${on.toFixed(3)} V`);
  assert.ok(Math.abs(down - off) < 0.03, `off at ${down} V, calculated ${off.toFixed(3)} V`);
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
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

test('the Arduino Zero lights as many LEDs as its potentiometer says', async () => {
  const { run, act, findings, text } = await start('zero');
  const lit = states => ['led1', 'led2', 'led3', 'led4'].filter(led => states[led].amps > 0.5e-3).length;
  assert.equal(lit(run(0.2)), 2);
  act('pot', 'turn', 1);
  assert.equal(lit(run(0.1)), 4);
  act('pot', 'turn', 0);
  assert.equal(lit(run(0.1)), 0);
  assert.match(text(), /Zero is running\r?\nlevel 2\r?\nlevel 4\r?\nlevel 0/);
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});

test('the traffic light of the Arduino Uno shows red after the button', async () => {
  const { run, act, findings, text } = await start('uno');
  const lit = states => ['red', 'yellow', 'green'].filter(led => states[led].amps > 5e-3);
  assert.deepEqual(lit(run(4)), ['green']);
  act('btn', 'press');
  run(0.1);
  act('btn', 'release');
  assert.deepEqual(lit(run(0.4)), ['yellow']);
  assert.deepEqual(lit(run(1)), ['red']);
  assert.deepEqual(lit(run(3)), ['red', 'yellow']);
  assert.deepEqual(lit(run(1)), ['green']);
  assert.match(text(), /green\r?\nyellow\r?\nred\r?\nred yellow\r?\ngreen/);
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});

test('the servo of the Arduino Nano follows its potentiometer', async () => {
  const { run, act, findings, text } = await start('nano');
  assert.ok(Math.abs(run(1).servo.angle - 90) < 2);
  act('pot', 'turn', 1);
  assert.ok(Math.abs(run(1).servo.angle - 180) < 2);
  assert.match(text(), /Nano is running\r?\nangle 90\r?\nangle 180/);
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});

test('the circuit of the manual, written as text, runs without a microcontroller', async () => {
  const help = fs.readFileSync(new URL('../desk/help.html', import.meta.url), 'utf8');
  const text = help.match(/<pre>(circuit Voltage above[^<]*)<\/pre>/)[1];
  const { circuit, problems } = readCircuit(text);
  assert.deepEqual(problems, []);
  const engine = createWasmEngine(module);
  const bytes = new TextEncoder().encode(JSON.stringify(toDiagram(circuit)));
  const { imported } = await engine.open({ id: 'own', files: [{ name: 'diagram.json', bytes }], rom: null });
  assert.equal(imported.controller, '');
  engine.command({ part: imported.names.knob, do: 'turn', value: 0.8 });
  for (let i = 0; i < 4; i++) engine.run(0.05);
  const now = engine.snapshot();
  assert.ok(now.parts[imported.names.led].amps > 0.001);
  assert.deepEqual(now.findings?.filter(finding => finding.severity !== 'note') ?? [], []);
});

// f = 1.44 / ((RA + 2 RB) C), from the data sheet of the NE555; the CD4017 takes one step a period.
test('the decade counter lights one LED at a time, in order, at the rate of the 555', async () => {
  const { run, findings } = await start('counter');
  const changes = [];
  let now = run(0.3), was = 0;
  for (let i = 0; i < 160; i++) {
    now = run(0.05);
    const lit = [1, 2, 3, 4, 5].filter(n => now[`led${n}`].amps > 0.001);
    assert.equal(lit.length, 1, `one LED at a time, not ${lit}`);
    if (lit[0] !== was) changes.push({ led: lit[0], at: i * 0.05 });
    was = lit[0];
  }
  changes.shift();
  changes.forEach(({ led }, i) => i && assert.equal(led, changes[i - 1].led % 5 + 1, 'in the order Q0 to Q4'));
  const hertz = (changes.length - 1) / (changes.at(-1).at - changes[0].at), expected = 1.44 / ((10e3 + 2 * 33e3) * 10e-6);
  assert.ok(Math.abs(hertz / expected - 1) < 0.05, `${hertz} steps a second, calculated ${expected}`);
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});

test('the transistors of the model file carry the calculated currents', async () => {
  const { run, act, findings, describe, last } = await start('transistor');
  assert.deepEqual(describe.spice.names, ['QDEMO', 'DDEMO', 'DARDEMO']);
  const close = (got, expected, part, what) => assert.ok(Math.abs(got / expected - 1) < part, `${what}: ${got}, calculated ${expected}`);
  let now = run(0.5);
  assert.ok(now.led1.amps < 1e-5 && now.led2.amps < 1e-5, 'both off at the start');

  act('button', 'press', true);
  now = run(0.5);
  // QDEMO is not saturated: IC = BF x IB, with IB = (5 V - VBE) / 470 k and VBE = VT ln(IC / IS).
  let collector = 1e-3;
  for (let i = 0; i < 8; i++) collector = 200 * (5 - 0.02585 * Math.log(collector / 10e-15)) / 470e3;
  close(now.led1.amps, collector, 0.02, 'the NPN');

  act('knob', 'turn', 1);
  now = run(0.5);
  // The pair is saturated: 0.72 V across it (VBE of Q2 and VCE of Q1) and 1.9 V across the red LED.
  close(now.led2.amps, (5 - 1.9 - 0.72) / 330, 0.03, 'the Darlington pair');
  // Its base takes two base-emitter voltages of about 0.66 V each.
  close((last().volts['knob-SIG'] - last().volts['q2-B']) / 100e3, (5 - 1.32) / 100e3, 0.02, 'its base current');
  assert.deepEqual(findings.filter(finding => finding.severity !== 'note'), []);
});

test('a model that is not known, or is for another kind of part, is named and not guessed', async () => {
  const change = model => files => files.map(file => (file.name.endsWith('diagram.json') ? { name: file.name, bytes: new TextEncoder().encode(new TextDecoder().decode(file.bytes).replace('"model":"QDEMO"', `"model":"${model}"`)) } : file));
  for (const [model, why] of [['XY999', /no model called XY999/], ['DDEMO', /is not an NPN transistor/], ['2N3906', /is not an NPN transistor/]]) {
    const { run, act, describe } = await start('transistor', change(model));
    assert.match(describe.imported.unknownModels.find(({ id }) => id === 'q1').why, why);
    act('button', 'press', true);
    assert.ok(run(0.3).led1.amps < 1e-5, `${model}: the part is not simulated`);
  }
  const known = await start('transistor', change('2N3904'));
  assert.deepEqual(known.describe.imported.unknownModels, []);
  // A custom IC has no usual model: once it is wired, it says that it needs one.
  const bare = { version: 1, parts: [['wokwi-vcc', 'v'], ['wokwi-gnd', 'g'], ['simple-dip8', 'u']].map(([type, id]) => ({ type, id, top: 0, left: 0, attrs: {} })), connections: [['v:VCC', 'u:8', 'red', []], ['u:4', 'g:GND', 'black', []]] };
  const empty = await start('transistor', () => [{ name: 'diagram.json', bytes: new TextEncoder().encode(JSON.stringify(bare)) }]);
  assert.match(empty.describe.imported.unknownModels[0].why, /it has no model/);
});

/** The CAN example, what each board's console says, and a press of one button. */
async function canBus(change) {
  const example = await start('canbus', change), said = { esp: '', esp2: '' };
  let now = null;
  const run = seconds => {
    for (let t = 0; t < seconds; t += 0.05) {
      now = example.run(0.05);
      for (const { part, text } of example.last().serial ?? []) if (part in said) said[part] += text;
    }
    return now;
  };
  run(1);
  const press = (key, down, seconds = 0.3) => { example.act(key, down ? 'press' : 'release'); return run(seconds); };
  return { ...example, run, press, said };
}
const lit = led => led.amps > 0.001;
const withFile = (name, content) => files => [...files, { name, bytes: new TextEncoder().encode(JSON.stringify(content)) }];

test('the button on one CAN node lights the LED of the other', async () => {
  const { press, said, findings, describe } = await canBus();
  assert.deepEqual(describe.imported.controllers.map(({ id, chip }) => `${id} ${chip}`), ['esp esp32c3', 'esp2 esp32c3']);
  let now = press('btn1', true);
  assert.deepEqual([lit(now.led1), lit(now.led2)], [false, true], JSON.stringify(said));
  now = press('btn1', false);
  assert.deepEqual([lit(now.led1), lit(now.led2)], [false, false]);
  now = press('btn2', true);
  assert.deepEqual([lit(now.led1), lit(now.led2)], [true, false]);
  assert.match(said.esp, /tx 120 pressed\r\ntx acknowledged[^]*rx 120 pressed/);
  assert.match(said.esp2, /rx 120 pressed\r\nrx 120 released[^]*tx 120 pressed\r\ntx acknowledged/);
  assert.deepEqual(errors(findings), []);
});

test('a CAN bus with CANH open carries no frame', async () => {
  const { press, said } = await canBus(withFile('faults.json', [{ kind: 'open', part: 'can1', pin: 'CANH' }]));
  // A sender without an answer repeats its frame all the time, which is slow to simulate.
  const now = press('btn1', true, 0.15);
  assert.equal(lit(now.led2), false);
  assert.match(said.esp, /no acknowledgement/);
  assert.doesNotMatch(said.esp2, /rx /);
});

test('a CAN bus with one terminator off is reported', async () => {
  const off = files => files.map(file => (file.name.endsWith('diagram.json')
    ? { ...file, bytes: new TextEncoder().encode(new TextDecoder().decode(file.bytes).replace('"id":"can2","top":350,"left":190,"attrs":{}', '"id":"can2","top":350,"left":190,"attrs":{"termination":"off"}')) }
    : file));
  const { press, findings } = await canBus(off);
  for (let i = 0; i < 3; i++) { press('btn1', true); press('btn1', false); }
  assert.ok(findings.some(finding => finding.code === 'can-termination' && /120 ohm/.test(finding.message)), JSON.stringify(findings));
});

// Several boards: a program named after a board is its own, another is for all the rest.
test('each of several boards gets its program', async () => {
  const given = async names => {
    const engine = createWasmEngine(module), read = name => new Uint8Array(fs.readFileSync(new URL(`../projects/canbus/${name}`, import.meta.url)));
    const files = [{ name: 'diagram.json', bytes: read('diagram.json') }, ...names.map(name => ({ name, bytes: read('canbus.bin') }))];
    return engine.open({ id: 'own', files, rom: null });
  };
  for (const names of [['app.bin'], ['esp2.bin', 'app.bin'], ['esp.bin', 'esp2.merged.bin']]) await given(names);
  await assert.rejects(given([]), /esp has no program: add esp\.bin, esp\.elf or esp\.uf2, or one program for all boards/);
  await assert.rejects(given(['esp.bin']), /esp2 has no program: add esp2\.bin/);
  await assert.rejects(given(['a.bin', 'b.bin']), /esp has no program of its own and there is more than one for all \(a\.bin, b\.bin\)/);
  await assert.rejects(given(['esp.bin', 'esp.elf', 'app.bin']), /esp has more than one program \(esp\.bin, esp\.elf\)/);
});
