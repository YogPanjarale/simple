import test from 'node:test';
import assert from 'node:assert/strict';

import { createEngine } from '../engine.js';
import { createHost, MAX_DEBT_MS, SLICE_MS } from '../host.js';
import { createDemoEngine } from '../demo-engine.js';
import { PROJECTS, missing } from '../projects.js';
import { createSound, tones } from '../sound.js';
import { applySnapshot, createView, findingText, formatMilliamps, gaps, ledLight, plainText, rgbToRgba, SERIAL_KEEP, timeText, echoes, cause, serialShown } from '../view.js';
import { layout, railName } from '../circuit.js';

test('LED light follows the current', () => {
  assert.deepEqual(ledLight({ color: 'red', amps: 0 }).level, 0);
  assert.equal(ledLight({ color: 'red', amps: 0.02 }).level, 1);
  assert.equal(ledLight({ color: 'red', amps: 0.05 }).level, 1);
  assert.equal(ledLight({ color: 'red', amps: -0.001 }).milliamps, 0);
  assert.equal(ledLight({ amps: 0.004 }).milliamps, 4);
  const weak = ledLight({ color: 'green', amps: 0.001 }).level;
  const strong = ledLight({ color: 'green', amps: 0.01 }).level;
  assert.ok(weak > 0 && weak < strong && strong < 1);
  // The engine's own share of the rating wins over the 20 mA of the page.
  assert.equal(ledLight({ amps: 0.005, light: 1 }).level, 1);
  assert.equal(ledLight({ amps: NaN }).level, 0);
  assert.deepEqual(ledLight({ rgb: [0, 128, 64] }).rgb, [0, 255, 128]);
  assert.equal(ledLight({ rgb: [0, 0, 0] }).level, 0);
});

test('milliamps are written out', () => {
  assert.equal(formatMilliamps(0), '0.00 mA');
  assert.equal(formatMilliamps(0.001), '<0.01 mA');
  assert.equal(formatMilliamps(12.34), '12.3 mA');
  assert.equal(formatMilliamps(null), '');
});

test('display bytes become canvas pixels', () => {
  const rgba = rgbToRgba(Uint8Array.from([1, 2, 3, 250, 251, 252]), 2, 1);
  assert.deepEqual([...rgba], [1, 2, 3, 255, 250, 251, 252, 255]);
  assert.throws(() => rgbToRgba(new Uint8Array(5), 2, 1), /does not fit/);
});

test('snapshots add up to a view', () => {
  const view = createView();
  applySnapshot(view, { t: 1, parts: { A: { kind: 'led' } }, serial: [{ part: 'U1', port: 'usb', text: 'he' }], findings: [{ id: 0, count: 1 }] });
  applySnapshot(view, { t: 2, serial: [{ part: 'U1', port: 'usb', text: 'llo' }], findings: [{ id: 0, count: 2 }], notes: ['n'] });
  assert.equal(view.t, 2);
  assert.equal(view.serial.get('U1 usb'), 'hello');
  assert.equal(view.findings.size, 1);
  assert.equal(view.findings.get(0).count, 2);
  assert.deepEqual(view.notes, ['n']);
  applySnapshot(view, { serial: [{ part: 'U1', port: 'usb', text: 'x'.repeat(SERIAL_KEEP + 5) }] });
  assert.equal(view.serial.get('U1 usb').length, SERIAL_KEEP);
});

test('findings and gaps are put into words', () => {
  const words = findingText({ id: 3, t: 0.5, severity: 'error', code: 'x', part: 'D1', net: 'LED', detail: 'Too much current.', rule: 'data sheet', count: 2 });
  assert.equal(words.severity, 'Error');
  assert.equal(words.text, 'Too much current.');
  assert.equal(words.where, 'part D1, net LED, first at 0.500 s, happened 2 times, limit from: data sheet');
  assert.deepEqual(gaps({ parts: [{ id: 'U9', status: 'not simulated', why: 'no model' }, { id: 'R1', status: 'simulated' }], mismatches: ['m'] }), ['U9 is not simulated: no model', 'm']);
});

test('time and speed are shown as measured', () => {
  assert.equal(timeText(0, { real: 0, factor: null }).speed, 'not measured yet');
  assert.deepEqual(timeText(1.5, { real: 3, factor: 0.5 }), { simulated: '1.50 s', real: '3.00 s', speed: '0.50 x real time' });
});

