// The tour as a strip above the circuit: it takes its own room and covers nothing.
import { STEPS, next, tick } from './tour.js';

/** `look()` answers what can be seen of the page, as tour.js takes it. */
export function createTour({ $, make, look, opener }) {
  const panel = $('tour');
  let done = [], picked = null, timer = null;

  const items = STEPS.map((step, i) => {
    const button = make('button', '', make('li', '', $('tour-steps')));
    button.type = 'button';
    button.addEventListener('click', () => { picked = i; paint(); });
    return button;
  });

  function paint() {
    const now = next(done), at = picked ?? now;
    items.forEach((button, i) => {
      const is = done.includes(STEPS[i].id);
      button.textContent = is ? '✓' : String(i + 1);
      button.classList.toggle('done', is);
      button.setAttribute('aria-label', `Step ${i + 1}: ${STEPS[i].title}${is ? ', done' : ''}`);
      button.setAttribute('aria-current', i === at ? 'step' : 'false');
    });
    const words = at === null ? `All ${STEPS.length} steps done.` : `${at + 1}/${STEPS.length} ${STEPS[at].title}${done.includes(STEPS[at].id) ? ' (done)' : ''}. ${STEPS[at].how}`;
    // Said only when it is new, or a screen reader repeats it.
    if ($('tour-text').textContent !== words) $('tour-text').textContent = words;
  }
  function update() {
    const after = tick(done, look());
    if (after.length === done.length) return;
    done = after;
    picked = null;
    paint();
  }
  // What a press did is there only after it.
  const soon = () => setTimeout(update);

  function open() {
    if (panel.hidden) {
      panel.hidden = false;
      done = [];
      picked = null;
      paint();
      timer = setInterval(update, 300);
      for (const name of ['pointerup', 'keyup', 'click']) addEventListener(name, soon, true);
    }
    $('h-tour').focus();
  }
  function shut() {
    if (panel.hidden) return;
    panel.hidden = true;
    clearInterval(timer);
    for (const name of ['pointerup', 'keyup', 'click']) removeEventListener(name, soon, true);
    opener.focus();
  }
  $('tour-shut').addEventListener('click', shut);
  panel.addEventListener('keydown', event => { if (event.key === 'Escape') { event.stopPropagation(); shut(); } });
  return { open, shut, isOpen: () => !panel.hidden };
}
