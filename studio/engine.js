// The page's side of the border to the board engine. See README.md.

export const TO_ENGINE = ['open', 'run', 'pause', 'reset', 'command', 'snapshot', 'measure', 'update'];
export const FROM_ENGINE = ['opened', 'snapshot', 'state', 'error', 'measured'];

/**
 * `worker` is anything with `postMessage` and `onmessage`.
 * `on` holds one function per type of answer: opened, snapshot, state, error.
 */
export function createEngine(worker, on) {
  // Counts boards. Answers about an earlier board are dropped, so late serial
  // text or findings never show up under the next project.
  let session = 0, asked = 0;
  /** Questions of the measuring tools that wait for an answer, by number. */
  const waiting = new Map();
  const post = (type, more) => worker.postMessage({ type, session, ...more });

  worker.onmessage = ({ data }) => {
    if (!data || !FROM_ENGINE.includes(data.type) || data.session !== session) return;
    if (data.type === 'measured') {
      const { done, fail } = waiting.get(data.id) ?? {};
      waiting.delete(data.id);
      return data.problem ? fail?.(new Error(data.problem)) : done?.(data.answer);
    }
    on[data.type]?.(data);
  };
  worker.onerror = event => on.error?.({ type: 'error', session, fatal: true, message: event.message || 'the engine could not be started' });

  return {
    open(project) { session += 1; waiting.clear(); post('open', { project }); },
    reset() { session += 1; waiting.clear(); post('reset'); },
    /** Forget the board on screen: stop it and ignore what it still sends. */
    drop() { post('pause'); session += 1; },
    run() { post('run'); },
    pause() { post('pause'); },
    command(part, action, value) { post('command', { part, do: action, value }); },
    snapshot() { post('snapshot'); },
    /** Another program for a controller; answers as `update_firmware` of the board engine. */
    update(part, files) {
      asked += 1;
      const id = asked;
      return new Promise((done, fail) => {
        waiting.set(id, { done, fail });
        post('update', { id, part, files });
      });
    },
    /** A question of the measuring tools. The answer never comes if another board is opened first. */
    measure(command) {
      asked += 1;
      const id = asked;
      return new Promise((done, fail) => {
        waiting.set(id, { done, fail });
        post('measure', { id, command });
      });
    },
  };
}
