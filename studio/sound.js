// Buzzers and speakers in the ears: one tone for each, with the pitch and the
// strength that the board has worked out. The pitch is that of the simulated
// time, so it is right on a slow board too; only the tones last longer there.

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

/** `makeContext()` gives an AudioContext; browsers allow that only after a click. */
export function createSound(makeContext) {
  let context = null, muted = false;
  const voices = new Map();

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
      if (muted) this.quiet();
    },
    update(parts) {
      if (!context || muted) return;
      for (const { id, hz, gain, wave } of tones(parts)) {
        let voice = voices.get(id);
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
    /** The board stands still. */
    quiet() {
      for (const voice of voices.values()) set(voice, 0, 0);
    },
    /** Another board comes. */
    clear() {
      for (const { oscillator } of voices.values()) oscillator.stop();
      voices.clear();
    },
  };
}
