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
  const found = [errors && some(errors, 'error'), warnings && some(warnings, 'warning')].filter(Boolean).join(' and ');
  const ran = `${Number(seconds.toPrecision(3))} seconds`;

  put('title', { text: name });
  put('say', { text: problem ? `The simulation stopped after ${ran}: ${problem}` : found ? `It ran for ${ran}, with ${found}.` : `It ran for ${ran}, and nothing wrong was found in what was checked.` });
  put('soft', { text: `Simulated with SIMPLE, ${when}. The seconds are those of the circuit.` });
  put('picture', {});

  if (findings.length) {
    put('head', { text: 'Found' });
    for (const { severity, title, text, advice, parts: ids = [], t } of findings) {
      const others = ids.slice(1).map(id => names.get(id) ?? id);
      put('item', { mark: severity, title, text: [text, others.length ? `The same for ${several(others)}.` : '', t > 0 ? `First at ${Number(t.toPrecision(3))} s.` : ''].filter(Boolean).join(' '), advice });
    }
  }
  if (steps.length) {
    put('head', { text: 'Run-through' });
    put('list', { items: steps.map(({ text, mark, why }) => `${text}: ${{ ok: 'done', failed: 'failed' }[mark] ?? 'not reached'}${why ? ` (${why})` : ''}`) });
  }
  if (changes.size) {
    put('head', { text: 'Changed here' });
    put('list', { items: [...changes].map(([id, { was, value }]) => `${id}: ${value} instead of ${was}`) });
  }

  const watched = parts.filter(({ checks }) => checks?.length);
  put('head', { text: 'Checked' });
  if (watched.length) put('list', { items: sorted(watched.map(part => `${nameOf(part)}, ${called(part)}: ${[...new Set(part.checks.map(check => limitText(check, part.kind)))].join('; ')}`)) });
  else put('text', { text: 'No part of this circuit has limits that SIMPLE knows.' });

  put('head', { text: 'Not checked' });
  const missing = parts.filter(({ status }) => status === 'not simulated'), unwatched = parts.filter(({ status, checks }) => !checks?.length && ['simulated', 'chip', 'module'].includes(status));
  const rough = parts.filter(({ checks }) => checks?.some(({ source }) => /approximate|own choice|not checked/i.test(source)));
  const not = missing.map(part => `${nameOf(part)}, ${called(part)}: is not simulated and does nothing here${part.why ? ` (${part.why.replace(/\.$/, '')})` : ''}.`);
  for (const words of describe.imported?.missing ?? []) if (!missing.some(part => words.startsWith(`${nameOf(part)} (`))) not.push(`${words.replace(/\.$/, '')}: is not known and does nothing here.`);
  if (unwatched.length) not.push(`Simulated, but without limits of current or voltage: ${several(sorted(unwatched.map(nameOf)))}.`);
  if (rough.length) not.push(`The limits of these are approximate, not from a data sheet: ${several(sorted(rough.map(nameOf)))}.`);
  not.push(`What happens after ${ran}, and with other settings of buttons, knobs and sensors than those that were tried.`);
  not.push('Whether the real parts differ from their values, how the circuit is built, and radio interference.');
  put('list', { items: not });

  if (notes.length) {
    put('head', { text: 'Assumed' });
    put('list', { items: [...notes] });
  }
  put('soft', { text: 'Made on this computer; no file was sent anywhere. A simulation does not replace measuring the real board.' });
  return blocks;
}
