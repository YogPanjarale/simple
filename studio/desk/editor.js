// A code editor over a plain text box: the box keeps typing, selection and undo; behind it stand the
// colours, beside it the numbers of the lines.
import { completions, painted } from './code.js';

/** `moved(line)` is told when the person puts the caret on another line. */
export function createEditor({ box, back, gutter, list, make, moved }) {
  let bad = new Set(), at = -1, items = [], from = 0, chosen = 0;

  function paint() {
    const lines = painted(box.value), now = lineAt();
    back.replaceChildren(...lines.map((pieces, i) => {
      const row = make('div');
      row.className = `${i === now ? 'now' : ''} ${bad.has(i + 1) ? 'wrong' : ''}`.trim();
      for (const [kind, text] of pieces) if (kind === 'plain') row.append(text); else make('i', text, row).className = `c-${kind}`;
      if (!pieces.length) row.append('\n');
      return row;
    }));
    gutter.replaceChildren(...lines.map((_, i) => { const n = make('div', String(i + 1)); n.className = bad.has(i + 1) ? 'wrong' : i === now ? 'now' : ''; return n; }));
    scrolled();
  }
  const lineAt = () => box.value.slice(0, box.selectionStart).split('\n').length - 1;
  function scrolled() {
    back.style.transform = `translate(${-box.scrollLeft}px, ${-box.scrollTop}px)`;
    gutter.style.transform = `translateY(${-box.scrollTop}px)`;
  }
  const shut = () => { items = []; list.hidden = true; box.removeAttribute('aria-activedescendant'); };

  function offer(asked = false) {
    const found = box.selectionStart === box.selectionEnd ? completions(box.value, box.selectionStart) : { items: [] };
    ({ from, items } = { from: 0, ...found });
    if (!items.length || (!asked && from === box.selectionStart)) { shut(); return; }
    chosen = 0;
    show();
  }
  function show() {
    list.replaceChildren(...items.map((item, i) => {
      const row = make('li', item);
      row.id = `d-offer-${i}`;
      row.setAttribute('role', 'option');
      row.setAttribute('aria-selected', i === chosen);
      row.addEventListener('pointerdown', event => { event.preventDefault(); chosen = i; take(); });
      return row;
    }));
    list.hidden = false;
    box.setAttribute('aria-activedescendant', `d-offer-${chosen}`);
    const style = getComputedStyle(box), high = parseFloat(style.lineHeight), begin = box.value.slice(0, from), column = begin.length - begin.lastIndexOf('\n') - 1;
    const top = (lineAt() + 1) * high + parseFloat(style.paddingTop) - box.scrollTop, room = box.clientHeight - list.offsetHeight;
    list.style.top = `${top > room ? Math.max(0, top - high - list.offsetHeight) : top}px`;
    list.style.left = `calc(${column}ch + ${parseFloat(style.paddingLeft) - box.scrollLeft}px)`;
  }
  /** Typed for the person, so that the undo of the browser knows it. */
  function type(text, start = box.selectionStart) {
    box.setSelectionRange(start, box.selectionEnd);
    if (!document.execCommand('insertText', false, text)) { box.setRangeText(text, start, box.selectionEnd, 'end'); box.dispatchEvent(new Event('input')); }
  }
  function take() {
    const item = items[chosen];
    shut();
    type(item, from);
    // After a part come its pins.
    if (item.endsWith('.') || item.endsWith('=')) offer(true); else shut();
  }

  box.addEventListener('input', () => { paint(); offer(); });
  box.addEventListener('scroll', () => { scrolled(); shut(); });
  box.addEventListener('blur', shut);
  box.addEventListener('keydown', event => {
    if (event.key === ' ' && event.ctrlKey) offer(true);
    else if (!list.hidden && ['ArrowDown', 'ArrowUp'].includes(event.key)) { chosen = (chosen + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length; show(); }
    else if (!list.hidden && ['Enter', 'Tab'].includes(event.key)) take();
    else if (!list.hidden && event.key === 'Escape') shut();
    else if (event.key === 'Enter' && !event.ctrlKey && !event.metaKey) {
      // The next line stands below this one; below the name of a block it goes in.
      const line = box.value.slice(0, box.selectionStart).split('\n').at(-1), room = line.match(/^\s*/)[0] || (/^(parts|wires|tools|picture):?\s*$/.test(line) ? '  ' : '');
      if (!room || !line.trim()) return;
      type(`\n${room}`);
    } else return;
    event.preventDefault();
  });
  document.addEventListener('selectionchange', () => {
    if (document.activeElement !== box || lineAt() === at) return;
    at = lineAt();
    paint();
    moved(at);
  });

  return {
    set(text) { if (box.value !== text) box.value = text; bad = new Set(); shut(); paint(); },
    wrong(lines) { bad = new Set(lines); paint(); },
    /** Puts the caret at a line without taking the keyboard. */
    reveal(line) {
      const start = box.value.split('\n').slice(0, line).join('\n').length + (line ? 1 : 0), high = parseFloat(getComputedStyle(box).lineHeight);
      at = line;
      box.setSelectionRange(start, start);
      if (line * high < box.scrollTop || (line + 2) * high > box.scrollTop + box.clientHeight) box.scrollTop = Math.max(0, line * high - box.clientHeight / 2);
      paint();
    },
  };
}
