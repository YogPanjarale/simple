// What feeds the circuit, and the panel of the supplies: a bench supply with its two settings, its
// readings and their curves; a battery, a USB port or a power adapter with what each of them has.

export const TYPES = [
  ['bench', 'Bench supply', 1],
  ['laptop', 'USB port, laptop', 0.5],
  ['usb', 'USB supply, no limit', null],
  ['adapter', 'Power adapter', 5],
  ['battery', 'Battery', null],
];
const nameOf = type => TYPES.find(([key]) => key === type)?.[1] ?? 'Ideal source';
const CELL = { mah: 2000, soc: 0.8 };

/** The supplies among the parts of the board. Those of a drawing are named after what they feed: `names` has `esp:supply`. */
export function suppliesOf(parts, names = {}) {
  const fed = new Map(Object.entries(names).filter(([id]) => id.endsWith(':supply')).map(([id, name]) => [name, id]));
  return Object.entries(parts).filter(([, state]) => (state.kind === 'source' || state.kind === 'battery') && !state.regulator)
    .map(([name, state]) => ({ name, id: fed.get(name) ?? name, title: fed.get(name)?.replace(/:supply$/, '') ?? name, type: state.kind === 'battery' ? 'battery' : state.type ?? '', on: state.on }))
    // What is not plugged in comes last.
    .sort((a, b) => Number(b.on !== false) - Number(a.on !== false));
}

const read = file => JSON.parse(new TextDecoder().decode(file.bytes));
const write = value => new TextEncoder().encode(JSON.stringify(value, null, 2));
const clean = object => Object.fromEntries(Object.entries(object).filter(([, value]) => value !== undefined && value !== null));

/** New settings of a board with another supply `{ type, volts, amps }` at this part. */
export function withSupplyAt(settings, id, { type, volts, amps }) {
  const at = (settings?.power ?? []).findIndex((entry, i, all) => entry.type && (entry.id ?? `PS${all.slice(0, i).filter(other => other.type).length + 1}`) === id);
  if (at >= 0 && type !== 'battery') return { ...settings, power: settings.power.map((entry, i) => (i === at ? clean({ ...entry, id, type, volts, amps }) : entry)) };
  const old = settings?.parts?.[id], { pins } = typeof old === 'object' ? old : {};
  const cell = volts > 2.4 && volts < 4.3 ? CELL : { v: volts };
  const part = type === 'battery' ? { kind: 'battery', ...cell } : { kind: 'source', type, v: volts, limit: amps };
  return { ...settings, parts: { ...settings?.parts, [id]: clean({ ...part, pins }) } };
}

/** The files of a drawing with another supply at this controller board or supply symbol. */
export function withSupplyIn(diagram, id, { type, volts, amps }) {
  const part = id.replace(/:supply$/, ''), set = clean({ power: type, powerVolts: volts === 5 || type === 'battery' ? null : String(volts), powerLimit: amps === undefined || amps === null ? null : String(amps) });
  const other = structuredClone(diagram), own = other.parts.find(each => each.id === part);
  if (own) {
    const { power, powerVolts, powerLimit, ...rest } = own.attrs ?? {};
    own.attrs = { ...rest, ...set };
  }
  return other;
}

/** The project file among these, changed. A project without one gets it. */
export function withSettings(files, change) {
  const at = files.find(({ name }) => name.split('/').pop() === 'project.json');
  const bytes = write(change(at ? read(at) : {}));
  return at ? files.map(file => (file === at ? { ...file, bytes } : file)) : [{ name: 'project.json', bytes }, ...files];
}

/** The last readings of a supply, for its curves. */
export function createTrace(most = 400) {
  let points = [];
  return {
    add(t, volts, amps) {
      if (points.length && t < points.at(-1)[0]) points = [];
      if (points.length && t === points.at(-1)[0]) return;
      points.push([t, volts, amps]);
      if (points.length > most) points.shift();
    },
    points: () => points,
    /** One curve as places between 0 and 1: `which` is 1 for volts and 2 for amperes. */
    curve(which, least) {
      if (points.length < 2) return { top: least, line: [] };
      const top = scale(Math.max(least, ...points.map(point => point[which]))), from = points[0][0], span = points.at(-1)[0] - from;
      return { top, line: points.map(point => [(point[0] - from) / span, Math.min(1, Math.max(0, point[which] / top))]) };
    },
  };
}

