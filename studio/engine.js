// The page's side of the border to the board engine. See README.md.

export const TO_ENGINE = ['open', 'run', 'pause', 'reset', 'command', 'snapshot'];
export const FROM_ENGINE = ['opened', 'snapshot', 'state', 'error'];

/**
 * `worker` is anything with `postMessage` and `onmessage`.
 * `on` holds one function per type of answer: opened, snapshot, state, error.
 */
export function createEngine(worker, on) {
  // Counts boards. Answers about an earlier board are dropped, so late serial
  // text or findings never show up under the next project.
  let session = 0;
  const post = (type, more) => worker.postMessage({ type, session, ...more });

  worker.onmessage = ({ data }) => {
    if (!data || !FROM_ENGINE.includes(data.type) || data.session !== session) return;
    on[data.type]?.(data);
  };
  worker.onerror = event => on.error?.({ type: 'error', session, fatal: true, message: event.message || 'the engine could not be started' });

  return {
    open(project) { session += 1; post('open', { project }); },
    reset() { session += 1; post('reset'); },
    /** Forget the board on screen: stop it and ignore what it still sends. */
    drop() { post('pause'); session += 1; },
    run() { post('run'); },
    pause() { post('pause'); },
    command(part, action, value) { post('command', { part, do: action, value }); },
    snapshot() { post('snapshot'); },
  };
}
