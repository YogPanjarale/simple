import test from 'node:test';
import assert from 'node:assert/strict';
import { createPieces, createSound } from '../sound.js';

const rate = 48000;
const tone = (seconds, level = 0.3) => Float32Array.from({ length: Math.round(seconds * rate) }, (_, i) => level * Math.cos((2 * Math.PI * 440 * i) / rate));
const silence = seconds => new Float32Array(Math.round(seconds * rate));

test('A piece goes from the first sound to the silence after it, without a hole', () => {
  const pieces = createPieces();
  assert.equal(pieces.add({ rate, samples: silence(1) }), null);
  assert.equal(pieces.add({ rate, samples: tone(0.1) }), null);
  assert.equal(pieces.add({ rate, samples: tone(0.1) }), null);
  assert.equal(pieces.add({ rate, samples: silence(0.1) }), null);
  const piece = pieces.add({ rate, samples: silence(0.1) });
  assert.equal(piece.length, 0.4 * rate);
  assert.deepEqual(piece.slice(0, 4800), tone(0.1));
  assert.deepEqual(piece.slice(4800, 9600), tone(0.1));
  assert.equal(pieces.end(), null);
});

test('Little of the silence before it is kept, and a long sound is cut', () => {
  const pieces = createPieces(), late = new Float32Array(rate);
  late.set(tone(0.5), rate / 2);
  assert.equal(pieces.add({ rate, samples: late }), null);
  assert.equal(pieces.end().length, 0.51 * rate);
  let piece = null, given = 0;
  while (!piece) { piece = pieces.add({ rate, samples: tone(0.5) }); given += 0.5; }
  assert.equal(given, 5);
  assert.equal(piece.length, 5 * rate);
});

function audio() {
  const started = [], tones = [];
  const gain = () => ({ value: 1, setValueAtTime() {}, setTargetAtTime(value) { this.value = value; }, linearRampToValueAtTime() {}, cancelScheduledValues() {} });
  const context = {
    state: 'running', currentTime: 0, destination: {},
    createGain: () => ({ gain: gain(), connect() {} }),
    createBuffer: (_, length) => { const data = new Float32Array(length); return { length, getChannelData: () => data }; },
    createBufferSource: () => ({ connect() {}, start(at) { started.push({ at, length: this.buffer.length }); }, stop() {} }),
    createOscillator: () => { tones.push(1); return { frequency: { setValueAtTime() {} }, connect() {}, start() {}, stop() {} }; },
  };
  return { context, started, tones };
}

test('A slow board is heard in whole pieces one after the other, never as a tone', () => {
  const { context, started, tones } = audio(), sound = createSound(() => context);
  const speaker = { J1: { kind: 'speaker', hz: 440, db: 80 } };
  sound.allow();
  sound.update(speaker, { J1: { rate, samples: tone(0.5) } }, 0.2);
  assert.equal(started.length, 0);
  sound.update(speaker, { J1: { rate, samples: silence(0.2) } }, 0.2);
  sound.update(speaker, { J1: { rate, samples: tone(0.5) } }, 0.2);
  // A pause plays what there is.
  sound.quiet();
  sound.quiet();
  assert.equal(started.length, 2);
  assert.ok(Math.abs(started[1].at - started[0].at - 0.7) < 1e-9, 'behind the first piece');
  assert.equal(tones.length, 0);
});

test('A board that keeps up is heard at once, a buzzer as a tone', () => {
  const { context, started, tones } = audio(), sound = createSound(() => context);
  sound.allow();
  sound.update({ J1: { kind: 'speaker', hz: 440, db: 80 } }, { J1: { rate, samples: tone(0.05) } }, 1);
  assert.equal(started.length, 1);
  sound.update({ BZ1: { kind: 'buzzer', hz: 2000 } }, {}, 0.2);
  assert.equal(tones.length, 1);
});