/** The next round number: 1, 2 or 5 times a power of ten. */
export function scale(value) {
  const ten = 10 ** Math.floor(Math.log10(value));
  return ten * [1, 2, 5, 10].find(step => step * ten >= value * 0.9999);
}

/** The panel. `send(id, action, value)` operates a supply, `keep(id, what)` stores its settings, `swap(id, what)` puts another in its place. */
// The seven bars of a digit, in a field of 12 by 20, and which of them each sign lights.
const BARS = { a: 'M3 1H9', b: 'M11 3V8.5', c: 'M11 11.5V17', d: 'M3 19H9', e: 'M1 11.5V17', f: 'M1 3V8.5', g: 'M3 10H9' };
const SIGNS = { 0: 'abcdef', 1: 'bc', 2: 'abged', 3: 'abgcd', 4: 'fgbc', 5: 'afgcd', 6: 'afgedc', 7: 'abc', 8: 'abcdefg', 9: 'abcdfg', '-': 'g' };

/** A number as a display shows it: the outlines of its lit and dark bars, its points and its width. */
export function display(text) {
  let lit = '', dark = '', points = '', x = 0;
  for (const sign of text) {
    if (sign === '.') { points += `M${x - 1} 19h.01`; x += 2; continue; }
    for (const [bar, way] of Object.entries(BARS)) {
      const at = way.replace(/^M(\d+)/, (_, from) => `M${Number(from) + x}`).replace(/H(\d+)/, (_, to) => `H${Number(to) + x}`);
      if (SIGNS[sign]?.includes(bar)) lit += at; else dark += at;
    }
    x += 16;
  }
  return { lit, dark, points, width: x - 3 };
}

