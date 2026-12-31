// Drawing a circuit: parts from a drawer, moved by hand or key, wires from pin to pin.
// The model with undo is draft.js; this shows it and listens to mouse, finger and keyboard.
import { corners } from './pointing.js';
import { drawBench } from '../bench.js';
import { PITCH, lookOf } from '../wokwi.js';
import { CATALOG, entryOf, isBreadboard, search, startOf } from './catalog.js';
import { circuitFile, readCircuit, writeCircuit } from './circuit-text.js';
import { looseEnds } from './missing.js';
import { lineOf, subject } from './code.js';
import { WIRES, createDraft } from './draft.js';
import { pinText } from './schematic.js';
import { createEditor } from './editor.js';
import { lineOf as pathOf, onward, pieceAt, pointsOf, shifted, step as bendAt, tidy } from './lay.js';
import { copied, handOut } from './files.js';

const HELP = 'Select a part to place it. Click a pin to start a wire.';

/** `keep(project)` stores what is drawn; `done(run)` is called when drawing ends. */
export function createDraw({ $, make, shape, session, svg, body, pointOf, whole, keepView, keep, free, done }) {
  let draft = null, chosen = null, held = null, wire = null, spots = [], colour = null, over = null, saving = 0, changedOnce = false, modelled = false, first = '', opened = '', stored = '';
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
    changedOnce = modelled = false;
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
    const circuit = draft.circuit, changed = modelled || (changedOnce && writeCircuit(circuit) !== first);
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
    rubber();
    ring();
    bar();
  }

  const itemOf = id => [...svg.querySelectorAll('[data-part], [data-board]')].find(item => (item.dataset.part ?? item.dataset.board) === id);
  function ring() {
    svg.querySelector('.ring')?.remove();
    for (const grip of svg.querySelectorAll('.grip')) grip.remove();
    for (const line of svg.querySelectorAll('.chosen')) line.classList.remove('chosen');
    if (!chosen) return;
    if (chosen.wire !== undefined) { 
      const line = svg.querySelector(`[data-wire="${chosen.wire}"]`);
      line?.classList.add('chosen');
      if (!wire) for (const [cx, cy] of [0, -1].map(i => pointsOnScreen(chosen.wire).at(i) ?? [0, 0])) if (line) shape('circle', { class: 'grip', cx, cy, r: 5 });
      return;
    }
    const own = draft.part(chosen.id);
    if (!own) return;
    const [w, h] = lookOf(own.type, own.attrs)?.size ?? [80, 40], room = 5;
    shape('path', { class: 'ring', d: corners(own.left - room, own.top - room, w + 2 * room, h + 2 * room), transform: `rotate(${own.rotate} ${own.left + w / 2} ${own.top + h / 2})` });
  }
  function bar() {
    $('d-undo').disabled = !draft.canUndo();
    $('d-redo').disabled = !draft.canRedo();
    $('d-turn').disabled = !chosen?.id;
    $('d-remove').disabled = !chosen;
    keys();
  }

  /** The keys that do something now, at the bottom right. */
  function keys() {
    const own = chosen?.id && draft.part(chosen.id), board = own && isBreadboard(own.type), boards = draft.circuit.parts.some(({ type }) => isBreadboard(type));
    const list = wire ? [['Click', wire.moving ? 'new pin' : 'bend or pin'], ...(wire.moving ? [] : [['/', 'flip corner'], ['Backspace', 'undo bend'], ['1-9', 'colour']]), ['Esc', 'cancel']]
      : held?.moved ? [['Alt', 'no snap']]
        : chosen?.wire !== undefined ? [['Drag', 'move segment or end'], ['1-9', 'colour'], ['Del', 'delete'], ['Esc', 'deselect']]
          : own ? [['R', 'rotate'], ['Shift+R', 'rotate back'], ...(!board && boards ? [['J', 'plug into breadboard']] : []), ['D', 'duplicate'], ['Arrows', 'move'], ['Del', 'delete']]
            : [['Click pin', 'wire'], ['F', 'fit'], ['I', 'library'], ['E', 'code'], ['Ctrl+Z', 'undo']];
    const text = JSON.stringify(list);
    if ($('d-keys').dataset.list === text) return;
    $('d-keys').dataset.list = text;
    $('d-keys').replaceChildren(...list.map(([key, what]) => { const item = make('span'); make('kbd', key, item); item.append(what); return item; }));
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
    for (const { key, name, choose: choices } of entry?.settings ?? []) {
      const input = field(name, String(own.attrs[key] ?? ''), value => { draft.set(own.id, key, value.trim()); changed(); }, choices);
      // A model is typed, or taken from the names of the imported files.
      if (key !== 'model') continue;
      const names = $('d-models') ?? make('datalist', '', body);
      names.id = 'd-models';
      names.replaceChildren(...session.models().map(name => new Option(name)));
      input.setAttribute('list', 'd-models');
    }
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
      if (spot) join(spot.end, spot.at); else if (!wire.moving) bend(at); else drop();
      return;
    }
    const grip = chosen?.wire !== undefined && spot && ['from', 'to'].find(which => draft.circuit.wires[chosen.wire]?.[which] === spot.end);
    if (grip) {
      // An end of the chosen wire: it goes to another pin.
      stop();
      const own = draft.circuit.wires[chosen.wire], other = grip === 'from' ? own.to : own.from, start = spots.find(({ end }) => end === other);
      if (!start) return;
      wire = { from: other, points: [start.at], down: true, began: spot.end, moving: { n: chosen.wire, which: grip }, colour: own.color };
      svg.setPointerCapture(event.pointerId);
      over = at;
      rubber();
      ring();
      keys();
      says(`Moving the end at ${words(spot.end)}. Select the new pin.`);
      return;
    }
    if (spot) {
      stop();
      choose(null);
      wire = { from: spot.end, points: [spot.at], down: true, flip: false };
      svg.setPointerCapture(event.pointerId);
      over = at;
      rubber();
      keys();
      says(`Wire from ${words(spot.end)}. Click for a bend, or the end pin.`);
      return;
    }
    const item = event.target.closest('[data-part], [data-board], [data-wire]');
    if (!item) { choose(null); return; }
    stop();
    if (item.dataset.wire !== undefined) {
      const n = Number(item.dataset.wire), points = pointsOnScreen(n);
      choose({ wire: n });
      if (points.length < 2 || draft.circuit.wires[n].path.includes('$bb')) return;
      held = { wire: n, points, piece: pieceAt(points, at), at, moved: false };
      draft.rest();
      svg.setPointerCapture(event.pointerId);
      return;
    }
    const id = item.dataset.part ?? item.dataset.board;
    choose({ id });
    const { left, top } = draft.part(id);
    held = { id, at, moved: false, left, top };
    draft.rest();
    svg.setPointerCapture(event.pointerId);
  }, true);
  svg.addEventListener('pointermove', event => {
    if (!draft) return;
    const at = pointOf(event);
    label(event);
    if (wire) {
      over = at;
      rubber();
      return;
    }
    if (!held) return;
    const dx = at.x - held.at.x, dy = at.y - held.at.y;
    if (!held.moved && Math.hypot(dx, dy) * svg.getScreenCTM().a < 4) return;
    if (held.wire !== undefined) {
      const near = way => Math.round(way / (PITCH / 2)) * (PITCH / 2), after = shifted(held.points, held.piece, { dx: near(dx), dy: near(dy) });
      held.moved = true;
      if (after.length > 1) { draft.lay(held.wire, after); svg.querySelector(`[data-wire="${held.wire}"]`)?.querySelectorAll('path').forEach(path => path.setAttribute('d', pathOf(after))); }
      return;
    }
    held.moved = true;
    if (isBreadboard(draft.part(held.id).type)) {
      held.at = at;
      draft.move(held.id, dx, dy, false);
    } else held.into = draft.carry(held.id, held.left + dx, held.top + dy, !event.altKey);
    held.free = event.altKey;
    held.waiting ??= requestAnimationFrame(() => {
      if (held) held.waiting = null;
      if (!draft) return;
      show();
      for (const [cx, cy] of held?.into ?? []) shape('circle', { class: 'into', cx, cy, r: 5 });
    });
  });
  for (const name of ['pointerup', 'pointercancel']) svg.addEventListener(name, event => {
    if (!draft) return;
    if (wire?.down) {
      const spot = draft.spotAt(pointOf(event), 9, spots);
      wire.down = false;
      // Let go where it began: the next clicks lay it.
      if (spot && spot.end !== (wire.began ?? wire.from)) join(spot.end, spot.at); else if (!spot) drop();
      return;
    }
    if (!held) return;
    const { id, moved, wire: laid, free } = held;
    held = null;
    keys();
    if (!moved) return;
    if (laid !== undefined) { draft.rest(); changed('Wire moved.'); ring(); return; }
    if (!free) draft.move(id, 0, 0, true);
    draft.rest();
    changed(put(id, 'moved'));
  });
  function join(end, at) {
    const { from, points, moving, flip } = wire;
    if (from === end) { drop(); return; }
    // With bends it lies where it was laid; without, it finds its way around the parts.
    const laid = points.length > 1 || flip ? onward(points, at, flip) : null;
    wire = null;
    if (moving) {
      const made = draft.rewire(moving.n, moving.which, end);
      changed(made ? `${words(from)} – ${words(end)} connected` : 'Already connected.');
      choose({ wire: moving.n });
      return;
    }
    const made = draft.connect(from, end, colour ?? undefined, laid);
    changed(made ? `${words(from)} – ${words(end)} connected` : 'Already connected.');
    if (made) choose({ wire: draft.circuit.wires.length - 1 });
  }
  /** A bend where it was clicked, in steps of half a hole. */
  function bend(at) {
    const place = bendAt(wire.points.at(-1), at), points = tidy(onward(wire.points, place, wire.flip));
    if (points.length > 1) Object.assign(wire, { points, flip: false });
    rubber();
  }
  function pointsOnScreen(n) { return pointsOf(svg.querySelector(`[data-wire="${n}"] path`)?.getAttribute('d') ?? ''); }
  /** The wire that is being laid, as it would lie, and the pin that it would reach. */
  function rubber() {
    for (const old of svg.querySelectorAll('.rubber, .target')) old.remove();
    if (!wire || !over) return;
    const spot = draft.spotAt(over, 9, spots), end = spot?.at ?? bendAt(wire.points.at(-1), over);
    const d = pathOf(onward(wire.points, end, wire.flip));
    shape('path', { class: 'rubber edge', d });
    shape('path', { class: 'rubber', d, stroke: wire.moving ? wire.colour || 'green' : colour ?? 'green' });
    if (spot && spot.end !== wire.from) shape('circle', { class: 'target', cx: spot.at[0], cy: spot.at[1], r: 6 });
  }

  /** What became of a part that was moved or rotated. */
  function put(id, what) {
    if (isBreadboard(draft.part(id).type)) return `${id} ${what}.`;
    const short = draft.shorted(id);
    if (short) return `${id} ${what}. Pins ${short} share one strip: shorted.`;
    if (draft.plugs(id).length) return `${id} ${what}, plugged in.`;
    return `${id} ${what}.${draft.fitsTurned(id) ? ' Press R to rotate it into the breadboard, or J to plug it in.' : ''}`;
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
  svg.addEventListener('contextmenu', event => { if (draft && wire) { event.preventDefault(); drop(); } });
  svg.addEventListener('pointerleave', () => label(null));
  svg.addEventListener('wheel', () => label(null), { passive: true });

  function drop() {
    wire = null;
    rubber();
    ring();
    keys();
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
  function turn(times = 1) { if (chosen?.id && draft.turn(chosen.id, times)) changed(put(chosen.id, 'rotated')); }
  function plugIn() {
    if (!chosen?.id || isBreadboard(draft.part(chosen.id).type)) return;
    if (draft.plugIn(chosen.id)) changed(put(chosen.id, 'moved'));
    else says(draft.circuit.parts.some(({ type }) => isBreadboard(type)) ? `No free place on a breadboard for ${chosen.id}.` : 'Place a breadboard first.');
  }
  function double() {
    const id = chosen?.id && draft.copy(chosen.id);
    if (!id) return;
    changed(`${id} placed.`);
    choose({ id });
  }
  /** The colour of the chosen wire, or of the next ones. */
  function dye(n) {
    if (chosen?.wire !== undefined && !wire) { draft.paint(chosen.wire, WIRES[n]); changed(); one(); return; }
    colour = WIRES[n];
    rubber();
    says(`Wire colour: ${colour}.`);
  }
  function step(way) {
    if (!draft[way]()) return;
    chosen = null;
    changed(way === 'undo' ? 'Undo' : 'Redo');
    one();
  }
  $('d-undo').addEventListener('click', () => step('undo'));
  $('d-redo').addEventListener('click', () => step('redo'));
  $('d-turn').addEventListener('click', () => turn());
  $('d-remove').addEventListener('click', remove);
  $('d-done').addEventListener('click', () => finish());
  $('d-none').addEventListener('click', () => choose(null));
  $('d-copy').addEventListener('click', async () => says(await copied($('d-area').value) ? 'Code copied.' : 'Clipboard access denied.'));
  $('d-find').addEventListener('input', drawer);
  $('d-save').addEventListener('click', () => {
    const { name, bytes } = circuitFile(draft.circuit);
    handOut({ name, bytes }, 'text/plain');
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
    else if (key === 'escape') { if (wire) drop(); else choose(null); } else if (wire && key === 'backspace') {
      if (wire.points.length > 1) { wire.points.pop(); rubber(); } else drop();
    } else if (wire && key === '/') { wire.flip = !wire.flip; rubber(); } else if (/^[1-9]$/.test(key)) dye(Number(key) - 1);
    else if (key === 'delete' || key === 'backspace') remove();
    else if (key === 'r') turn(event.shiftKey ? 3 : 1);
    else if (key === 'j') plugIn();
    else if (key === 'd') double();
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
      says(`${parts[at].id}, ${entryOf(parts[at].type)?.name ?? parts[at].type}. Arrow keys move it, R rotates it, J plugs it in, Delete removes it.`);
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
  /** A model file came while drawing: it is kept with the circuit. */
  function modelsAdded() {
    modelled = true;
    one();
    store();
    says(`SPICE models: ${session.models().join(', ')}`);
  }
  return { active, open, finish, close, modelsAdded, circuit: () => draft?.circuit ?? null, project: () => (draft ? session.withCircuit(draft.circuit) : null) };
}
