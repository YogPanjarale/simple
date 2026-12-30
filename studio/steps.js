// A test script (test.json) in plain words. The engine plays it; here it is only read.

const list = value => (Array.isArray(value) ? value : [value]).join(', ');
// Two numbers are a range; texts, as the lines of a display, are each said.
const range = want => {
  if (!Array.isArray(want)) return `${want}`;
  if (want.some(one => typeof one === 'string')) return want.map(one => short(String(one))).join(', ');
  return `${want[0] ?? ''} to ${want[1] ?? ''}`;
};
const pairs = (object, words) => Object.entries(object ?? {}).map(([name, want]) => words(name, want));
const short = text => JSON.stringify(text.length > 40 ? `${text.slice(0, 40)}...` : text);

const EXPECT = {
  serial: want => pairs(want, (part, text) => `${part} sends ${short(String(text))}`),
  volts: want => pairs(want, (net, volts) => `${net} is at ${range(volts)} V`),
  screen: want => pairs(want, (part, { lit }) => `${part} shows a picture, ${range([].concat(lit ?? []).map(share => +(share * 100).toFixed(1)))} % lit`),
  state: want => pairs(want, (part, state) => pairs(state, (name, value) => `${part} ${name} is ${typeof value === 'object' ? range(value) : value}`)).flat(),
  findings: want => [want === 'none' ? 'nothing is found wrong' : `the checks report ${list(want)}`],
};

function command({ part, do: action, value, ...more }) {
  const extra = value ?? Object.values(more)[0];
  return [part, action, extra === undefined ? '' : extra].filter(word => word !== '' && word !== undefined).join(' ');
}

/** One step, for example `{"tap": "SW2"}`, as words. */
export function stepText(step) {
  const [what, value] = Object.entries(step ?? {})[0] ?? [];
  switch (what) {
    case 'wait': return `Wait ${value}`;
    case 'press': return `Press ${list(value)}`;
    case 'release': return `Release ${list(value)}`;
    case 'tap': return `Press ${list(value)} for a moment`;
    case 'send': return `Send ${pairs(value, (part, text) => `${short(String(text))} to ${part}`).join(', ')}`;
    case 'set': return `Set ${pairs(value, (part, values) => pairs(values, (name, to) => `${part} ${name} to ${to}`)).flat().join(', ')}`;
    case 'do': return `Do: ${[].concat(value).map(command).join('; ')}`;
    case 'fault': return `Break something: ${[].concat(value).map(command).join('; ')}`;
    case 'expect': {
      const parts = Object.entries(value).filter(([key]) => EXPECT[key]).flatMap(([key, want]) => EXPECT[key](want));
      return `Check${value.within ? ` within ${value.within}` : ''}: ${parts.join('; ')}`;
    }
    default: return String(what ?? 'Nothing');
  }
}

/** What to show for each step: `ok`, `failed`, `now` or `` for not yet. `play` comes with a snapshot. */
export function stepStates(script, play) {
  return script.steps.map((step, index) => {
    const done = play?.steps[index];
    if (done) return { mark: done.ok ? 'ok' : 'failed', why: done.why.join('; '), t: done.t };
    return { mark: play && !play.finished && !play.error && index === play.steps.length ? 'now' : '', why: '' };
  });
}

/**
 * What the script leaves unchecked, from `coverage` of a finished play: a line to show folded and
 * the lists behind it. Null before the end, or for a board without a part that does anything.
 */
export function coverageText(coverage) {
  if (!coverage) return null;
  const { checked, volts, used, never, no_behaviour: silent } = coverage;
  // R2 before R10.
  const sorted = ids => [...ids].sort((a, b) => a.localeCompare(b, 'en', { numeric: true }));
  const through = sorted(Object.entries(volts).map(([part, nets]) => `${part} (${nets.join(', ')})`));
  const parts = checked.length + through.length + used.length + never.length;
  if (!parts) return null;
  const unnamed = parts - checked.length;
  const lines = [
    ['Never looked at', never],
    ['Operated, but nothing is expected of them', used],
    ['Seen only through the voltage of a net', through],
    ['Not counted, nothing to expect of them', silent],
  ];
  return {
    summary: unnamed ? `Left unchecked: ${unnamed} of ${parts} parts are named by no expectation` : 'An expectation names every part',
    lines: lines.filter(([, ids]) => ids.length).map(([words, ids]) => `${words}: ${sorted(ids).join(', ')}`),
  };
}

/** One line about the whole. */
export function playText(play) {
  if (!play) return '';
  if (play.error) return `Stopped: ${play.error}`;
  if (!play.finished) return 'Playing...';
  return play.passed ? 'Everything as the script expects.' : 'Not as the script expects.';
}