/** Straight pieces of a wire as [x1, y1, x2, y2]. */
function pieces(d) {
  const all = [];
  let x = 0, y = 0;
  for (const [, letter, numbers] of d.matchAll(/([MHV])([\d. ]+)/g)) {
    const [a, b] = numbers.trim().split(' ').map(Number);
    if (letter === 'M') [x, y] = [a, b];
    else if (letter === 'H') { all.push([Math.min(x, a), y, Math.max(x, a), y]); x = a; }
    else { all.push([x, Math.min(y, a), x, Math.max(y, a)]); y = a; }
  }
  return all;
}

/** No wire runs through a part or a written name, and every end is at its own pin. */
function checkWires(plan) {
  const names = plan.tags.map(t => {
    const long = 10 + t.text.length * 6.2;
    return { id: t.text, x: t.side ? t.x : t.x - long, y: t.y - 6, w: long, h: 12 };
  });
  for (const wire of plan.wires) {
    for (const [x1, y1, x2, y2] of pieces(wire.d)) {
      for (const box of [...plan.boxes, ...names]) {
        const inside = x2 > box.x + 0.5 && x1 < box.x + box.w - 0.5 && y2 > box.y && y1 < box.y + box.h;
        assert.ok(!inside, `${wire.net} runs over ${box.id}`);
      }
      assert.ok(x1 >= 0 && x2 <= plan.width && y1 >= 0 && y2 <= plan.height, `${wire.net} leaves the drawing`);
    }
    const ends = plan.boxes.flatMap(box => box.pins.filter(pin => pin.net === wire.net));
    for (const pin of ends) assert.ok(wire.d.includes(`M${pin.x} ${pin.y}H`), `${wire.net} misses ${pin.name}`);
  }
}

test('in the LED project the wire reaches GPIO2 at its pin and crosses no name', () => {
  const part = (id, kind, pins, status = 'simulated') => ({ id, kind, status, pins });
  const plan = layout({ parts: [
    part('V1', 'source', [['1', '1', '3V3'], ['2', '2', 'GND']]),
    part('U1', 'mcu', [['IOVDD', 'IOVDD', '3V3'], ['VREGIN', 'VREGIN', '3V3'], ['GND', 'GND', 'GND'], ['GPIO0', 'GPIO0', 'SERIAL_TX'], ['GPIO2', 'GPIO2', 'BUTTON']], 'chip'),
    part('U2', 'mcu', [['VDD', 'VDD', '3V3'], ['GND', 'GND', 'GND'], ['IO1', 'IO1', 'SERIAL_TX']], 'chip'),
    part('R1', 'resistor', [['1', '', '3V3'], ['2', '', 'BUTTON']]), part('R2', 'resistor', [['1', '', '3V3'], ['2', '', 'LED']]),
    part('D1', 'led', [['A', 'A', 'LED'], ['K', 'K', 'BUTTON']]), part('SW1', 'button', [['1', '1', 'BUTTON'], ['2', '2', 'GND']]),
  ] });
  assert.deepEqual(plan.wires.map(w => w.net).sort(), ['BUTTON', 'LED', 'SERIAL_TX']);
  checkWires(plan);
});

test('every part of the demo board is placed once, inside the drawing, with its wires', () => {
  const describe = createDemoEngine().open();
  const plan = layout(describe);
  assert.deepEqual(plan.boxes.map(b => b.id).sort(), describe.parts.map(p => p.id).sort());
  for (const box of plan.boxes) assert.ok(box.x >= 0 && box.x + box.w <= plan.width && box.y >= 0 && box.y + box.h <= plan.height, box.id);
  for (const a of plan.boxes) for (const b of plan.boxes) {
    if (a !== b && a.x === b.x) assert.ok(a.y + a.h <= b.y || b.y + b.h <= a.y, `${a.id} over ${b.id}`);
  }
  assert.deepEqual(plan.wires.map(w => w.net).sort(), ['BUTTON', 'LED', 'LED_A', 'SCL', 'SDA']);
  checkWires(plan);
  assert.ok(plan.tags.some(t => t.text === 'GND') && plan.tags.some(t => t.text === '+3V3'));
  assert.equal(railName('/GND'), 'GND');
  assert.equal(railName('LED'), null);
});

