// Buzzers and speakers in the ears. A speaker plays the samples that the board
// has worked out, as long as the board keeps up with real time. A slower board
// would give them with holes in them, or lower and stretched; then they are
// collected, from the first sound to the next silence, and each piece is played
// at its true speed when it is complete. A buzzer is one tone with the pitch and
// the strength of the moment.

/** The tones of this moment: pitch in hertz, strength from 0 to 1, and the shape of the wave. */
export function tones(parts) {
  const found = [];
  for (const [id, { kind, hz, db }] of Object.entries(parts)) {
    if (kind !== 'buzzer' && kind !== 'speaker') continue;
    const heard = hz >= 20 && hz <= 20000;
    // A buzzer is as loud as it is; a speaker of 90 dB at one metre is about as loud.
    const gain = !heard ? 0 : kind === 'buzzer' ? 0.05 : Math.min(0.15, 0.08 * 10 ** (((db ?? 0) - 90) / 20));
    found.push({ id, hz: heard ? hz : 0, gain, wave: kind === 'buzzer' ? 'square' : 'triangle' });
  }
  return found;
}

// Full scale for one pascal at 1 m: a speaker is then about as loud as its tone.
const PER_PASCAL = 0.073, LOUDEST = 0.5;
// Seconds of sound waiting: at first, and at most. EDGE is the fade that takes
// the click out of a beginning or an end.
const LEAD = 0.1, MOST = 0.3, EDGE = 0.003;
// Samples from a board at this share of real time and above; the tone below
// BAD, or after GAPS holes within WITHIN seconds. After that the board has to
// keep up for HOLD seconds, so that the two do not take turns.
const GOOD = 0.97, BAD = 0.9, GAPS = 2, WITHIN = 6, HOLD = 3;

// A piece from a slow board: sound pressure (Pa) that counts as sound, seconds of
// silence that end it, its longest length, and what is kept from before it.
const HEARD = 0.002, REST = 0.15, LONGEST = 5, BEFORE = 0.01;

/** Collects the samples of a slow board: `add` answers a complete piece or null, `end` what there is. */
export function createPieces() {
  let parts = [], length = 0, still = 0, open = false;
  const end = () => {
    if (!open) return null;
    const whole = new Float32Array(length);
    let at = 0;
    for (const part of parts) { whole.set(part, at); at += part.length; }
    parts = [];
    length = still = 0;
    open = false;
    return whole;
  };
  return {
    end,
    add({ rate, samples }) {
      const heard = i => Math.abs(samples[i]) >= HEARD;
      if (!open) {
        let first = 0;
        while (first < samples.length && !heard(first)) first++;
        if (first === samples.length) return null;
        open = true;
        samples = samples.slice(Math.max(0, first - Math.round(BEFORE * rate)));
      }
      let quiet = 0;
      while (quiet < samples.length && !heard(samples.length - 1 - quiet)) quiet++;
      parts.push(samples);
      length += samples.length;
      still = quiet === samples.length ? still + quiet : quiet;
      return still >= REST * rate || length >= LONGEST * rate ? end() : null;
    },
  };
}

