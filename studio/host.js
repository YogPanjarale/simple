// The worker's side of the border: keeps one board, lets its time follow the
// real clock and answers the page. No browser objects, so Node can test it.

/** Board time per step. A pressed button waits for one tick at most. */
export const SLICE_MS = 2;
/** A slow engine falls behind instead of queueing work without end. */
export const MAX_DEBT_MS = 60;
/** Longest stretch of one tick, so that messages from the page get through. */
export const BUDGET_MS = 40;
export const TICK_MS = 16;
/** The speed shown is that of about the last second or two. */
const WINDOW_MS = 2000;

/**
 * `makeEngine()` gives a fresh board engine (see README.md, "The engine").
 * `post(message, transfer)` answers the page. `now()` is in milliseconds,
 * `every(fn, ms)` and `cancel(id)` are setInterval and clearInterval.
 */
export function createHost({ makeEngine, post, now, every, cancel }) {
  let engine = null, project = null, session = 0;
  let timer = null, last = 0, debt = 0;
  let realMs = 0, windowRealMs = 0, windowSimMs = 0;
  const versions = new Map();
  let queue = Promise.resolve();

  const send = (type, more, transfer) => post({ type, session, ...more }, transfer || []);
  const fail = (error, fatal) => {
    if (fatal) { halt(); engine = null; }
    send('error', { fatal, message: String(error?.message ?? error) });
    if (fatal) send('state', { running: false });
  };

  function halt() {
    if (timer !== null) cancel(timer);
    timer = null;
  }

  /** Snapshot, the pictures that changed, what the speakers played, and the measured speed. */
  function look() {
    const snapshot = engine.snapshot();
    const screens = [], sounds = {}, transfer = [];
    for (const [part, state] of Object.entries(snapshot.parts ?? {})) {
      if (state.kind === 'speaker') {
        const sound = engine.sound?.(part);
        if (sound) {
          sounds[part] = sound;
          transfer.push(sound.samples.buffer);
        }
      }
      // A display, or anything else that has a picture and counts its changes.
      if (state.version === undefined || versions.get(part) === state.version) continue;
      const screen = engine.screen(part);
      if (!screen) continue;
      versions.set(part, state.version);
      screens.push({ part, ...screen });
      transfer.push(screen.rgb.buffer);
    }
    const pace = { real: realMs / 1000, factor: windowRealMs > 0 ? windowSimMs / windowRealMs : null };
    return [{ snapshot, screens, sounds, pace, running: timer !== null }, transfer];
  }

  function tick() {
    const start = now();
    const passed = start - last;
    last = start;
    realMs += passed;
    windowRealMs += passed;
    debt = Math.min(debt + passed, MAX_DEBT_MS);
    try {
      while (debt >= SLICE_MS && now() - start < BUDGET_MS) {
        engine.run(SLICE_MS / 1000);
        debt -= SLICE_MS;
        windowSimMs += SLICE_MS;
      }
      send('snapshot', ...look());
    } catch (error) {
      fail(error, true);
    }
    if (windowRealMs > WINDOW_MS) { windowRealMs /= 2; windowSimMs /= 2; }
  }

  async function open() {
    halt();
    engine = null;
    versions.clear();
    realMs = windowRealMs = windowSimMs = 0;
    try {
      const fresh = makeEngine();
      const describe = await fresh.open(project);
      engine = fresh;
      const [first, transfer] = look();
      send('opened', { demo: fresh.demo === true, describe, ...first }, transfer);
    } catch (error) {
      fail(error, true);
    }
  }

  async function handle(message) {
    if (message.type === 'open' || message.type === 'reset') {
      session = message.session;
      if (message.type === 'open') project = message.project;
      if (project) await open();
      return;
    }
    if (!engine || message.session !== session) return;
    try {
      switch (message.type) {
        case 'run':
          if (timer !== null) return;
          last = now();
          debt = 0;
          timer = every(tick, TICK_MS);
          send('state', { running: true });
          break;
        case 'pause':
          if (timer === null) return;
          halt();
          send('state', { running: false });
          break;
        case 'command':
          engine.command({ part: message.part, do: message.do, value: message.value, text: message.do === 'send' ? message.value : undefined });
          send('snapshot', ...look());
          break;
        case 'measure': {
          // A question that makes no sense is no reason to stop.
          let answer = null, problem;
          try { answer = engine.command(message.command); } catch (error) { problem = String(error.message ?? error); }
          send('measured', { id: message.id, answer, problem });
          break;
        }
        case 'update': {
          // A file that does not fit is no reason to stop: the old program runs on.
          let answer = null, problem;
          try { answer = engine.update(message.part, message.files); } catch (error) { problem = String(error.message ?? error); }
          if (answer?.ok) send('snapshot', ...look());
          send('measured', { id: message.id, answer, problem });
          break;
        }
        case 'snapshot':
          send('snapshot', ...look());
          break;
        default:
          fail(`unknown message ${message.type}`, false);
      }
    } catch (error) {
      // A refused command leaves the board as it was.
      fail(error, message.type !== 'command');
    }
  }

  /** One message after the other, also while a board is still being opened. */
  return message => (queue = queue.then(() => handle(message)));
}
