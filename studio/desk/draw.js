// Drawing a circuit: parts from a drawer, moved by hand or key, wires from pin to pin.
// The model with undo is draft.js; this shows it and listens to mouse, finger and keyboard.
import { drawBench } from '../bench.js';
import { PITCH, lookOf } from '../wokwi.js';
import { CATALOG, entryOf, isBreadboard, search, startOf } from './catalog.js';
import { circuitFile, readCircuit, writeCircuit } from './circuit-text.js';
import { looseEnds } from './missing.js';
import { lineOf, subject } from './code.js';
import { WIRES, createDraft } from './draft.js';
import { pinText } from './schematic.js';
import { createEditor } from './editor.js';
import { copied } from './files.js';

const HELP = 'Select a part to place it. Drag pin to pin to wire.';

/** `keep(project)` stores what is drawn; `done(run)` is called when drawing ends. */
export function createDraw({ $, make, shape, session, svg, body, pointOf, whole, keepView, keep, free, done }) {
  let draft = null, chosen = null, held = null, wire = null, spots = [], saving = 0, changedOnce = false, first = '', opened = '', stored = '';
  const active = () => draft !== null;
  const says = text => { if ($('d-says').textContent !== text) $('d-says').textContent = text; };

  const wiresOf = () => draft.circuit.wires.map((wire, i) => ({ wire, i })).filter(({ wire: { from, to } }) => !from.startsWith('$') && !to.startsWith('$'));
  /** The caret is on a line: its part or wire is chosen in the drawing. */
  function pointed(line) {
    const what = draft && subject($('d-area').value, line);
    if (!what) return;
    if (what.id !== undefined) { if (draft.part(what.id)) choose(what, false); return; }
    const own = wiresOf()[what.wire];
    if (own) choose({ wire: own.i }, false);
  }
  const editor = createEditor({ box: $('d-area'), back: $('d-paint'), gutter: $('d-numbers'), list: $('d-offers'), make, moved: pointed });

  function open(circuit, code = false) {
    session.pause();
    draft = createDraft(circuit);
    first = writeCircuit(draft.circuit);
    opened = stored = draft.circuit.name;
    changedOnce = false;
    chosen = held = wire = null;
    body.classList.add('drawing');
    $('say').textContent = 'Editing';
    $('table').hidden = false;
    show(true);
    choose(null);
    textual(code);
    says(HELP);
    $(code ? 'd-area' : 'd-find').focus({ preventScroll: true });
  }

  /** Ends drawing. What was drawn is opened, and run if wanted. */
  function finish(run = false) {
    if (!draft) return;
    clearTimeout(saving);
    label(null);
    const circuit = draft.circuit, changed = changedOnce && writeCircuit(circuit) !== first;
    draft = null;
    body.classList.remove('drawing');
    $('table').hidden = true;
    svg.classList.remove('table');
    done(changed ? session.withCircuit(circuit) : null, run);
  }

  /** Draws everything again; `fit` also finds a new piece for the window. */
  function show(fit = false) {
    const { parts, wires } = draft.circuit;
    svg.replaceChildren();
    svg.classList.remove('kicad');
    svg.classList.add('bench', 'table');
    const view = svg.getAttribute('viewBox');
    drawBench(svg, { parts, wires }, () => {});
    for (const item of svg.querySelectorAll('[tabindex]')) item.removeAttribute('tabindex');
    if (parts.length < 2 && fit) svg.setAttribute('viewBox', '-120 -60 560 330');
    if (fit) whole(); else keepView(view);
    spots = draft.spots();
    const size = 3.4;
    for (const { end, at: [cx, cy], hole } of spots) if (!hole) shape('circle', { class: 'spot', cx, cy, r: size, 'data-spot': end });
    if (wire) shape('path', { class: 'rubber', d: '' });
    ring();
    bar();
  }

  const itemOf = id => [...svg.querySelectorAll('[data-part], [data-board]')].find(item => (item.dataset.part ?? item.dataset.board) === id);
  function ring() {
    svg.querySelector('.ring')?.remove();
    for (const line of svg.querySelectorAll('.chosen')) line.classList.remove('chosen');
    if (!chosen) return;
    if (chosen.wire !== undefined) { svg.querySelector(`[data-wire="${chosen.wire}"]`)?.classList.add('chosen'); return; }
    const own = draft.part(chosen.id);
    if (!own) return;
    const [w, h] = lookOf(own.type, own.attrs)?.size ?? [80, 40], room = 5;
    shape('rect', { class: 'ring', x: own.left - room, y: own.top - room, width: w + 2 * room, height: h + 2 * room, rx: 5, transform: `rotate(${own.rotate} ${own.left + w / 2} ${own.top + h / 2})` });
  }
  function bar() {
    $('d-undo').disabled = !draft.canUndo();
    $('d-redo').disabled = !draft.canRedo();
    $('d-turn').disabled = !chosen?.id;
    $('d-remove').disabled = !chosen;
  }

  /** After every change: draw, fill the text, keep a copy. */
  function changed(what = '') {
    changedOnce = true;
    show();
    if (what) says(what);
    if (!chosen && document.activeElement !== $('d-one').querySelector('input')) one();
    if (!$('d-write').hidden && document.activeElement !== $('d-area')) editor.set(writeCircuit(draft.circuit));
    clearTimeout(saving);
    saving = setTimeout(store, 800);
  }

  /** Keeps a copy. A name that was given while drawing takes the place of the one before. */
  function store() {
    if (!draft) return;
    const { name } = draft.circuit;
    keep(session.withCircuit(draft.circuit), stored !== opened && stored !== name ? stored : null);
    stored = name;
  }

  function choose(what, tell = true) {
    chosen = what;
    body.classList.toggle('has-chosen', Boolean(what));
    if (what && tell && !$('d-write').hidden) {
      const line = lineOf($('d-area').value, what.id !== undefined ? what : { wire: wiresOf().findIndex(({ i }) => i === what.wire) });
      if (line >= 0) editor.reveal(line);
    }
    ring();
    bar();
    one();
  }

  /* The chosen part or wire */

  function one() {
    const box = $('d-one'), own = chosen?.id && draft.part(chosen.id), line = chosen?.wire !== undefined && draft.circuit.wires[chosen.wire];
    box.replaceChildren();
    if (line) {
      make('h3', `Wire ${words(line.from)} to ${words(line.to)}`, box);
      const colours = make('div', '', box);
      colours.className = 'colours';
      for (const colour of WIRES) {
        const choice = make('button', '', colours);
        choice.type = 'button';
        choice.style.background = colour;
        choice.setAttribute('aria-label', colour);
        choice.setAttribute('aria-pressed', line.color === colour);
        choice.addEventListener('click', () => { draft.paint(chosen.wire, colour); changed(); one(); });
      }
      return;
    }
    const field = (name, value, act, choices) => {
      const label = make('label', name, box), input = make(choices ? 'select' : 'input', '', label);
      if (choices) input.replaceChildren(...[...new Set([...choices, value].filter(Boolean))].map(choice => new Option(choice, choice)));
      input.value = value;
      input.addEventListener('change', () => act(input.value, input));
      return input;
    };
    if (!own) {
      field('Circuit', draft.circuit.name, async (typed, input) => {
        const wanted = typed.trim();
        if (!wanted || wanted === draft.circuit.name) { input.value = draft.circuit.name; return; }
        const name = await free(wanted);
        if (!draft) return;
        draft.name(name);
        input.value = name;
        changed(`Renamed to ${name}`);
      });
      const loose = looseEnds(draft.circuit);
      if (loose.length) make('p', `Unconnected: ${loose.slice(0, 6).join(', ')}${loose.length > 6 ? ` and ${loose.length - 6} more` : ''}.`, box).className = 'soft';
      return;
    }
    const entry = entryOf(own.type);
    make('h3', entry?.name ?? own.type, box);
    field('Name', own.id, (name, input) => {
      const wrong = draft.rename(own.id, name.trim());
      if (wrong) { says(wrong); input.value = own.id; return; }
      chosen = { id: name.trim() };
      changed(`Renamed to ${name.trim()}`);
      one();
    });
    for (const { key, name, choose: choices } of entry?.settings ?? []) field(name, String(own.attrs[key] ?? ''), value => { draft.set(own.id, key, value.trim()); changed(); }, choices);
    // Wires without a mouse: from a pin of this part to any other.
    const pins = Object.keys(lookOf(own.type, own.attrs)?.pins ?? {});
    if (!pins.length) return;
    const joining = make('details', '', box);
    make('summary', 'Connect pin', joining);
    const from = make('select', '', make('label', 'Pin', joining)), to = make('input', '', make('label', 'to', joining)), join = make('button', 'Connect', joining);
    from.replaceChildren(...pins.map(pin => new Option(pin, pin)));
    to.setAttribute('list', 'd-ends');
    to.placeholder = 'esp.5';
    join.type = 'button';
    join.className = 'b';
    const ends = $('d-ends') ?? make('datalist', '', body);
    ends.id = 'd-ends';
    ends.replaceChildren(...spots.filter(({ end, hole }) => !hole && !end.startsWith(`${own.id}:`)).map(({ end }) => new Option(words(end))));
    join.addEventListener('click', () => {
      const end = spots.find(({ end }) => words(end) === to.value.trim())?.end;
      if (!end) { says(`Unknown pin: ${to.value || 'none selected'}.`); to.focus(); return; }
      says(draft.connect(`${own.id}:${from.value}`, end) ? `${own.id}.${from.value} – ${words(end)} connected` : 'Already connected.');
      changed();
    });
  }
  const words = end => end.replace(':', '.');

  /* The drawer */

  const seen = new IntersectionObserver(entries => {
    for (const { isIntersecting, target } of entries) {
      if (!isIntersecting || target.childElementCount) continue;
      seen.unobserve(target);
      const { type } = target.dataset;
      const picture = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
      picture.setAttribute('class', 'picture bench');
      picture.setAttribute('aria-hidden', 'true');
      drawBench(picture, { parts: [{ id: type, type, left: 0, top: 0, rotate: 0, attrs: startOf(type) }], wires: [] }, () => {});
      for (const item of picture.querySelectorAll('[tabindex]')) item.removeAttribute('tabindex');
      target.append(picture);
    }
  });
  function drawer() {
    const found = search($('d-find').value), groups = Map.groupBy ? Map.groupBy(found, ({ group }) => group) : null;
    const all = groups ?? new Map([...new Set(found.map(({ group }) => group))].map(group => [group, found.filter(entry => entry.group === group)]));
    $('d-choices').replaceChildren(...[...all].map(([group, entries]) => {
      const box = make('section');
      make('h3', group, box);
      const list = make('ul', '', box);
      for (const { type, name } of entries) {
        const choice = make('button', '', make('li', '', list));
        choice.type = 'button';
        const view = make('span', '', choice);
        view.className = 'look';
        view.inert = true;
        view.dataset.type = type;
        seen.observe(view);
        make('span', name, choice);
        drag(choice, type);
      }
      return box;
    }));
    if (!found.length) make('p', 'No matching part in the drawing library.', $('d-choices')).className = 'soft';
  }
  /** A click places a part beside the others, dragging puts it where it is dropped. */
  function drag(choice, type) {
    let at = null, moved = false;
    // Held from the press on: a fast mouse is over the next part before the first move arrives.
    choice.addEventListener('pointerdown', event => { at = [event.clientX, event.clientY]; moved = false; if (event.pointerType !== 'touch') choice.setPointerCapture(event.pointerId); });
    choice.addEventListener('pointermove', event => {
      if (!at || event.pointerType === 'touch') return;
      if (!moved && Math.hypot(event.clientX - at[0], event.clientY - at[1]) > 6) { moved = true; body.classList.add('carrying'); says('Drop to place.'); }
    });
    const end = event => {
      body.classList.remove('carrying');
      if (moved && event.type === 'pointerup') {
        const under = document.elementFromPoint(event.clientX, event.clientY);
        if (svg.contains(under) || under === svg) place(type, pointOf(event)); else says(HELP);
      }
      at = null;
    };
    choice.addEventListener('pointerup', end);
    choice.addEventListener('pointercancel', end);
    choice.addEventListener('click', () => { if (!moved) place(type); });
  }
  function place(type, at) {
    const id = draft.add(type, at);
    changed(`${entryOf(type).name} ${id} placed${draft.plugs(id).length ? ', plugged in' : ''}.`);
    choose({ id });
    // A part beside the others may be outside the window.
    if (!at) { whole(); show(true); }
  }

  /* On the table */

  const reach = () => 7 / Math.max(0.2, svg.getScreenCTM().a);
  svg.addEventListener('pointerdown', event => {
    if (!draft || event.button !== 0) return;
    const at = pointOf(event), spot = under(event);
    const stop = () => { event.preventDefault(); event.stopPropagation(); svg.focus({ preventScroll: true }); };
    if (wire && !wire.down) {
      stop();
      if (spot) join(spot.end); else drop();
      return;
    }
    if (spot) {
      stop();
      wire = { from: spot.end, at: spot.at, down: true };
      svg.setPointerCapture(event.pointerId);
      shape('path', { class: 'rubber', d: '' });
      says(`Wire from ${words(spot.end)}. Select the end pin.`);
      return;
    }
    const item = event.target.closest('[data-part], [data-board], [data-wire]');
    if (!item) { choose(null); return; }
    stop();
    if (item.dataset.wire !== undefined) { choose({ wire: Number(item.dataset.wire) }); return; }
    const id = item.dataset.part ?? item.dataset.board;
    choose({ id });
    held = { id, at, moved: false };
    draft.rest();
    svg.setPointerCapture(event.pointerId);
  }, true);
  svg.addEventListener('pointermove', event => {
    if (!draft) return;
    const at = pointOf(event);
    label(event);
    if (wire) {
      const end = draft.spotAt(at, 9, spots), [x, y] = end?.at ?? [at.x, at.y];
      svg.querySelector('.rubber')?.setAttribute('d', `M${wire.at[0]} ${wire.at[1]}L${x} ${y}`);
      return;
    }
    if (!held) return;
    const dx = at.x - held.at.x, dy = at.y - held.at.y;
    if (!held.moved && Math.hypot(dx, dy) * svg.getScreenCTM().a < 4) return;
    held.moved = true;
    held.at = at;
    draft.move(held.id, dx, dy, false);
    held.waiting ??= requestAnimationFrame(() => { if (held) held.waiting = null; if (draft) show(); });
  });
  for (const name of ['pointerup', 'pointercancel']) svg.addEventListener(name, event => {
    if (!draft) return;
    if (wire?.down) {
      const spot = draft.spotAt(pointOf(event), 9, spots);
      wire.down = false;
      // Let go where it began: the next click ends it.
      if (spot && spot.end !== wire.from) join(spot.end); else if (!spot) drop();
      return;
    }
    if (!held) return;
    const { id, moved } = held;
    held = null;
    if (!moved) return;
    draft.move(id, 0, 0, true);
    draft.rest();
    changed(put(id, 'moved'));
  });
  function join(end) {
    const { from } = wire;
    wire = null;
    if (from === end) { drop(); return; }
    const made = draft.connect(from, end);
    changed(made ? `${words(from)} – ${words(end)} connected` : 'Already connected.');
    if (made) choose({ wire: draft.circuit.wires.length - 1 });
  }
  /** What became of a part that was moved or rotated. */
  function put(id, what) {
    if (isBreadboard(draft.part(id).type)) return `${id} ${what}.`;
    if (draft.plugs(id).length) return `${id} ${what}, plugged in.`;
    return `${id} ${what}.${draft.fitsTurned(id) ? ' Press R to rotate it into the breadboard.' : ''}`;
  }

  /* The pin below the pointer */

  /** The nearest pin or hole; a hole below a part cannot be reached, as on a real breadboard. */
  function under(event) {
    const near = draft.spotAt(pointOf(event), Math.max(4.2, Math.min(9, reach())), spots);
    return near?.hole && event.target.closest?.('[data-part]') ? null : near;
  }
  function label(event) {
    const spot = draft && !held && event ? under(event) : null, box = $('d-pin');
    if (box.hidden === !spot && box.dataset.end === (spot?.end ?? '')) return;
    box.hidden = !spot;
    box.dataset.end = spot?.end ?? '';
    svg.querySelector('.aim')?.remove();
    if (!spot) return;
    const [cx, cy] = spot.at, { name, net } = pinText(draft.circuit, spot.end);
    shape('circle', { class: 'aim', cx, cy, r: 5 });
    box.replaceChildren();
    make('b', name, box);
    if (net) make('span', net, box);
    const at = svg.getScreenCTM(), x = cx * at.a + at.e, y = cy * at.d + at.f;
    box.style.left = `${Math.max(4, Math.min(innerWidth - box.offsetWidth - 4, x + 12))}px`;
    box.style.top = `${y - box.offsetHeight - 10 > 0 ? y - box.offsetHeight - 10 : y + 14}px`;
  }
  svg.addEventListener('pointerleave', () => label(null));
  svg.addEventListener('wheel', () => label(null), { passive: true });

  function drop() {
    wire = null;
    svg.querySelector('.rubber')?.remove();
    says(HELP);
  }

  function remove() {
    if (!chosen) return;
    const what = chosen.id ?? 'Wire';
    if (chosen.id) draft.remove(chosen.id); else draft.cut(chosen.wire);
    choose(null);
    changed(`${what} deleted.`);
    svg.focus({ preventScroll: true });
  }
  function turn() { if (chosen?.id && draft.turn(chosen.id)) changed(put(chosen.id, 'rotated')); }
  function step(way) {
    if (!draft[way]()) return;
    chosen = null;
    changed(way === 'undo' ? 'Undo' : 'Redo');
    one();
  }
  $('d-undo').addEventListener('click', () => step('undo'));
  $('d-redo').addEventListener('click', () => step('redo'));
  $('d-turn').addEventListener('click', turn);
  $('d-remove').addEventListener('click', remove);
  $('d-done').addEventListener('click', () => finish());
  $('d-none').addEventListener('click', () => choose(null));
  $('d-copy').addEventListener('click', async () => says(await copied($('d-area').value) ? 'Code copied.' : 'Clipboard access denied.'));
  $('d-find').addEventListener('input', drawer);
  $('d-save').addEventListener('click', () => {
    const { name, bytes } = circuitFile(draft.circuit), link = document.createElement('a');
    link.href = URL.createObjectURL(new Blob([bytes], { type: 'text/plain' }));
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    says(`Saved as ${name}.`);
  });

  addEventListener('keydown', event => {
    if (!draft || !$('library').hidden) return;
    const typing = event.target.closest?.('input, textarea, select'), mod = event.ctrlKey || event.metaKey, key = event.key.toLowerCase();
    if (typing) return;
    const arrows = { arrowleft: [-1, 0], arrowright: [1, 0], arrowup: [0, -1], arrowdown: [0, 1] }[key];
    if (mod && key === 'z') step(event.shiftKey ? 'redo' : 'undo');
    else if (mod && key === 'y') step('redo');
    else if (mod) return;
    else if (key === 'escape') { if (wire) drop(); else choose(null); } else if (key === 'delete' || key === 'backspace') remove();
    else if (key === 'r') turn();
    else if (key === 'i') { textual(false); $('d-find').focus(); }
    else if (key === 'e') { textual(true); $('d-area').focus(); }
    else if (key === 'f') { whole(); show(true); }
    else if (arrows && chosen?.id) {
      const far = event.shiftKey ? 1 : PITCH;
      draft.move(chosen.id, arrows[0] * far, arrows[1] * far, !event.shiftKey);
      changed(put(chosen.id, 'moved'));
    } else if (key === 'tab' && event.target === svg && draft.circuit.parts.length) {
      // Through the parts, then out of the drawing.
      const { parts } = draft.circuit, at = parts.findIndex(({ id }) => id === chosen?.id) + (event.shiftKey ? -1 : 1);
      if (at < 0 || at >= parts.length || (event.shiftKey && !chosen)) { choose(null); return; }
      choose({ id: parts[at].id });
      says(`${parts[at].id}, ${entryOf(parts[at].type)?.name ?? parts[at].type}. Arrow keys move it, R turns it, Delete removes it.`);
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }, true);

  /* As text */

  function textual(on) {
    $('d-list').hidden = on;
    $('d-write').hidden = !on;
    $('d-parts').setAttribute('aria-pressed', !on);
    $('d-text').setAttribute('aria-pressed', on);
    $('d-wrong').replaceChildren();
    if (on) { editor.set(writeCircuit(draft.circuit)); editor.reveal(0); }
    $('d-file').textContent = circuitFile(draft.circuit).name;
    body.classList.toggle('as-text', on);
  }
  $('d-parts').addEventListener('click', () => textual(false));
  $('d-text').addEventListener('click', () => { textual(true); $('d-area').focus(); });
  let typed = 0;
  $('d-area').addEventListener('input', () => {
    clearTimeout(typed);
    typed = setTimeout(() => {
      if (!draft) return;
      const { circuit, problems } = readCircuit($('d-area').value);
      $('d-wrong').replaceChildren(...problems.slice(0, 6).map(({ line, text, advice }) => { const item = make('li'); make('b', `Line ${line}: `, item); item.append(`${text} ${advice}`); return item; }));
      editor.wrong(problems.map(({ line }) => line));
      if (problems.length) { says('Netlist has errors; drawing not updated.'); return; }
      draft.replace(circuit);
      choose(null);
      changed('Drawing updated from netlist.');
      whole();
      show(true);
      pointed($('d-area').value.slice(0, $('d-area').selectionStart).split('\n').length - 1);
    }, 350);
  });

  drawer();
  /** Another project comes: what was drawn is kept in the list of the last ones. */
  function close() {
    if (!draft) return;
    clearTimeout(saving);
    if (changedOnce) store();
    draft = null;
    body.classList.remove('drawing');
    $('table').hidden = true;
    svg.classList.remove('table');
  }
  return { active, open, finish, close, circuit: () => draft?.circuit ?? null };
}
