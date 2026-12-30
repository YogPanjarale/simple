// What the code editor knows about a circuit as text: the kinds of its words, and what may come next.
// No browser objects.
import { hole, lookOf } from '../wokwi.js';
import { CATALOG, entryOf, isBreadboard, startOf, typeOf } from './catalog.js';
import { SECTIONS, TOOLS } from './circuit-text.js';
import { WIRES } from './draft.js';

const blockOf = line => { const word = line.trim().replace(/:$/, ''); return SECTIONS.includes(word) ? word : ''; };

/** Each line as `[kind, text]` pieces: key, name, type, number, text, colour, sign, remark or plain. */
export function painted(text) {
  let block = '';
  return text.split('\n').map(line => {
    if (blockOf(line)) { block = blockOf(line); return [['key', line]]; }
    if (!block && /^\s*circuit\b/.test(line)) { const [, key, name] = line.match(/^(\s*circuit)(.*)$/); return [['key', key], ['text', name]]; }
    let nth = -1;
    return (line.match(/\s+|(?:[^\s"=]+=)?"(?:\\.|[^"\\])*"|\S+/g) ?? []).reduce((pieces, word) => {
      if (pieces.at(-1)?.[0] === 'remark') pieces.at(-1)[1] += word;
      else if (/^\s/.test(word)) pieces.push(['plain', word]);
      else if (word.startsWith('#') && (word === '#' || nth < 0)) pieces.push(['remark', word]);
      else {
        nth++;
        const kind = /^(-|--|in|at|via|turn)$/.test(word) ? 'sign' : /"/.test(word) ? 'text' : WIRES.includes(word) && nth > 2 ? 'colour'
          : block === 'parts' ? ['name', 'type'][nth] ?? (/^[\d.]+\w?$/.test(word) ? 'number' : 'plain')
            : block === 'tools' && !nth ? 'type' : /^-?[\d.]+$/.test(word) ? 'number' : 'name';
        pieces.push([kind, word]);
      }
      return pieces;
    }, []);
  });
}

/** The parts that the text names, with their types. */
function partsOf(lines) {
  const parts = new Map();
  let block = '';
  for (const line of lines) {
    if (blockOf(line)) { block = blockOf(line); continue; }
    const [id, word] = line.trim().split(/\s+/);
    if (block === 'parts' && word && !id.startsWith('#')) parts.set(id, typeOf(word) ?? word);
  }
  return parts;
}
function pinsOf(type, begun) {
  if (!isBreadboard(type)) return Object.keys(lookOf(type, startOf(type))?.pins ?? {});
  // A breadboard has hundreds of holes: those that begin with what is typed.
  const column = begun.match(/^\d+/)?.[0];
  const all = column ? ['t.a', 't.b', 't.c', 't.d', 't.e', 'b.f', 'b.g', 'b.h', 'b.i', 'b.j'].map(row => column + row) : ['tp.1', 'tn.1', 'bp.1', 'bn.1'];
  return all.filter(name => hole(type, name));
}

/** What may stand at `caret`: `{ from, items }`, where `from` is the place at which the word begins. */
export function completions(text, caret, most = 9) {
  const above = text.slice(0, caret).split('\n'), line = above.pop(), block = above.map(blockOf).filter(Boolean).at(-1) ?? '';
  const word = line.match(/\S*$/)[0], before = line.slice(0, line.length - word.length).trim().split(/\s+/).filter(Boolean), nth = before.length;
  const parts = partsOf(text.split('\n')), ends = () => {
    const at = word.indexOf('.');
    if (at < 0) return [...parts.keys()].map(id => `${id}.`);
    const id = word.slice(0, at);
    return parts.has(id) ? pinsOf(parts.get(id), word.slice(at + 1)).map(pin => `${id}.${pin}`) : [];
  };
  let all = [];
  if (before[0]?.startsWith('#') || /"/.test(word)) all = [];
  else if (!nth && !/^\s/.test(line)) all = block ? SECTIONS : ['circuit', 'parts'];
  else if (block === 'parts' && nth === 1) all = CATALOG.map(entry => entry.word);
  else if (block === 'parts' && nth > 1) {
    const settings = entryOf(typeOf(before[1]))?.settings ?? [], main = settings.find(({ main }) => main);
    all = [...nth === 2 ? main?.choose ?? [] : [], ...settings.filter(({ main }) => !main).flatMap(({ key, choose }) => choose?.map(value => `${key}=${value}`) ?? [`${key}=`])];
  } else if (block === 'wires') all = nth === 1 ? ['-', 'in'] : nth === 3 ? WIRES : nth < 3 ? ends() : [];
  else if (block === 'tools') {
    if (!nth) all = Object.keys(TOOLS);
    else if (before[0] === 'scope') all = ends();
    else all = (TOOLS[before[0]] ?? []).filter(key => !before.some(done => done.startsWith(`${key}=`))).map(key => `${key}=`);
  } else if (block === 'picture' && !nth) all = [...parts.keys()];
  const low = word.toLowerCase(), first = all.filter(item => item.toLowerCase().startsWith(low));
  const items = [...new Set([...first, ...low.includes('.') ? [] : all.filter(item => item.toLowerCase().includes(low))])].slice(0, most);
  return { from: caret - word.length, items: items.length === 1 && items[0] === word ? [] : items };
}

/** What a line is about: `{ id }` for a part, `{ wire }` for the nth wire line, or null. */
export function subject(text, line) {
  const lines = text.split('\n');
  let block = '', wire = -1;
  for (let i = 0; i <= line && i < lines.length; i++) {
    if (blockOf(lines[i])) { block = blockOf(lines[i]); if (i === line) return null; continue; }
    const words = lines[i].trim().split(/\s+/);
    if (!words[0] || words[0].startsWith('#')) { if (i === line) return null; continue; }
    if (block === 'wires') wire++;
    if (i < line) continue;
    if (block === 'wires') return { wire };
    return block === 'parts' || (block === 'picture' && words[1] === 'at') ? { id: words[0] } : null;
  }
  return null;
}
/** The line of a part, or of the nth wire. */
export function lineOf(text, what) {
  const count = text.split('\n').length;
  for (let i = 0; i < count; i++) {
    const found = subject(text, i);
    if (found && (what.id !== undefined ? found.id === what.id : found.wire === what.wire)) return i;
  }
  return -1;
}