/** `makeContext()` gives an AudioContext; browsers allow that only after a click. */
export function createSound(makeContext) {
  let context = null, muted = false;
  const voices = new Map();
  /** For each speaker that plays samples: what is waiting to be heard. */
  const lines = new Map();
  /** For each speaker of a slow board: its piece in the making, and until when the last ones play. */
  const late = new Map();
  let real = false, fallen = false, goodSince = null, gaps = [];

  function judge(factor) {
    if (typeof factor !== 'number') return;
    const now = context.currentTime;
    gaps = gaps.filter(at => now - at < WITHIN);
    if (real) {
      if (factor >= BAD && gaps.length < GAPS) return;
      real = false;
      fallen = true;
      goodSince = null;
    } else if (factor < GOOD) {
      goodSince = null;
    } else {
      goodSince ??= now;
      if (fallen && now - goodSince < HOLD) return;
      real = true;
      gaps = [];
    }
  }

  /** Puts a piece of sound behind what is waiting. */
  function play(id, { rate, samples }) {
    if (!samples.length) return;
    const now = context.currentTime;
    let line = lines.get(id);
    if (!line) {
      // `next` is the number of the sample after the last one, at the rate of the board.
      line = { out: context.createGain(), sources: new Set(), next: 0, fade: 0, torn: false };
      line.out.connect(context.destination);
      lines.set(id, line);
    }
    const dry = line.next / rate < now + EDGE;
    if (dry) {
      if (line.next) gaps.push(now);
      line.next = Math.ceil((now + LEAD) * rate);
    } else if (line.next / rate > now + (line.torn ? LEAD : MOST)) {
      // More than can wait, for example because the audio clock was slow to
      // start: pieces are left out until the delay is short again. One skip,
      // not one after the other at the limit.
      line.torn = true;
      return;
    }
    const start = line.next / rate, length = samples.length / rate, edge = Math.min(EDGE, length);
    const rise = dry || line.torn ? edge * rate : 0;
    const buffer = context.createBuffer(1, samples.length, rate), data = buffer.getChannelData(0);
    for (let i = 0; i < samples.length; i++) {
      data[i] = Math.max(-LOUDEST, Math.min(LOUDEST, samples[i] * PER_PASCAL)) * (i < rise ? i / rise : 1);
    }
    // The end that waits always fades out. When more follows in time, that is taken back.
    if (rise) line.out.gain.setValueAtTime(1, start);
    else line.out.gain.cancelScheduledValues(line.fade + 1e-6);
    line.fade = start + length - edge;
    line.out.gain.setValueAtTime(1, line.fade);
    line.out.gain.linearRampToValueAtTime(0, start + length);
    line.torn = false;
    const source = context.createBufferSource();
    source.buffer = buffer;
    source.connect(line.out);
    source.onended = () => line.sources.delete(source);
    line.sources.add(source);
    source.start(start);
    line.next += samples.length;
  }

  /** Plays a complete piece behind the ones before it. */
  function playPiece(slot, rate, samples) {
    if (!samples?.length) return;
    const buffer = context.createBuffer(1, samples.length, rate), data = buffer.getChannelData(0);
    const edge = Math.min(EDGE * rate, samples.length / 2);
    for (let i = 0; i < samples.length; i++) {
      const fade = Math.min(1, i / edge, (samples.length - 1 - i) / edge);
      data[i] = Math.max(-LOUDEST, Math.min(LOUDEST, samples[i] * PER_PASCAL)) * fade;
    }
    const source = context.createBufferSource();
    source.buffer = buffer;
    source.connect(context.destination);
    source.onended = () => slot.sources.delete(source);
    slot.sources.add(source);
    const start = Math.max(context.currentTime + EDGE, slot.until);
    source.start(start);
    slot.until = start + samples.length / rate;
  }

  function collect(id, sound) {
    let slot = late.get(id);
    if (!slot) late.set(id, slot = { pieces: createPieces(), sources: new Set(), until: 0, rate: sound.rate });
    slot.rate = sound.rate;
    playPiece(slot, sound.rate, slot.pieces.add(sound));
  }

  /** Whether collected sound of this speaker is still to be heard. */
  const behind = id => (late.get(id)?.until ?? 0) > context.currentTime;

  function dropLate() {
    for (const { sources } of late.values()) for (const source of sources) source.stop();
    late.clear();
  }

  /** Ends the samples of one speaker now, also those still waiting. */
  function cut(id) {
    const line = lines.get(id);
    if (!line) return;
    const now = context.currentTime, { gain } = line.out;
    gain.cancelScheduledValues(now);
    gain.setValueAtTime(gain.value, now);
    gain.linearRampToValueAtTime(0, now + EDGE);
    for (const source of line.sources) source.stop(now + EDGE);
    lines.delete(id);
  }

  function silence() {
    for (const voice of voices.values()) set(voice, 0, 0);
    for (const id of lines.keys()) cut(id);
    gaps = [];
  }

  function set(voice, hz, gain) {
    // A hundredth of a second to rise and to fall: no click.
    if (hz) voice.oscillator.frequency.setValueAtTime(hz, context.currentTime);
    voice.volume.gain.setTargetAtTime(gain, context.currentTime, 0.004);
  }

  return {
    /** To be called while a click is handled. */
    allow() {
      context ??= makeContext();
      if (context.state === 'suspended') context.resume();
    },
    mute(now) {
      muted = now;
      if (muted) { silence(); dropLate(); }
    },
    /** `sounds` are the new samples of each speaker, `factor` the speed against real time. */
    update(parts, sounds = {}, factor) {
      if (!context || muted) return;
      judge(factor);
      for (const { id, hz, gain, wave } of tones(parts)) {
        let voice = voices.get(id);
        if (sounds[id] && context.state === 'running') {
          if (voice) set(voice, 0, 0);
          if (real && !behind(id)) {
            const slot = late.get(id);
            // What was collected so far comes first; the live sound follows it.
            if (slot) playPiece(slot, slot.rate, slot.pieces.end());
            if (!behind(id)) { play(id, sounds[id]); continue; }
          }
          cut(id);
          collect(id, sounds[id]);
          continue;
        }
        cut(id);
        // A speaker without new samples is not a tone: its samples come in pieces.
        if (wave !== 'square' && context.state === 'running') {
          if (voice) set(voice, 0, 0);
          continue;
        }
        if (!voice) {
          if (!gain) continue;
          voice = { oscillator: context.createOscillator(), volume: context.createGain() };
          voice.oscillator.type = wave;
          voice.volume.gain.value = 0;
          voice.oscillator.connect(voice.volume);
          voice.volume.connect(context.destination);
          voice.oscillator.start();
          voices.set(id, voice);
        }
        set(voice, hz, gain);
      }
    },
    /** The board stands still: what a slow one has said until now is still played. */
    quiet() {
      silence();
      for (const slot of late.values()) if (context && !muted) playPiece(slot, slot.rate, slot.pieces.end());
    },
    /** Another board comes. */
    clear() {
      for (const { oscillator } of voices.values()) oscillator.stop();
      voices.clear();
      for (const id of lines.keys()) cut(id);
      dropLate();
      real = fallen = false;
      goodSince = null;
      gaps = [];
    },
  };
}
