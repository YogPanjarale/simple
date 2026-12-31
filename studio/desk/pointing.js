// What a part does when it is clicked or turned, and its key: a small card beside whatever the
// pointer or the focus is on. And the window that gives keys to functions.
import { assigned, functionsOf, give, keyName, legend } from './keys.js';

/** Four corners around a rectangle, as an outline. */
export function corners(x, y, w, h) {
  const a = Math.min(w, h) * 0.28, right = x + w, low = y + h;
  return `M${x} ${y + a}V${y}H${x + a}M${right - a} ${y}H${right}V${y + a}M${right} ${low - a}V${low}H${right - a}M${x + a} ${low}H${x}V${low - a}`;
}

const HOW = [
  ['[role=slider]', 'Turn: click, then wheel or arrow keys'],
  ['.skin', 'Touch: click and hold'],
  ['.hold', 'Press: click and hold'],
  ['.settings', 'Click to set it'],
  ['.plug', 'Click to plug in or pull out'],
  ['[aria-pressed]', 'Click to switch or press'],
  ['*', 'Click to operate'],
];

/** `list()` has the keys of the project, `partOf(element)` the name of a part in the drawing. */
export function createPointing({ $, svg, list, partOf }) {
  const card = $('pointing'), frame = $('corners'), path = frame.querySelector('path');
  let on = null;
  /** The corners stay around the control while the drawing is moved or the control turns. */
  function follow() {
    if (!on?.isConnected) { if (on) show(null); return; }
    const { left, top, width, height } = on.getBoundingClientRect(), d = corners(left - 4, top - 4, width + 8, height + 8);
    if (path.getAttribute('d') !== d) path.setAttribute('d', d);
    requestAnimationFrame(follow);
  }
  function show(target) {
    const control = target?.closest?.('.control, .skin') ?? null;
    if (control === on) return;
    const idle = !on;
    on = control;
    card.hidden = !control;
    frame.toggleAttribute('hidden', !control);
    if (control && idle) follow();
    if (!control) return;
    // The browser's own hint would cover this one.
    for (const title of control.querySelectorAll('title')) title.remove();
    const label = control.getAttribute('aria-label') || partOf(control), part = partOf(control);
    const pad = control.matches('.skin') && list().filter(one => one.do === 'touch' && label.endsWith(` ${one.value}`));
    const keys = (pad || list().filter(one => one.part === part)).flatMap(one => one.keys.map(keyName));
    card.replaceChildren(...[['b', label], ['span', HOW.find(([which]) => control.matches(which))[1]], ...(keys.length ? [['span', `Keys: ${keys.join('  ')}`]] : [])].map(([tag, text]) => {
      const line = document.createElement(tag);
      line.textContent = text;
      return line;
    }));
    const { left, right, top, bottom } = control.getBoundingClientRect(), { width, height } = card.getBoundingClientRect();
    card.style.left = `${Math.max(4, Math.min(innerWidth - width - 4, right + 10 + width > innerWidth ? left - width - 10 : right + 10))}px`;
    card.style.top = `${Math.max(4, Math.min(innerHeight - height - 4, (top + bottom - height) / 2))}px`;
  }
  svg.addEventListener('pointerover', event => { if (event.pointerType !== 'touch') show(event.target); });
  svg.addEventListener('pointerleave', () => show(null));
  svg.addEventListener('focusin', event => { if (event.target.matches(':focus-visible')) show(event.target); });
  svg.addEventListener('focusout', () => show(null));
  svg.addEventListener('wheel', () => { if (on && document.activeElement !== on) show(null); }, { passive: true });
  return { hide: () => show(null) };
}

/** The keys in the corner of the circuit. `mark(held)` shows which are down. */
export function createLegend(box, make) {
  let marks = [];
  return {
    show(list, more = []) {
      marks = [];
      const lines = [...legend(list), ...more];
      box.hidden = !lines.length;
      box.querySelector('div').replaceChildren(...lines.map(({ name, keys, ones }) => {
        const line = make('span');
        keys.forEach((row, i) => {
          if (i) line.append(' or ');
          for (const key of row) if (key === '-') line.append('-'); else make('kbd', key, line);
        });
        line.append(` ${name}`);
        marks.push([line, ones ?? []]);
        return line;
      }));
    },
    mark(held) { for (const [line, ones] of marks) line.classList.toggle('down', ones.some(one => held.has(one))); },
  };
}

/** The window "Keys". `save(list)` keeps the new keys with the project. */
export function createKeyWindow({ $, make, list, states, save }) {
  const dialog = $('keys-box'), body = $('keys-list');
  let entries = [], waiting = -1;
  function draw() {
    body.replaceChildren();
    entries.forEach((one, i) => {
      const row = make('tr', '', body);
      make('th', one.label ?? one.part, row);
      make('td', one.part, row);
      const cell = make('td', '', row);
      for (const key of one.keys) {
        const button = make('button', keyName(key), cell);
        Object.assign(button, { type: 'button', className: 'b', title: 'Remove key' });
        button.setAttribute('aria-label', `Remove key ${keyName(key)} from ${one.label ?? one.part}`);
        button.addEventListener('click', () => change(entries.map((other, at) => (at === i ? { ...one, keys: one.keys.filter(own => own !== key) } : other)), i));
      }
      const add = make('button', waiting === i ? 'Press a key' : 'Assign', cell);
      Object.assign(add, { type: 'button', className: waiting === i ? 'b go' : 'b' });
      add.dataset.assign = i;
      add.setAttribute('aria-label', waiting === i ? 'Press a key, Escape cancels' : `Assign a key to ${one.label ?? one.part}`);
      add.addEventListener('click', () => { waiting = i; draw(); focus(i); });
    });
    $('keys-none').hidden = entries.length > 0;
  }
  const focus = i => body.querySelector(`[data-assign="${i}"]`)?.focus();
  function change(next, i) {
    entries = next;
    waiting = -1;
    draw();
    focus(i);
    save(entries.filter(({ keys }) => keys.length));
  }
  dialog.addEventListener('keydown', event => {
    if (waiting < 0 || ['Shift', 'Control', 'Alt', 'Meta', 'Tab'].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    const i = waiting;
    if (event.key === 'Escape') { waiting = -1; draw(); focus(i); } else change(give(entries, i, event.key.length === 1 ? event.key.toUpperCase() : event.key), i);
  }, true);
  dialog.addEventListener('cancel', event => { if (waiting >= 0) event.preventDefault(); });
  $('keys-shut').addEventListener('click', () => dialog.close());
  return () => { waiting = -1; entries = assigned(list(), functionsOf(states())); draw(); dialog.showModal(); };
}
