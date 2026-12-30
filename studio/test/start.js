// An example on a running board, for the tests.
import fs from 'node:fs';

import { createWasmEngine } from '../wasm-engine.js';
import { PROJECTS } from '../projects.js';

export const module = await WebAssembly.compile(fs.readFileSync(new URL('../studio.wasm', import.meta.url)));

/** The example on a running board, with its parts under the names of the drawing. `change` may replace files. */
export async function start(id, change = files => files) {
  const engine = createWasmEngine(module);
  const { files } = PROJECTS.find(project => project.id === id);
  const given = files.map(name => ({ name, bytes: fs.readFileSync(new URL(`../${name}`, import.meta.url)) }));
  const describe = await engine.open({ id, files: change(given), rom: null }), { imported } = describe;
  const findings = [];
  let text = '', now = null;
  const run = seconds => {
    for (let t = 0; t < seconds; t += 0.05) engine.run(0.05);
    now = engine.snapshot();
    findings.push(...now.findings ?? []);
    text += (now.serial ?? []).filter(line => line.part === 'monitor').map(line => line.text).join('');
    return Object.fromEntries(Object.entries(imported.names).map(([mine, name]) => [mine, now.parts[name]]));
  };
  const act = (part, action, value) => engine.command({ part: imported.names[part], do: action, value });
  return { describe, run, act, ask: command => engine.command(command), findings, last: () => now, text: () => text };
}
