// The sentences of the page. No browser objects.
import { formatMilliamps } from '../view.js';

export const some = (count, one, many = `${one}s`) => `${count} ${count === 1 ? one : many}`;

/** How it is going, in one sentence. `now` is what the session knows. */
export function sentence({ problem, drawing, opening, open, running, t, errors, warnings }) {
  if (drawing) return 'Editing';
  if (problem) return problem;
  if (opening) return 'Loading';
  if (!open) return 'No project';
  const found = [errors && some(errors, 'error'), warnings && some(warnings, 'warning')].filter(Boolean).join(', ');
  if (!t && !running) return 'Ready';
  if (running) return `Running: ${found || 'no violations'}`;
  return `Paused: ${found || 'no violations'}`;
}

/** The sentence in pieces, each with the light before it: go, wait, bad, warn or none. */
export function lights(text, { errors, warnings, problem, drawing }) {
  const [, first, rest] = /^(Running|Paused): (.*)$/.exec(text) ?? [];
  if (!first) return [[text, problem && !drawing ? 'bad' : text === 'Ready' ? 'wait' : 'none']];
  return [[`${first}: `, first === 'Running' ? 'go' : 'wait'], [rest, errors ? 'bad' : warnings ? 'warn' : 'none']];
}

/** Why the other view may suit better, or an empty text. */
export function suggestion({ board, findings }) {
  if (findings > 3) return `${findings} violations. The Advanced view lists them beside the circuit.`;
  return board ? 'PCB loaded. The Advanced view lists its instances and values.' : '';
}

/** A part for the table: what it is, with its value. */
export function called({ kind, value }) {
  const words = [value, kind].filter(Boolean);
  if (kind === 'resistor' && /^[\d.]+$/.test(value)) return `resistor, ${value} ohm`;
  return kind && value && !value.toLowerCase().includes(kind) && /^[a-z]+$/i.test(value) ? `${value} ${kind}` : words[0] ?? '';
}

const number = (value, unit) => `${Number(value.toPrecision(3))} ${unit}`;

/** What a part is doing, in a few characters for the table. */
export function doing(state) {
  if (!state) return '';
  if (state.kind === 'led' && Number.isFinite(state.amps)) return formatMilliamps(Math.max(0, state.amps * 1000));
  if (state.kind === 'rgb' && Array.isArray(state.rgb)) return state.rgb.some(Boolean) ? 'lit' : 'dark';
  if (state.kind === 'button') return state.closed ? 'pressed' : 'not pressed';
  if (state.kind === 'switch') return state.closed ? 'closed' : 'open';
  if (Number.isFinite(state.angle)) return number(state.angle, 'deg');
  if (Number.isFinite(state.rpm)) return number(state.rpm, 'rpm');
  if (Number.isFinite(state.at)) return `at ${Math.round(state.at * 100)} %`;
  if (Number.isFinite(state.volts)) return number(state.volts, 'V');
  const first = state.controls?.[0];
  return first && Number.isFinite(first.value) ? number(first.value, first.unit ?? '').trim() : '';
}
