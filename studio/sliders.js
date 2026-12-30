// A slider for each value that a person sets on a part, below the drawing of a Wokwi project or of a board.

const make = (tag, text, parent) => {
  const element = document.createElement(tag);
  if (text) element.textContent = text;
  parent.append(element);
  return element;
};

/**
 * Adds one row to `parent`. `send(id, action, value)` operates the part. `powers` marks a value
 * that is felt by its power of ten, and `step` then counts decades. Answers the `row` and
 * `show(value)`, which takes a value that the board or a run-through changed.
 */
export function addSlider(parent, { id, do: action, label, min, max, step, unit, value, powers }, send) {
  // The place of the handle for a value, and back.
  const place = powers ? v => Math.log10(Math.max(min, v)) : v => v;
  const worth = powers ? at => Number((10 ** at).toPrecision(2)) : Number;
  // A charge that drains has more digits than anyone reads.
  const digits = String(step).split('.')[1]?.length ?? 0;
  const tidy = v => Number(powers ? v.toPrecision(6) : v.toFixed(digits));
  const words = v => `${v} ${unit}`.trim();
  const row = make('label', '', parent);
  make('span', `${id}, ${label}`, row);
  const input = make('input', '', row);
  Object.assign(input, { type: 'range', min: place(min), max: place(max), step, value: place(value) });
  const read = make('output', '', row);
  const say = v => {
    read.textContent = words(v);
    // The place of a logarithmic handle is not the value.
    input.setAttribute('aria-valuetext', words(v));
  };
  say(tidy(value));
  let waiting = false, held = false;
  // Not every browser gives the focus to a slider that a finger moves.
  input.addEventListener('pointerdown', () => { held = true; });
  for (const name of ['pointerup', 'pointercancel']) input.addEventListener(name, () => { held = false; });
  input.addEventListener('input', () => {
    say(worth(input.value));
    // The hand is faster than the board: one value per picture is enough.
    if (waiting) return;
    waiting = true;
    requestAnimationFrame(() => { waiting = false; send(id, action, worth(input.value)); });
  });
  return {
    row,
    show(now) {
      // Not while the slider is in use.
      if (!Number.isFinite(now) || waiting || held || document.activeElement === input) return;
      input.value = place(now);
      say(tidy(now));
    },
  };
}

/** The controls that the engine names in the states of a board's parts, as `addSlider` takes them. */
export function controlsOf(states) {
  return Object.entries(states).flatMap(([id, state]) => (state.controls ?? []).map(control => ({ ...control, id })));
}
