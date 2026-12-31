// Keys for the parts of a project, as in a video game. They are in its file keys.json: a list of
// { "keys": ["ArrowUp", "W"], "part": "SW4", "do": "press", "label": "up" }.
import { handling } from '../pcb.js';

export const FILE = 'keys.json';
const isFile = ({ name }) => name.split('/').pop() === FILE;

/** What ends an action when the key goes up. */
const ENDS = { press: 'release', touch: 'release' };
/** Actions that go on while the key stays down. */
const repeats = one => one.do === 'turn';

const NAMES = { ' ': 'Space', ArrowUp: '↑', ArrowDown: '↓', ArrowLeft: '←', ArrowRight: '→', Escape: 'Esc' };
export const keyName = key => NAMES[key] ?? (key.length === 1 ? key.toUpperCase() : key);
const same = key => key.toLowerCase();

/** The keys of a project, and what is wrong with its file. */
export function readKeys(files) {
  const file = files.find(isFile);
  if (!file) return { list: [], problem: '' };
  try {
    const list = JSON.parse(new TextDecoder().decode(file.bytes));
    const fine = one => Array.isArray(one?.keys) && one.keys.every(key => typeof key === 'string' && key) && typeof one.part === 'string' && typeof one.do === 'string';
    if (!Array.isArray(list) || !list.every(fine)) throw new Error('each entry needs "keys", "part" and "do"');
    return { list, problem: '' };
  } catch (error) {
    return { list: [], problem: `${FILE}: ${error.message}` };
  }
}

export const withoutKeys = files => files.filter(file => !isFile(file));

/** The files with these keys. An empty list takes the file away. */
export function withKeys(files, list) {
  const kept = list.filter(({ keys }) => keys.length), lines = kept.map(one => `  ${JSON.stringify(one)}`).join(',\n');
  return kept.length ? [...withoutKeys(files), { name: FILE, bytes: new TextEncoder().encode(`[\n${lines}\n]\n`) }] : withoutKeys(files);
}

/** Everything a key can do on this board. `states` has the parts under the names that `act` takes. */
export function functionsOf(states) {
  return Object.entries(states).flatMap(([part, state]) => {
    const how = handling(state?.kind);
    if (how === 'hold') return [{ part, do: 'press', label: part }];
    if (how === 'flip') return [{ part, do: 'toggle', label: part }];
    if (how === 'turn') return [-0.05, 0.05].map(step => ({ part, do: 'turn', step, label: `${part} ${step > 0 ? 'up' : 'down'}` }));
    if (how === 'step') return [...[-1, 1].map(value => ({ part, do: 'turn', value, label: `${part} ${value > 0 ? 'right' : 'left'}` })), { part, do: 'press', label: `${part} press` }];
    if (state?.kind === 'touchpads') return (state.pads ?? []).map(value => ({ part, do: 'touch', value, label: value }));
    return [];
  });
}

const act = one => JSON.stringify([one.part, one.do, one.value ?? null, one.step ?? null]);

/** The functions with their keys: those of the project first, then the free ones. */
export function assigned(list, functions) {
  const own = new Set(list.map(act));
  return [...list, ...functions.filter(one => !own.has(act(one))).map(one => ({ keys: [], ...one }))];
}

/** Gives a key to one entry, and takes it from any other. */
export function give(list, at, key) {
  return list.map((one, i) => {
    const keys = one.keys.filter(other => same(other) !== same(key));
    return { ...one, keys: i === at ? [...keys, key] : keys };
  });
}

/** Presses and releases keys. `send(part, action, value)` operates the board; `state(part)` is what the part says now. */
export function createPlayer(send, state) {
  const down = new Map();
  const find = (list, key) => list.find(({ keys }) => keys.some(other => same(other) === same(key)));
  function begin(one) {
    if (one.do === 'toggle') return send(one.part, state(one.part)?.closed ? 'release' : 'press');
    const value = one.step === undefined ? one.value : Math.min(1, Math.max(0, (state(one.part)?.at ?? 0) + one.step));
    send(one.part, one.do, value);
  }
  return {
    /** Whether the key means something here. */
    press(list, key, again = false) {
      const one = find(list, key);
      if (!one) return false;
      if (again) { if (repeats(one)) begin(one); return true; }
      if (down.has(same(key))) return true;
      // Two keys on one button: it stays down until both are up.
      const held = [...down.values()].some(other => act(other) === act(one));
      down.set(same(key), one);
      if (!held || !ENDS[one.do]) begin(one);
      return true;
    },
    release(key) {
      const one = down.get(same(key));
      if (!one) return;
      down.delete(same(key));
      if (ENDS[one.do] && ![...down.values()].some(other => act(other) === act(one))) send(one.part, ENDS[one.do], one.value);
    },
    stop() { for (const key of [...down.keys()]) this.release(key); },
    held: () => new Set(down.values()),
  };
}

/** What stands in the corner: entries that belong together share a line, as the four of a pad. */
export function legend(list) {
  const lines = new Map();
  for (const one of list.filter(({ keys }) => keys.length)) {
    const name = one.group ?? one.label ?? one.part;
    lines.set(name, [...(lines.get(name) ?? []), one]);
  }
  return [...lines].map(([name, ones]) => {
    const rows = ones[0].keys.map((_, i) => ones.map(({ keys }) => keys[i]).filter(Boolean));
    // 1, 2, 3 ... 7 is a range.
    const range = row => row.length > 3 && row.every((key, i) => /^\d$/.test(key) && Number(key) === Number(row[0]) + i);
    return { name, keys: rows.map(row => (range(row) ? [row[0], '-', row.at(-1)] : row).map(key => (key === '-' ? key : keyName(key)))), ones };
  });
}
