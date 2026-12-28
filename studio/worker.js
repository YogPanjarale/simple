// Runs the real board in a worker, so simulation never blocks the page.
import { createHost } from './host.js';
import { createWasmEngine, loadModule } from './wasm-engine.js';

const module = loadModule();
const handle = createHost({
  makeEngine: () => createWasmEngine(module),
  post: (message, transfer) => postMessage(message, transfer),
  now: () => performance.now(),
  every: (fn, ms) => setInterval(fn, ms),
  cancel: id => clearInterval(id),
});

onmessage = ({ data }) => handle(data);