test('a project that needs a ROM says so without one', () => {
  assert.equal(missing(PROJECTS[0], null), null);
  assert.match(missing({ name: 'Blink', needsRom: true }, null), /boot ROM/);
  assert.equal(missing({ name: 'Blink', needsRom: true }, new Uint8Array(1)), null);
});

test('the page side numbers boards and drops late answers', () => {
  const sent = [], got = [];
  const worker = { postMessage: m => sent.push(m) };
  const engine = createEngine(worker, { snapshot: m => got.push(m), error: m => got.push(m) });
  engine.open({ id: 'a' });
  engine.command('SW1', 'press');
  engine.reset();
  engine.run();
  engine.pause();
  engine.snapshot();
  assert.deepEqual(sent.map(m => [m.type, m.session]), [['open', 1], ['command', 1], ['reset', 2], ['run', 2], ['pause', 2], ['snapshot', 2]]);
  assert.deepEqual(sent[1], { type: 'command', session: 1, part: 'SW1', do: 'press', value: undefined });
  worker.onmessage({ data: { type: 'snapshot', session: 1 } });
  worker.onmessage({ data: { type: 'nonsense', session: 2 } });
  worker.onmessage({ data: null });
  assert.equal(got.length, 0);
  engine.drop();
  assert.deepEqual(sent.at(-1), { type: 'pause', session: 2 });
  worker.onmessage({ data: { type: 'snapshot', session: 2 } });
  assert.equal(got.length, 0, 'a dropped board is not heard');
  engine.open({ id: 'b' });
  worker.onmessage({ data: { type: 'snapshot', session: 4 } });
  worker.onerror({ message: 'boom' });
  assert.deepEqual(got.map(m => m.type), ['snapshot', 'error']);
});

/** A host with a clock that moves only when told. */
function bench(makeEngine = createDemoEngine) {
  const posts = [];
  let time = 0, tick = null;
  const handle = createHost({ makeEngine, post: m => posts.push(m), now: () => time, every: fn => { tick = fn; return 1; }, cancel: () => { tick = null; } });
  return {
    posts, handle,
    pass(ms) { time += ms; tick?.(); },
    ticking: () => tick !== null,
    last: type => posts.filter(p => p.type === type).at(-1),
  };
}

test('open, run, press, pause, reset', async () => {
  const b = bench();
  await b.handle({ type: 'open', session: 1, project: { id: 'demo-board', files: [] } });
  const opened = b.last('opened');
  assert.equal(opened.demo, true);
  assert.equal(opened.screens[0].rgb.length, 128 * 64 * 3);
  assert.equal(opened.snapshot.t, 0);
  assert.equal(opened.pace.factor, null);
  assert.equal(b.ticking(), false);

  await b.handle({ type: 'run', session: 1 });
  for (let i = 0; i < 100; i++) b.pass(16);
  let now = b.last('snapshot');
  assert.ok(Math.abs(now.snapshot.t - 1.6) < 0.003, `t ${now.snapshot.t}`);
  assert.ok(Math.abs(now.pace.real - 1.6) < 1e-9);
  assert.ok(Math.abs(now.pace.factor - 1) < 0.01);

  await b.handle({ type: 'command', session: 1, part: 'SW1', do: 'press' });
  now = b.last('snapshot');
  assert.equal(now.snapshot.parts.SW1.closed, true);
  assert.ok(now.snapshot.parts.D1.amps > 0);
  assert.match(now.snapshot.serial[0].text, /button pressed/);
  assert.equal(now.snapshot.findings.length, 1);
  assert.equal(now.screens.length, 1);

  await b.handle({ type: 'snapshot', session: 1 });
  assert.equal(b.last('snapshot').screens.length, 0, 'an unchanged picture is not sent again');
  assert.deepEqual(b.last('snapshot').snapshot.serial, []);

  await b.handle({ type: 'pause', session: 1 });
  assert.equal(b.ticking(), false);
  assert.equal(b.last('state').running, false);

  await b.handle({ type: 'reset', session: 2 });
  assert.equal(b.last('opened').session, 2);
  assert.equal(b.last('opened').snapshot.t, 0);
  assert.equal(b.last('opened').snapshot.parts.SW1.closed, false);
});

