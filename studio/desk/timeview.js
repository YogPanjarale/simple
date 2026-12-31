// The time view of button presses: under the waveforms, and in the test script, where they can be moved.
import { remember, remembered } from './files.js';
import { added, createRecord, laneName, marks, moved, movedPoint, readScript, stepsPath, without, writeScript } from './timeline.js';
import { stepText } from '../steps.js';

const KEPT = 'simple-inputs', LANE = 24, LEFT = 96, TOP = 18;

/**
 * `functions()` are the presses this board knows, `script()` the open test script or null, `save(script)`
 * keeps another one with the project, `redraw()` draws the waveforms again.
 */
export function createTimeView({ $, make, functions, script, save, redraw }) {
  const svg = $('times'), inputs = $('inputs'), record = createRecord();
  let mode = ['blocks', 'lines', 'off'].includes(remembered(KEPT)) ? remembered(KEPT) : 'blocks';
  let model = null, chosen = null, dragged = null;

  function shape(name, attributes, parent, text) {
    const element = document.createElementNS('http://www.w3.org/2000/svg', name);
    for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, value);
    if (text !== undefined) element.textContent = text;
    return parent.appendChild(element);
  }

  function choose(next) {
    mode = next;
    remember(KEPT, mode);
    for (const button of document.querySelectorAll('[data-inputs]')) button.setAttribute('aria-pressed', button.dataset.inputs === (mode === 'off' && button.closest('#p-play') ? 'blocks' : mode));
    redraw();
    draw();
  }
  for (const button of document.querySelectorAll('[data-inputs]')) button.addEventListener('click', () => choose(button.dataset.inputs));

  /** Under the waveforms, on the same time axis. */
  function under(from, to) {
    const lanes = mode === 'off' || !(to > from) ? [] : record.shown(from, to);
    inputs.toggleAttribute('hidden', !lanes.length);
    inputs.replaceChildren();
    if (!lanes.length) return;
    const width = Math.max(100, inputs.parentElement.clientWidth), height = lanes.length * 20, x = share => share * width;
    inputs.setAttribute('viewBox', `0 0 ${width} ${height}`);
    inputs.style.setProperty('height', `${height}px`);
    lanes.forEach(({ name, spans }, i) => {
      const top = i * 20;
      shape('path', { class: 'rule', d: `M0 ${top + 19.5}H${width}` }, inputs);
      if (mode === 'lines') shape('path', { class: 'press-line', d: stepsPath(spans, x, top + 4, top + 16) }, inputs);
      else for (const [a, b] of spans) shape('rect', { class: 'press', x: x(a), y: top + 3, width: Math.max(2, x(b) - x(a)), height: 13, rx: 1.5 }, inputs);
      shape('text', { x: 4, y: top + 14 }, inputs, name);
    });
  }

  // ---- the test script

  const list = () => [...new Set(model.blocks.map(laneName))];
  const scale = () => { const end = Math.max(1_000_000, ...model.blocks.map(({ from, to }) => to ?? from), model.end) * 1.08, width = Math.max(260, svg.parentElement.clientWidth - 24); return { end, width, x: t => LEFT + (t / end) * (width - LEFT - 6) }; };
  function draw(view = dragged?.view) {
    if (!model || !svg.parentElement.clientWidth) return;
    const { end, width, x } = view ?? scale(), names = list(), lines = mode === 'lines', height = TOP + (names.length + 1) * LANE + 4, had = svg.contains(document.activeElement);
    svg.replaceChildren();
    svg.setAttribute('viewBox', `0 0 ${width} ${height}`);
    svg.style.setProperty('height', `${height}px`);
    for (const mark of marks(end)) {
      shape('path', { class: 'rule', d: `M${x(mark * 1e6)} ${TOP - 4}V${height}` }, svg);
      shape('text', { class: 'soft-ink', x: x(mark * 1e6), y: 11, 'text-anchor': 'middle' }, svg, `${mark} s`);
    }
    names.forEach((name, i) => {
      const top = TOP + i * LANE, mine = model.blocks.map((block, at) => [block, at]).filter(([block]) => laneName(block) === name);
      shape('text', { x: 2, y: top + 15 }, svg, name.length > 14 ? `${name.slice(0, 13)}…` : name);
      if (lines) shape('path', { class: 'press-line', d: stepsPath(mine.map(([{ from, to }]) => [from, to ?? end]).sort((a, b) => a[0] - b[0]), t => (t === 0 ? x(0) : t === 1 ? x(end) : x(t)), top + 3, top + 19) }, svg);
      for (const [block, at] of mine) {
        const last = block.to ?? end, group = shape('g', { class: `block${chosen === at ? ' chosen' : ''}${lines ? ' clear' : ''}`, tabindex: 0, role: 'button', 'data-block': at }, svg);
        group.setAttribute('aria-label', `${name}, at ${(block.from / 1e6).toFixed(2)} s, ${block.to === null ? 'stays down' : `for ${(last - block.from) / 1000} ms`}`);
        shape('title', {}, group, `${group.getAttribute('aria-label')}. Drag to move, drag the right end for the length.`);
        shape('rect', { class: 'press', x: x(block.from), y: top + 3, width: Math.max(4, x(last) - x(block.from)), height: 17, rx: 2 }, group);
        if (block.to !== null) shape('rect', { class: 'end', x: x(last) - 2, y: top + 1, width: 8, height: 21 }, group);
      }
    });
    const top = TOP + names.length * LANE;
    shape('text', { x: 2, y: top + 15 }, svg, 'Checks');
    const row = model.points.map((point, at) => [point, at]).sort((a, b) => a[0].t - b[0].t);
    row.forEach(([point, at], i) => {
      const check = 'expect' in point.step, group = shape('g', { class: `point${check ? ' check' : ''}`, tabindex: 0, role: 'button', 'data-point': at }, svg), words = stepText(point.step);
      group.setAttribute('aria-label', `${words}, at ${(point.t / 1e6).toFixed(2)} s`);
      shape('title', {}, group, words);
      shape('rect', { class: 'end', x: x(point.t) - 4, y: top, width: 10, height: 22 }, group);
      shape('path', { d: `M${x(point.t)} ${top + 2}V${top + 20}` }, group);
      const room = (row[i + 1] ? x(row[i + 1][0].t) : width) - x(point.t), most = Math.floor((room - 10) / 6.2), said = words.replace(/^(Check[^:]*|Do): /, '');
      if (most > 5) shape('text', { x: x(point.t) + 5, y: top + 15 }, group, said.length > most ? `${said.slice(0, most - 1)}…` : said);
    });
    $('press-gone').disabled = chosen === null;
    if (had && chosen !== null) svg.querySelector(`[data-block="${chosen}"]`)?.focus();
  }

  function keep() {
    const next = writeScript(script() ?? { name: 'Test', steps: [] }, model), block = chosen === null ? null : model.blocks[chosen];
    save(next);
    model = readScript(next);
    // The same press has another number after this.
    chosen = block ? model.blocks.findIndex(one => laneName(one) === laneName(block) && Math.abs(one.from - block.from) < 1000) : null;
    if (chosen === -1) chosen = null;
    draw(null);
  }

  svg.addEventListener('pointerdown', event => {
    const block = event.target.closest('[data-block]'), point = event.target.closest('[data-point]');
    if (event.button !== 0 || !(block || point)) return;
    event.preventDefault();
    chosen = block ? Number(block.dataset.block) : null;
    dragged = { start: event.clientX, model, view: scale(), at: chosen ?? Number(point.dataset.point), end: event.target.matches('.end'), block: Boolean(block) };
    svg.setPointerCapture(event.pointerId);
    draw();
    svg.querySelector(block ? `[data-block="${chosen}"]` : `[data-point="${dragged.at}"]`)?.focus();
  });
  svg.addEventListener('pointermove', event => {
    if (!dragged) return;
    const { view, at } = dragged, by = ((event.clientX - dragged.start) * view.end) / (view.width - LEFT - 6);
    // A click is not yet a move.
    if (!dragged.far && Math.abs(event.clientX - dragged.start) < 3) return;
    dragged.far = true;
    model = dragged.block ? moved(dragged.model, at, dragged.end ? 0 : by, by) : movedPoint(dragged.model, at, by);
    draw();
  });
  const drop = () => { const far = dragged?.far; dragged = null; if (far) keep(); };
  svg.addEventListener('pointerup', drop);
  svg.addEventListener('pointercancel', () => { if (dragged) { model = dragged.model; dragged = null; draw(); } });
  svg.addEventListener('focusin', event => { const block = event.target.closest('[data-block]'); if (block && chosen !== Number(block.dataset.block)) { chosen = Number(block.dataset.block); draw(); } });
  svg.addEventListener('keydown', event => {
    const point = event.target.closest('[data-point]');
    if (event.key === 'Delete' && !point) { event.preventDefault(); return gone(); }
    const by = { ArrowLeft: -1, ArrowRight: 1 }[event.key] * (event.ctrlKey ? 100_000 : 10_000);
    if (!by || (!point && chosen === null)) return;
    event.preventDefault();
    const at = point && point.dataset.point;
    model = point ? movedPoint(model, Number(at), by) : moved(model, chosen, event.shiftKey ? 0 : by, by);
    keep();
    if (point) svg.querySelector(`[data-point="${at}"]`)?.focus();
  });
  function gone() {
    if (chosen === null) return;
    model = without(model, chosen);
    chosen = null;
    keep();
    $('press-add').focus();
  }
  $('press-gone').addEventListener('click', gone);
  $('press-add').addEventListener('click', () => {
    const one = functions()[Number($('press-what').value)];
    if (!one) return;
    model = added(model ?? readScript({ steps: [] }), one);
    chosen = model.blocks.length - 1;
    keep();
  });
  addEventListener('resize', () => draw());

  choose(mode);
  return {
    under, draw: () => draw(),
    see: (t, states) => record.see(t, states),
    clear() { record.clear(); model = chosen = dragged = null; svg.replaceChildren(); inputs.replaceChildren(); inputs.setAttribute('hidden', ''); },
    opened() {
      model = readScript(script() ?? { steps: [] });
      const all = functions();
      $('press-what').replaceChildren(...all.map((one, i) => new Option(laneName({ part: one.part, value: one.value }), i)));
      $('press-tools').hidden = !all.length && !script();
      for (const id of ['press-what', 'press-add']) $(id).hidden = !all.length;
      draw();
    },
  };
}
