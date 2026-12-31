// The measuring tools: oscilloscope, logic analyser and bus reader, on the same probes.
import { remember, remembered } from './files.js';
import { BAUDS, CAN_BAUDS, BUSES, BUS_HEAD, LINES, PROBES, SPANS, against, busRow, busSays, endNets, guess, lanePath, linePath, measured, netList, reading, referenceSays, scale, timeOf } from './probes.js';

const WIDTH = 1000, COLUMNS = 500;
const KEPT = 'simple-probes';

/** `unit()` is the size of a mark in the drawing, `count()` the number of violations. The rest are the page's own helpers. */
export function createMeasure({ $, make, shape, session, svg, body, unit, count, beneath }) {
  const { now } = session, plot = $('plot');
  let nets = [], netAt = () => null, asking = false, again = false, placing = false, picture = null;
  /** `{ net, drawn }`: drawn by the oscilloscope or not. */
  let probes = [], colours = new Map();
  let kit = 'scope', span = 0.01, trigger = '', until = null, pointer = null, fixed = null;
  /** A run to compare with: its picture, and how it was taken. It outlives a reset and a changed value, not another project. */
  let reference = null;
  let bus = { kind: 'i2c', lines: {} };

  const name = net => nets.find(entry => entry.net === net)?.name ?? net;
  const visible = () => (body.classList.contains('simple') ? body.classList.contains('with-measure') : body.dataset.tab === 'measure');
  /** A net keeps its colour as long as its probe is there. */
  function colour(net) {
    if (!colours.has(net)) colours.set(net, [...Array(PROBES).keys()].find(i => ![...colours.values()].includes(i)) ?? 0);
    return colours.get(net);
  }

  /* What is kept for each project in this browser */
  const id = () => (now.project?.id === 'own' ? `own ${now.project.name}` : now.project?.id);
  function all() { try { return JSON.parse(remembered(KEPT)) ?? {}; } catch { return {}; } }
  function keep() {
    const { [id()]: _, ...others } = all();
    // The last twenty projects are enough.
    remember(KEPT, JSON.stringify(Object.fromEntries([...Object.entries(others).slice(-19), [id(), { probes, kit, span, trigger, bus }]])));
  }

  /** The probes and the bus as a circuit file names them. */
  function tools() {
    const wires = now.diagram?.wires ?? [], ends = [...Object.keys(now.describe?.imported?.nets ?? {}), ...wires.flatMap(({ from, to }) => [from, to])].filter(end => !end.startsWith('$'));
    const endOf = net => (net ? ends.find(end => netAt(end) === net) : null), pins = probes.map(({ net }) => endOf(net)).filter(Boolean);
    const lines = Object.fromEntries(Object.entries(bus.lines).map(([line, net]) => [line, endOf(net)]).filter(([, end]) => end));
    const used = kit === 'bus' && Object.keys(lines).length > 0;
    return [...(pins.length ? [{ tool: 'scope', pins }] : []), ...(used ? [{ tool: bus.kind, lines: { ...lines, ...(bus.baud && { baud: bus.baud }), ...(bus.mode && { mode: bus.mode }) } }] : [])];
  }

  /** `tools` are those that a circuit file asks for. */
  function opened(names, tools = []) {
    nets = netList(now.describe, names, now.diagram ? now.describe.imported.nets : null);
    netAt = now.diagram ? endNets(now.diagram, now.describe.imported.nets) : () => null;
    for (const item of svg.querySelectorAll('[data-end]')) {
      const net = netAt(item.dataset.end);
      if (net) item.dataset.net = net;
    }
    if (reference?.id !== id()) reference = null;
    const kept = all()[id()] ?? {}, known = net => nets.some(entry => entry.net === net);
    probes = (kept.probes ?? []).filter(({ net }) => known(net));
    if (!kept.probes) for (const { tool, pins = [] } of tools) if (tool === 'scope') for (const pin of pins) { const net = netAt(pin); if (net && !probes.some(probe => probe.net === net)) probes.push({ net, drawn: probes.length < LINES }); }
    colours = new Map();
    probes.forEach(({ net }) => colour(net));
    kit = kept.kit ?? 'scope';
    span = SPANS.includes(kept.span) ? kept.span : 0.01;
    trigger = kept.trigger ?? '';
    const kind = BUSES[kept.bus?.kind] ? kept.bus.kind : 'i2c';
    bus = { kind, baud: kept.bus?.baud, mode: kept.bus?.mode, lines: guess(kind, nets) };
    const asked = !kept.bus && tools.find(({ tool }) => BUSES[tool]);
    if (asked) bus = { kind: asked.tool, baud: asked.lines.baud, mode: asked.lines.mode, lines: Object.fromEntries(BUSES[asked.tool].map(([line]) => [line, asked.lines[line] ? netAt(asked.lines[line]) ?? '' : ''])) };
    for (const [line, net] of Object.entries(kept.bus?.lines ?? {})) if (!net || known(net)) bus.lines[line] = net;
    $('span').value = span;
    $('put-at').replaceChildren(new Option('or choose here', ''), ...nets.map(({ net, name, also }) => new Option(also ? `${name} (${also})` : name, net)));
    list();
    busForm();
    choose(kit);
    connect();
  }

  function cleared() {
    nets = [];
    picture = until = pointer = fixed = null;
    stop();
    plot.replaceChildren();
    $('reading').textContent = '';
    beneath(0, 0);
    compare();
    $('bus-rows').replaceChildren();
  }

  /** Tells the engine where the probes are; it keeps what they have seen. */
  function connect() {
    if (!now.open) return;
    const wanted = new Set(probes.map(({ net }) => net));
    if (kit === 'bus') for (const net of Object.values(bus.lines)) if (net) wanted.add(net);
    session.measure({ do: 'probe', nets: [...wanted] }).then(show, () => {});
  }

  /* The probes */

  function list() {
    $('probes').replaceChildren(...probes.map((probe, i) => {
      const item = make('li'), label = make('label', '', item), box = make('input', '', label);
      item.className = `line-${colour(probe.net)}`;
      box.type = 'checkbox';
      box.checked = probe.drawn;
      box.title = 'Show trace';
      box.setAttribute('aria-label', `Show ${name(probe.net)} in the oscilloscope`);
      box.addEventListener('change', () => {
        probe.drawn = box.checked && probes.filter(({ drawn }) => drawn).length < LINES;
        box.checked = probe.drawn;
        change();
      });
      make('b', name(probe.net), label);
      const gone = make('button', '✕', item);
      gone.type = 'button';
      gone.className = 'x';
      gone.setAttribute('aria-label', `Remove probe from ${name(probe.net)}`);
      gone.addEventListener('click', () => { probes.splice(i, 1); colours.delete(probe.net); change(); $('put').focus(); });
      make('small', '', item);
      make('small', '', item).className = 'ref';
      return item;
    }));
    $('put').disabled = probes.length >= PROBES;
    $('put-at').disabled = probes.length >= PROBES;
    const old = trigger;
    $('trigger').replaceChildren(new Option('no edge', ''), ...probes.flatMap(({ net }) => [new Option(`${name(net)} rising`, `+${net}`), new Option(`${name(net)} falling`, `-${net}`)]));
    trigger = [...$('trigger').options].some(({ value }) => value === old) ? old : '';
    $('trigger').value = trigger;
    mark();
  }
  function change() {
    list();
    keep();
    connect();
  }
  function put(net) {
    if (!net || probes.length >= PROBES || probes.some(probe => probe.net === net)) return;
    probes.push({ net, drawn: probes.filter(({ drawn }) => drawn).length < LINES });
    if (!trigger && probes.length === 1) {
      colour(net);
      trigger = `+${net}`;
      $('trigger').add(new Option('', trigger));
    }
    change();
  }

  /** A flag in the drawing at each probe. */
  function mark() {
    for (const old of svg.querySelectorAll('.probe')) old.remove();
    if (!visible()) return;
    for (const { net } of probes) {
      const items = [...svg.querySelectorAll('[data-net]')].filter(item => item.dataset.net === net);
      const item = items.find(item => item.matches('.pin')) ?? items[0];
      if (!item) continue;
      // A pin is only shown while a probe is being put; it has no box on the screen otherwise.
      const box = item.getBoundingClientRect();
      const at = item.matches('.pin') ? { x: item.getAttribute('cx'), y: item.getAttribute('cy') } : new DOMPoint(box.x + box.width / 2, box.y + box.height / 2).matrixTransform(svg.getScreenCTM().inverse());
      const flag = shape('g', { class: `probe line-${colour(net)}`, transform: `translate(${at.x} ${at.y}) scale(${unit()})` });
      shape('path', { d: 'M0 0L6 -12L13 -19L19 -13L12 -6Z' }, flag);
      shape('circle', { r: 3.4 }, flag);
    }
  }

  function begin() {
    placing = true;
    svg.classList.add('placing');
    $('placing').hidden = false;
    $('put').setAttribute('aria-pressed', 'true');
  }
  function stop() {
    placing = false;
    svg.classList.remove('placing');
    $('placing').hidden = true;
    $('put').setAttribute('aria-pressed', 'false');
  }
  /** The net under the pointer, or very near to it: wires are thin. */
  function under({ clientX, clientY }) {
    for (const far of [0, 4, 9]) {
      for (const [x, y] of far ? [[1, 0], [-1, 0], [0, 1], [0, -1], [0.7, 0.7], [-0.7, 0.7], [0.7, -0.7], [-0.7, -0.7]] : [[0, 0]]) {
        const hit = document.elementsFromPoint(clientX + x * far, clientY + y * far).map(item => item.closest('[data-net]')).find(item => item && svg.contains(item));
        if (hit) return hit.dataset.net;
      }
    }
    return null;
  }
  // First of all: a button under the probe must not be pressed.
  svg.addEventListener('pointerdown', event => {
    if (!placing || event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    const net = under(event);
    if (!net) return;
    stop();
    put(net);
  }, true);
  svg.addEventListener('click', event => { if (placing) event.stopPropagation(); }, true);
  $('put').addEventListener('click', () => (placing ? stop() : begin()));
  $('placing-stop').addEventListener('click', () => { stop(); $('put').focus(); });
  addEventListener('keydown', event => { if (placing && event.key === 'Escape') { stop(); $('put').focus(); } });
  $('put-at').addEventListener('change', () => { put($('put-at').value); $('put-at').value = ''; });

  /* The picture */

  /** Asks for a new picture, one question at a time. */
  async function show() {
    if (!now.open || !visible()) return;
    if (asking) { again = true; return; }
    asking = true;
    const { describe } = now;
    try {
      if (kit === 'bus') {
        const needed = BUSES[bus.kind].filter(([, , maybe]) => !maybe).map(([line]) => line);
        const ready = needed.every(line => bus.lines[line]) && (bus.kind !== 'spi' || bus.lines.out || bus.lines.back);
        const answer = ready ? await session.measure({ do: 'listen', bus: { kind: bus.kind, baud: bus.baud, mode: bus.mode, ...bus.lines } }) : null;
        if (describe === now.describe && kit === 'bus') busList(answer);
      } else {
        const edge = trigger && { net: trigger.slice(1), rising: trigger[0] === '+' };
        const command = { do: 'look', seconds: span, columns: COLUMNS };
        if (until !== null) command.until = until; else if (edge) command.trigger = edge;
        const answer = await session.measure(command);
        if (describe === now.describe && kit !== 'bus') { picture = answer; draw(); }
      }
    } catch { /* The probe was taken away meanwhile. */ }
    asking = false;
    if (again) { again = false; show(); }
  }
  // An answer that will never come must not block the next board.
  const free = () => { asking = again = false; };

  function draw() {
    plot.replaceChildren();
    if (!picture) return;
    // First, as it takes room from the waveforms.
    beneath(picture.from, picture.to);
    const box = plot.getBoundingClientRect(), height = Math.max(60, Math.round(WIDTH * box.height / Math.max(1, box.width))), text = WIDTH / Math.max(1, box.width);
    plot.setAttribute('viewBox', `0 0 ${WIDTH} ${height}`);
    const drawn = ({ tracks }) => probes.map(probe => ({ ...probe, ...tracks.find(({ net }) => net === probe.net) })).filter(track => track.spans && (kit === 'logic' || track.drawn));
    const tracks = drawn(picture), over = reference?.span === span && reference.trigger === trigger ? drawn(reference.picture) : [];
    for (let i = 1; i < 10; i++) shape('path', { class: 'rule', d: `M${i * WIDTH / 10} 0V${height}` }, plot);
    if (kit === 'scope') {
      const { low, high, step } = scale([...tracks, ...over]), y = volts => 6 + (high - volts) / (high - low) * (height - 12);
      const marks = [];
      for (let volts = low; volts <= high + 1e-9; volts += step) marks.push(volts);
      for (const volts of marks) shape('path', { class: volts ? 'rule' : 'rule zero', d: `M0 ${y(volts)}H${WIDTH}` }, plot);
      for (const track of over) shape('path', { class: `trace ref line-${colour(track.net)}`, d: linePath(track.spans, COLUMNS, WIDTH, y) }, plot);
      for (const track of tracks) shape('path', { class: `trace line-${colour(track.net)}`, d: linePath(track.spans, COLUMNS, WIDTH, y) }, plot);
      for (const volts of marks) {
        shape('text', { x: 4, y: Math.min(height - 3, Math.max(13 * text, y(volts) - 3)), 'font-size': 12 * text }, plot).textContent = `${Number(volts.toFixed(2))} V`;
      }
    } else {
      const lane = height / Math.max(1, tracks.length);
      tracks.forEach((track, i) => {
        const room = Math.min(9, lane / 5), before = over.find(({ net }) => net === track.net);
        if (before) shape('path', { class: `trace ref line-${colour(track.net)}`, d: lanePath(before, COLUMNS, WIDTH, i * lane + room, lane - 2 * room) }, plot);
        shape('path', { class: 'rule', d: `M0 ${(i + 1) * lane}H${WIDTH}` }, plot);
        shape('path', { class: `trace line-${colour(track.net)}`, d: lanePath(track, COLUMNS, WIDTH, i * lane + room, lane - 2 * room) }, plot);
      });
    }
    if (picture.trigger !== null) shape('path', { class: 'hit', d: `M${WIDTH / 4} 0V${height}` }, plot);
    probes.forEach(({ net }, i) => {
      const of = one => one.tracks.find(track => track.net === net)?.measure, item = $('probes').children[i];
      const put = (cell, words) => { if (cell && cell.textContent !== words) cell.textContent = words; };
      put(item?.querySelector('small'), measured(of(picture)));
      put(item?.querySelector('.ref'), reference ? against(of(picture), of(reference.picture)) : '');
    });
    compare();
    cursor(tracks, over, height);
  }

  function compare() {
    $('reference').textContent = reference ? 'Clear reference' : 'Set reference';
    $('reference').disabled = !reference && !(picture?.tracks.length && now.view.t);
    $('reference-says').hidden = !reference;
    const words = reference ? referenceSays(reference, { span, trigger, count: count() }) : '';
    if ($('reference-says').textContent !== words) $('reference-says').textContent = words;
  }
  $('reference').addEventListener('click', () => {
    const values = [...now.project?.changes ?? []].map(([part, { value }]) => `${part} = ${value}`).join(', ');
    reference = reference ? null : { id: id(), picture, span, trigger, values, t: picture.to, count: count() };
    draw();
  });

  function cursor(tracks, over, height) {
    const at = pointer ?? fixed, line = (share, kind) => shape('path', { class: `cursor ${kind}`, d: `M${share * WIDTH} 0V${height}` }, plot);
    const { from, to, trigger: hit } = picture, time = share => from + share * (to - from);
    if (fixed !== null) line(fixed, 'fixed');
    if (at === null) {
      const wait = trigger && until === null && hit === null && now.running ? ' No trigger; newest data shown.' : '';
      $('reading').textContent = probes.length ? `Span ${timeOf(span)}, end t = ${to.toFixed(6)} s.${wait}` : 'No probes. Add one to a pin or net, then run.';
      return;
    }
    line(at, '');
    const zero = pointer !== null && fixed !== null ? time(fixed) : hit ?? from, words = pointer !== null && fixed !== null ? 'after the marker' : hit !== null ? 'after the edge' : 'after the left edge';
    const values = tracks.map(track => {
      const before = over.find(({ net }) => net === track.net), say = one => reading(one, at, COLUMNS, kit === 'logic'), old = before && say(before);
      return say(track) && `${name(track.net)} ${say(track)}${old ? ` (ref ${old})` : ''}`;
    }).filter(Boolean);
    $('reading').textContent = `${timeOf(time(at) - zero)} ${words}: ${values.join(', ') || '-'}`;
  }
  const share = event => { const box = plot.getBoundingClientRect(); return Math.min(0.9999, Math.max(0, (event.clientX - box.left) / box.width)); };
  plot.addEventListener('pointermove', event => { pointer = share(event); draw(); });
  plot.addEventListener('pointerleave', () => { pointer = null; draw(); });
  plot.addEventListener('click', event => { fixed = fixed === null ? share(event) : null; draw(); });
  plot.addEventListener('keydown', event => {
    const step = { ArrowLeft: -0.01, ArrowRight: 0.01, PageUp: -0.1, PageDown: 0.1 }[event.key];
    if (event.key === 'Enter') fixed = fixed === null ? pointer ?? 0.25 : null;
    else if (step) pointer = Math.min(0.9999, Math.max(0, (pointer ?? fixed ?? 0.25) + step));
    else return;
    event.preventDefault();
    draw();
  });
  plot.addEventListener('blur', () => { pointer = null; draw(); });

  /** While it is paused the record can be walked through. */
  function walk(way) {
    if (!picture) return;
    until = Math.min(Math.max(span, (until ?? picture.to) + way * span / 2), picture.now);
    show();
  }
  $('earlier').addEventListener('click', () => walk(-1));
  $('later').addEventListener('click', () => walk(1));

  $('span').replaceChildren(...SPANS.map(seconds => new Option(timeOf(seconds), seconds)));
  $('span').addEventListener('change', () => {
    // What was in the middle stays there.
    if (until !== null) until = Math.max(Number($('span').value), until - span / 2 + Number($('span').value) / 2);
    span = Number($('span').value);
    keep();
    show();
  });
  $('trigger').addEventListener('change', () => { trigger = $('trigger').value; until = null; keep(); show(); });
  $('save-vcd').addEventListener('click', async () => {
    const text = await session.measure({ do: 'vcd' }), link = document.createElement('a');
    link.href = URL.createObjectURL(new Blob([text], { type: 'text/plain' }));
    link.download = 'signals.vcd';
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  });

  /* The bus */

  function busForm() {
    $('bus-kind').value = $('bus-box').dataset.kind = bus.kind;
    const choices = maybe => [new Option(maybe ? 'none' : 'choose', ''), ...nets.map(({ net, name, also }) => new Option(also ? `${name} (${also})` : name, net))];
    $('bus-lines').replaceChildren(...BUSES[bus.kind].map(([line, words, maybe]) => {
      const label = make('label', `${words} `), select = make('select', '', label);
      select.replaceChildren(...choices(maybe));
      select.value = bus.lines[line] ?? '';
      select.addEventListener('change', () => { bus.lines[line] = select.value; keep(); connect(); });
      return label;
    }));
    if (bus.kind === 'serial' || bus.kind === 'can') {
      const label = make('label', 'Baud ', $('bus-lines')), select = make('select', '', label);
      select.replaceChildren(new Option('auto', ''), ...(bus.kind === 'can' ? CAN_BAUDS : BAUDS).map(baud => new Option(`${baud} baud`, baud)));
      select.value = bus.baud ?? '';
      select.addEventListener('change', () => { bus.baud = Number(select.value) || undefined; keep(); show(); });
    }
    if (bus.kind === 'spi') {
      const label = make('label', 'Mode ', $('bus-lines')), select = make('select', '', label);
      select.replaceChildren(...[0, 1, 2, 3].map(mode => new Option(mode, mode)));
      select.value = bus.mode ?? 0;
      select.addEventListener('change', () => { bus.mode = Number(select.value); keep(); show(); });
    }
    $('bus-head').replaceChildren(...BUS_HEAD[bus.kind].map(words => make('th', words)));
  }
  $('bus-kind').addEventListener('change', () => {
    const kind = $('bus-kind').value;
    bus = { kind, lines: guess(kind, nets) };
    $('bus-rows').replaceChildren();
    busForm();
    keep();
    connect();
  });

  let shownRows = '';
  function busList(answer) {
    const words = answer ? busSays(bus.kind, answer, now.view.t > 0) : 'Assign the bus signals.';
    if ($('bus-says').textContent !== words) $('bus-says').textContent = words;
    const rows = (answer?.messages ?? []).slice(-200), key = JSON.stringify([bus.kind, rows.length, rows[0]?.from, rows.at(-1)]);
    if (key === shownRows && $('bus-rows').childElementCount) return;
    shownRows = key;
    const scroll = $('bus-scroll'), end = scroll.scrollTop + scroll.clientHeight >= scroll.scrollHeight - 4;
    $('bus-rows').replaceChildren(...rows.map(message => {
      const row = make('tr');
      row.classList.toggle('wrong', Boolean(message.trouble) || message.answered[0] === false);
      for (const words of busRow(bus.kind, message)) make('td', words, row);
      return row;
    }));
    // Follow the newest only while the reader is there.
    if (end) scroll.scrollTop = scroll.scrollHeight;
  }

  function choose(wanted) {
    kit = wanted;
    for (const button of document.querySelectorAll('[data-kit]')) button.setAttribute('aria-pressed', button.dataset.kit === kit);
    $('timing').hidden = $('plot-box').hidden = $('probes-box').hidden = kit === 'bus';
    $('bus-form').hidden = $('bus-box').hidden = kit !== 'bus';
    $('p-measure').dataset.kit = kit;
    changed();
  }
  for (const button of document.querySelectorAll('[data-kit]')) button.addEventListener('click', () => { choose(button.dataset.kit); keep(); connect(); });

  function changed() {
    if (now.running) until = null;
    if (!now.open) free();
    $('walk').hidden = now.running || !now.view.t;
    $('save-vcd').hidden = kit !== 'logic';
  }

  addEventListener('resize', () => { if (visible()) draw(); });
  return { opened, tools, cleared, changed, mark, shown: () => { if (now.running || !picture) show(); }, redraw: draw, show: () => { mark(); if (!visible()) stop(); show(); } };
}