test('a slow engine falls behind and the speed says so', async () => {
  let time = 0, tick, ran = 0;
  const posts = [];
  const slow = () => ({
    open: () => ({ parts: [] }),
    run: s => { ran += s; time += 10; },
    snapshot: () => ({ t: ran, parts: {} }),
  });
  const handle = createHost({ makeEngine: slow, post: m => posts.push(m), now: () => time, every: fn => { tick = fn; return 1; }, cancel: () => {} });
  await handle({ type: 'open', session: 1, project: {} });
  await handle({ type: 'run', session: 1 });
  time += 1000;
  tick();
  assert.equal(ran, (4 * SLICE_MS) / 1000, 'one tick stops at its budget');
  assert.ok(ran <= MAX_DEBT_MS / 1000);
  assert.ok(posts.at(-1).pace.factor < 0.01);
});

test('a broken project gives a message, a refused command leaves the board', async () => {
  const broken = bench(() => ({ open: () => { throw new Error('board.kicad_pcb is not text'); } }));
  await broken.handle({ type: 'open', session: 1, project: {} });
  assert.deepEqual(broken.last('error'), { type: 'error', session: 1, fatal: true, message: 'board.kicad_pcb is not text' });
  await broken.handle({ type: 'run', session: 1 });
  assert.equal(broken.ticking(), false);

  const b = bench();
  await b.handle({ type: 'open', session: 1, project: {} });
  await b.handle({ type: 'command', session: 1, part: 'D1', do: 'press' });
  assert.equal(b.last('error').fatal, false);
  await b.handle({ type: 'run', session: 1 });
  assert.equal(b.ticking(), true);
});

test('an engine that fails while running is stopped', async () => {
  const b = bench(() => ({ open: () => ({ parts: [] }), run: () => { throw new Error('panic'); }, snapshot: () => ({ t: 0, parts: {} }) }));
  await b.handle({ type: 'open', session: 1, project: {} });
  await b.handle({ type: 'run', session: 1 });
  b.pass(16);
  assert.equal(b.ticking(), false);
  assert.equal(b.last('error').fatal, true);
  assert.equal(b.last('state').running, false);
});

test('messages wait while a board is still being opened', async () => {
  const b = bench(() => {
    const engine = createDemoEngine();
    return { ...engine, open: async () => engine.open() };
  });
  b.handle({ type: 'open', session: 1, project: {} });
  await b.handle({ type: 'run', session: 1 });
  assert.deepEqual(b.posts.map(p => p.type), ['opened', 'state']);
});

test('colour codes of terminals are left out of serial text', () => {
  assert.equal(plainText('\x1b[0;32mI (21) boot: ok\x1b[0m\r\n[0;32m]'), 'I (21) boot: ok\r\n[0;32m]');
});

test('a serial text that only repeats another one is recognised', () => {
  assert.deepEqual(echoes(['hello', 'hel', 'help', '', '']), [false, true, false, false, false]);
  assert.deepEqual(echoes(['hel', 'hello']), [false, true]);
});

test('the USB port of a chip shows only what the wires have not said', () => {
  const view = createView();
  const say = (t, part, text) => applySnapshot(view, { t, serial: text ? [{ part, port: 'console', text }] : [] });
  const show = () => Object.fromEntries(serialShown(view, new Set(['U1 console'])));
  say(0, 'U1', 'boot\r\n');
  assert.equal(show()['U1 console'], 'boot\r\n', 'alone, it is shown as it comes');
  // The wire is slower: what is new on USB waits for it.
  say(1, 'monitor', 'boot\r\nHel');
  say(1, 'U1', 'Hello\r\nRestarting\r\n');
  assert.equal(show()['U1 console'], null);
  say(1.01, 'monitor', 'lo\r\nResta');
  say(1.1, 'monitor', 'rting\r\n');
  say(1.6, 'U1', 'from USB\nmo');
  say(2);
  assert.deepEqual(show(), { 'monitor console': 'boot\r\nHello\r\nRestarting\r\n', 'U1 console': 'from USB\nmo' });
});

