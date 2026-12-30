// What a report says about a circuit that ran: what was found, what was checked, and what was not.
// No browser objects. The page shows the blocks, pdf.js writes them.
import { amount } from './findings.js';
import { called, some } from './words.js';

const several = (names, most = 40) => (names.length > most ? `${names.slice(0, most).join(', ')} and ${names.length - most} more` : names.join(', '));
const sorted = names => [...names].sort((a, b) => a.localeCompare(b, 'en', { numeric: true }));

/** The limits of a part in words: "current at most 20 mA". */
export function limitText({ what, least, most, unit, reverse }, kindOf = '') {
  if (least !== undefined) return `supply ${amount(least, unit)} to ${amount(most, unit)}`;
  const kind = unit === 'A' ? 'current' : reverse ? 'reverse voltage' : 'voltage';
  return `${what.toLowerCase() === kindOf ? '' : `${what}: `}${kind} at most ${amount(most, unit)}`;
}

/**
 * `names` are the person's names by those of the engine; parts without one were added by SIMPLE.
 * `steps` are `{ text, mark, why }` of a run-through, or empty.
 */
export function report({ name, when, seconds, findings, describe, names, notes = [], changes = new Map(), steps = [], problem = '' }) {
  const blocks = [], put = (is, facts) => blocks.push({ is, ...facts });
  const parts = describe.parts.filter(part => names.has(part.id) && !names.get(part.id).startsWith('$')), nameOf = part => names.get(part.id);
  const errors = findings.filter(({ severity }) => severity === 'Error').length, warnings = findings.filter(({ severity }) => severity === 'Warning').length;
  const found = [errors && some(errors, 'error'), warnings && some(warnings, 'warning')].filter(Boolean).join(', ');
  const ran = `${Number(seconds.toPrecision(3))} s`;

  put('title', { text: name });
  put('say', { text: problem ? `Simulation aborted at t = ${ran}: ${problem}` : `Simulated ${ran}: ${found || 'no violations of the checked limits'}.` });
  put('soft', { text: `SIMPLE, ${when}. All times are simulated time.` });
  put('picture', {});

  if (findings.length) {
    put('head', { text: 'Violations' });
    for (const { severity, title, text, advice, parts: ids = [], t } of findings) {
      const others = ids.slice(1).map(id => names.get(id) ?? id);
      put('item', { mark: severity, title, text: [text, others.length ? `Also: ${several(others)}.` : '', t > 0 ? `First at t = ${Number(t.toPrecision(3))} s.` : ''].filter(Boolean).join(' '), advice });
    }
  }
  if (steps.length) {
    put('head', { text: 'Test script' });
    put('list', { items: steps.map(({ text, mark, why }) => `${text}: ${{ ok: 'passed', failed: 'failed' }[mark] ?? 'not reached'}${why ? ` (${why})` : ''}`) });
  }
  if (changes.size) {
    put('head', { text: 'Modified values' });
    put('list', { items: [...changes].map(([id, { was, value }]) => `${id}: ${value} instead of ${was}`) });
  }

  const watched = parts.filter(({ checks }) => checks?.length);
  put('head', { text: 'Checked limits' });
  if (watched.length) put('list', { items: sorted(watched.map(part => `${nameOf(part)}, ${called(part)}: ${[...new Set(part.checks.map(check => limitText(check, part.kind)))].join('; ')}`)) });
  else put('text', { text: 'No limits are defined for the parts of this circuit.' });

  put('head', { text: 'Not checked' });
  const missing = parts.filter(({ status }) => status === 'not simulated'), unwatched = parts.filter(({ status, checks }) => !checks?.length && ['simulated', 'chip', 'module'].includes(status));
  const rough = parts.filter(({ checks }) => checks?.some(({ source }) => /approximate|own choice|not checked/i.test(source)));
  const not = missing.map(part => `${nameOf(part)}, ${called(part)}: not simulated, pins open${part.why ? ` (${part.why.replace(/\.$/, '')})` : ''}.`);
  for (const words of describe.imported?.missing ?? []) if (!missing.some(part => words.startsWith(`${nameOf(part)} (`))) not.push(`${words.replace(/\.$/, '')}: unknown part, pins open.`);
  if (unwatched.length) not.push(`Simulated without current or voltage limits: ${several(sorted(unwatched.map(nameOf)))}.`);
  if (rough.length) not.push(`Approximate limits, not from a data sheet: ${several(sorted(rough.map(nameOf)))}.`);
  not.push(`Behaviour after t = ${ran}, and stimuli that were not applied.`);
  not.push('Component tolerances, assembly and EMI.');
  put('list', { items: not });

  if (notes.length) {
    put('head', { text: 'Assumptions' });
    put('list', { items: [...notes] });
  }
  put('soft', { text: 'Generated locally. Simulation does not replace measurement of the real board.' });
  return blocks;
}