export function createPower({ box, make, send, keep, swap }) {
  let shown = [];
  function field(row, label, unit, value, { max, min = 0, step = 0.01 }, set) {
    const line = make('label', label, row), input = make('input', '', line);
    Object.assign(input, { type: 'number', min, max, step, value: Number(value.toFixed(3)) });
    line.append(` ${unit}`);
    input.addEventListener('change', () => { if (input.checkValidity() && input.value !== '') set(Number(input.value)); else input.value = Number(value.toFixed(3)); });
    return input;
  }
  function panel({ id, name, title, type }, state) {
    const root = make('section', '', box), trace = createTrace();
    root.className = `supply ${type || 'ideal'}`;
    root.dataset.supply = id;
    root.setAttribute('aria-label', `Supply ${title}`);
    const now = { type, volts: state.volts, amps: state.limit };
    const head = make('div', '', root);
    head.className = 'head';
    make('b', title, head);
    const mode = make('span', '', head);
    mode.className = 'mode';
    const choice = make('select', '', head);
    choice.setAttribute('aria-label', `Type of supply ${title}`);
    if (!type) choice.append(new Option(nameOf(''), ''));
    choice.append(...TYPES.map(([key, words]) => new Option(words, key)));
    choice.value = type;
    choice.addEventListener('change', () => swap(id, { type: choice.value, volts: ['laptop', 'usb'].includes(choice.value) ? 5 : now.volts, amps: TYPES.find(([key]) => key === choice.value)[2] ?? undefined }));
    const meter = make('div', '', root);
    meter.className = 'meter';
    const volts = make('output', '', make('span', '', meter)), amps = make('output', '', make('span', '', meter));
    const digits = [volts, amps].map((output, i) => {
      const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
      svg.setAttribute('aria-hidden', 'true');
      const paths = ['dark', 'lit', 'points'].map(name => {
        const path = svg.appendChild(document.createElementNS(svg.namespaceURI, 'path'));
        path.setAttribute('class', name);
        return [name, path];
      });
      output.after(svg, 'VA'[i]);
      return text => {
        if (output.textContent === text) return;
        output.textContent = text;
        const shown = display(text);
        svg.setAttribute('viewBox', `-1 -1 ${shown.width + 2} 22`);
        for (const [name, path] of paths) path.setAttribute('d', shown[name]);
      };
    });
    const plot = make('canvas', '', root);
    Object.assign(plot, { width: 560, height: 180 });
    plot.setAttribute('role', 'img');
    const foot = make('div', '', root);
    foot.className = 'set';
    const out = make('button', '', foot);
    Object.assign(out, { type: 'button', className: 'b out' });
    out.addEventListener('click', () => send(id, out.getAttribute('aria-pressed') === 'true' ? 'off' : 'on'));
    if (type === 'bench') field(foot, 'Set', 'V', now.volts, { max: 60 }, value => { now.volts = value; send(id, 'volts', value); keep(id, now); });
    if (state.limit !== undefined) field(foot, 'Limit', 'A', now.amps, { min: 0.01, max: 100 }, value => { now.amps = value; send(id, 'limit', value); keep(id, now); });
    return {
      name, state,
      show(state, t) {
        // A battery and a USB port are plugged in, a supply is switched on.
        const plug = type === 'battery' || type === 'laptop' || type === 'usb';
        const word = plug ? (state.on ? 'Connected' : 'Disconnected') : state.on ? 'Output on' : 'Output off';
        root.classList.toggle('off', !state.on);
        if (out.textContent !== word) { out.textContent = word; out.setAttribute('aria-pressed', state.on); }
        const seen = state.output ?? state.volts;
        digits[0](Math.abs(seen) < 0.0005 ? '0.000' : seen.toFixed(3));
        digits[1](Math.abs(state.amps) < 0.00005 ? '0.0000' : state.amps.toFixed(4));
        const held = !state.on ? '' : type === 'battery' ? (state.soc === undefined ? '' : `${Math.round(state.soc * 100)} % charge`) : state.limit === undefined ? '' : state.limiting ? 'CC' : 'CV';
        if (mode.textContent !== held) {
          mode.textContent = held;
          mode.title = { CC: 'Constant current: the load is at the limit', CV: 'Constant voltage' }[held] ?? '';
          mode.classList.toggle('limit', held === 'CC');
          mode.classList.toggle('charge', held.endsWith('charge'));
        }
        trace.add(t, seen, state.amps);
        if (plot.offsetParent) curves(plot, trace);
      },
    };
  }
  return {
    clear() { shown = []; box.replaceChildren(); },
    /** Answers whether there is a supply to show. */
    opened(parts, names) {
      this.clear();
      shown = suppliesOf(parts, names).map(one => panel(one, parts[one.name]));
      this.show(parts, 0);
      return shown.length > 0;
    },
    show(parts, t) { for (const one of shown) if (parts[one.name]) one.show(parts[one.name], t); },
  };
}

function curves(canvas, trace) {
  const pen = canvas.getContext('2d'), { width, height } = canvas, style = getComputedStyle(canvas);
  pen.clearRect(0, 0, width, height);
  pen.strokeStyle = style.borderTopColor;
  pen.lineWidth = 1;
  pen.beginPath();
  for (let i = 1; i < 10; i++) { pen.moveTo((i * width) / 10, 0); pen.lineTo((i * width) / 10, height); }
  for (let i = 1; i < 4; i++) { pen.moveTo(0, (i * height) / 4); pen.lineTo(width, (i * height) / 4); }
  pen.stroke();
  pen.font = `20px ${style.fontFamily}`;
  const points = trace.points(), span = points.length > 1 ? points.at(-1)[0] - points[0][0] : 0;
  for (const [which, least, unit, colour, x] of [[1, 1, 'V', style.getPropertyValue('--volts'), 8], [2, 0.01, 'A', style.getPropertyValue('--amps'), 110]]) {
    const { top, line } = trace.curve(which, least);
    pen.strokeStyle = pen.fillStyle = colour;
    pen.lineWidth = 2.5;
    pen.beginPath();
    for (const [at, high] of line) pen.lineTo(at * width, height - 4 - high * (height - 34));
    pen.stroke();
    pen.fillText(`${Number(top.toPrecision(2))} ${unit}`, x, 20);
  }
  pen.fillStyle = style.color;
  pen.textAlign = 'right';
  pen.fillText(`${span.toPrecision(2)} s`, width - 8, 20);
  pen.textAlign = 'left';
}