test('findings that differ only in the part have one cause', () => {
  const low = part => ({ severity: 'error', code: 'supply-low', detail: `VCC only reaches 3.299357 V, ${part} needs 3.700000 V; WS2812B datasheet` });
  const parts = { 'LED1.D1': {}, 'LED1.D2': {}, U3: {} };
  const [one, two] = ['LED1.D1', 'LED1.D2'].map(part => cause(low(part), parts));
  assert.equal(one.key, two.key);
  assert.deepEqual([one.named, two.named], [['LED1.D1'], ['LED1.D2']]);
  assert.notEqual(cause({ ...low('U3'), detail: 'VCC only reaches 3.1 V, U3 needs 3.7 V' }, parts).key, one.key);
  assert.notEqual(cause({ ...low('LED1.D1'), code: 'other' }, parts).key, one.key);
  assert.match(findingText(low('U3')).text, /3\.299 V, U3 needs 3\.700 V/);
});

test('buzzers and speakers become tones, only while they sound', () => {
  const [buzzer, speaker, off] = tones({ BZ1: { kind: 'buzzer', hz: 2000 }, LS1: { kind: 'speaker', hz: 440, db: 84 }, BZ2: { kind: 'buzzer', hz: 0 }, D1: { kind: 'led' } });
  assert.equal(buzzer.hz, 2000);
  assert.ok(speaker.gain > 0.03 && speaker.gain < 0.05, `${speaker.gain}`);
  assert.equal(off.gain, 0);

  const log = [];
  const node = more => ({ connect() {}, ...more });
  const sound = createSound(() => ({
    currentTime: 0, destination: {}, state: 'running',
    createOscillator: () => node({ frequency: { setValueAtTime: hz => log.push(`pitch ${hz}`) }, start: () => log.push('start'), stop: () => log.push('stop') }),
    createGain: () => node({ gain: { setTargetAtTime: gain => log.push(`gain ${gain}`) } }),
  }));
  const parts = hz => ({ BZ1: { kind: 'buzzer', hz } });
  sound.update(parts(2000));
  assert.deepEqual(log, [], 'nothing before the first click');
  sound.allow();
  sound.update(parts(0));
  assert.deepEqual(log, []);
  sound.update(parts(2000));
  sound.update(parts(0));
  assert.deepEqual(log.splice(0), ['start', 'pitch 2000', 'gain 0.05', 'gain 0']);
  sound.mute(true);
  assert.deepEqual(log.splice(0), ['gain 0']);
  sound.update(parts(500));
  assert.deepEqual(log, []);
  sound.mute(false);
  sound.update(parts(500));
  sound.quiet();
  sound.clear();
  assert.deepEqual(log, ['pitch 500', 'gain 0.05', 'gain 0', 'stop']);
});

test('lamps that take turns are seen together, and a dark one goes dark', () => {
  const view = createView();
  let t = 0;
  // Pictures of 4 ms, digits of 3 ms: `share` of each picture belongs to the first digit.
  const picture = share => applySnapshot(view, { t: (t += 0.004), parts: { a: { kind: 'led', amps: 0.004 * share }, b: { kind: 'led', amps: 0.004 * (1 - share) }, k: { kind: 'pot', at: share } } });
  for (let i = 0; i < 90; i++) picture([0.75, 0.25, 0.5][i % 3]);
  for (const id of ['a', 'b']) assert.ok(Math.abs(view.parts[id].amps - 0.002) < 0.0003, `${id} ${view.parts[id].amps}`);
  assert.equal(view.parts.k.at, 0.5);
  for (let i = 0; i < 25; i++) picture(0);
  assert.ok(view.parts.a.amps < 5e-5);
  // After a reset the clock starts again, and nothing of before is left.
  applySnapshot(view, { t: 0, parts: { a: { kind: 'led', amps: 0 } } });
  assert.equal(view.parts.a.amps, 0);
});

/** An audio context that notes what is played and when. */
function ears() {
  const log = { started: [], stopped: [], gain: [] };
  const context = {
    currentTime: 0, destination: {}, state: 'running', log,
    createOscillator: () => ({ connect() {}, start() {}, stop() {}, frequency: { setValueAtTime() {} } }),
    createGain: () => ({ connect() {}, gain: {
      value: 1,
      setTargetAtTime: gain => log.gain.push(['tone', gain]),
      setValueAtTime: (value, at) => log.gain.push(['set', value, at]),
      linearRampToValueAtTime: (value, at) => log.gain.push(['ramp', value, at]),
      cancelScheduledValues: at => log.gain.push(['cancel', at]),
    } }),
    createBuffer: (channels, length, rate) => {
      const data = new Float32Array(length);
      return { length, rate, getChannelData: () => data };
    },
    createBufferSource: () => {
      const source = { connect() {}, start: at => log.started.push({ at, buffer: source.buffer }), stop: at => log.stopped.push(at) };
      return source;
    },
  };
  return context;
}

const speaker = { LS1: { kind: 'speaker', hz: 440, db: 90 } };
const piece = (length = 768, value = 1) => ({ LS1: { rate: 48000, samples: new Float32Array(length).fill(value) } });

test('samples of a speaker are played one behind the other, without holes', () => {
  const context = ears(), sound = createSound(() => context);
  sound.allow();
  for (let i = 0; i < 20; i++) {
    context.currentTime = i * 0.016;
    sound.update(speaker, piece(), 1);
  }
  const { started, gain } = context.log;
  assert.equal(started.length, 20);
  assert.equal(started[0].at, 0.1);
  for (let i = 1; i < 20; i++) assert.ok(Math.abs(started[i].at - started[i - 1].at - 0.016) < 1e-9);
  // Only the very first piece fades in; the fade out at the end is taken back each time.
  assert.equal(started[0].buffer.getChannelData(0)[0], 0);
  assert.ok(Math.abs(started[1].buffer.getChannelData(0)[0] - 0.073) < 1e-6);
  assert.equal(gain.filter(([what]) => what === 'cancel').length, 19);
  assert.equal(gain.at(-1)[1], 0);
  assert.ok(!gain.some(([what]) => what === 'tone'), 'no tone beside the samples');
  // Too loud is cut off.
  sound.update(speaker, piece(768, 100), 1);
  assert.equal(Math.max(...started.at(-1).buffer.getChannelData(0)), 0.5);
});

test('pause, mute and another board end the samples at once', () => {
  for (const end of [sound => sound.quiet(), sound => sound.mute(true), sound => sound.clear()]) {
    const context = ears(), sound = createSound(() => context);
    sound.allow();
    sound.update(speaker, piece(), 1);
    sound.update(speaker, piece(), 1);
    context.currentTime = 0.11;
    end(sound);
    assert.equal(context.log.stopped.length, 2);
    for (const at of context.log.stopped) assert.ok(at < 0.12);
  }
});

test('a board too slow for samples is heard as a tone, and the two do not take turns', () => {
  const context = ears(), sound = createSound(() => context);
  const { started } = context.log;
  sound.allow();
  const step = (time, factor) => { context.currentTime = time; sound.update(speaker, piece(), factor); };
  step(0, 0.5);
  assert.equal(started.length, 0);
  step(0.1, 0.99);
  assert.equal(started.length, 1);
  step(0.2, 0.93);
  assert.equal(started.length, 2);
  step(0.3, 0.8);
  assert.equal(started.length, 2);
  for (let t = 0.4; t < 3.3; t += 0.1) step(t, 1);
  assert.equal(started.length, 2, 'not back before three good seconds');
  step(3.5, 1);
  assert.equal(started.length, 3);
  // Two holes close together send it back to the tone as well.
  step(4, 1);
  step(4.5, 1);
  const before = started.length;
  step(4.51, 1);
  assert.equal(started.length, before);
});

test('when too much waits, pieces are left out until the delay is short again', () => {
  const context = ears(), sound = createSound(() => context);
  sound.allow();
  for (let i = 0; i < 40; i++) sound.update(speaker, piece(), 1);
  const { started } = context.log;
  assert.ok(started.at(-1).at < 0.32 && started.length < 20, `${started.length}`);
  const count = started.length, end = started.at(-1).at + 0.016;
  context.currentTime = end - 0.2;
  sound.update(speaker, piece(), 1);
  assert.equal(started.length, count, 'still more than a tenth of a second ahead');
  context.currentTime = end - 0.09;
  sound.update(speaker, piece(), 1);
  assert.equal(started.length, count + 1);
  assert.ok(Math.abs(started.at(-1).at - end) < 1e-9, 'behind what waits, without a pause');
  assert.equal(started.at(-1).buffer.getChannelData(0)[0], 0);
});
