// The start menu: own files, the last projects, the search for a part, examples with their pictures.
import { drawBench } from '../bench.js';
import { PROJECTS } from '../projects.js';
import { readDiagram } from '../wokwi.js';
import { freeName, isDrawn, lookUp, withRecent } from './arrive.js';
import { keepRecent, keptRecent } from './files.js';

/** The examples that are shown with a picture, one of each kind. */
const SHOWN = [
  ['mistake', 'LED overcurrent', 'ESP32-C3, 2 LEDs, limit check'],
  ['lock', 'Keypad lock', 'Keypad, servo'],
  ['parking', 'Distance alarm', 'Ultrasonic, LEDs, buzzer'],
  ['tilt', 'Tilt display', 'Motion sensor, display'],
  ['climate', 'Climate monitor', 'Temperature sensor, LED'],
  ['remote', 'Remote motor', 'IR remote, motor driver'],
  ['theremin', 'Distance to sound', 'Laser distance, amplifier, speaker'],
];
const MOST = 8;

/** `before()` is called before another project is opened. */
export function createStart({ $, make, session, body, before }) {
  const { now } = session, panel = $('library'), button = $('project'), behind = [body.querySelector('main')];
  let recent = [], known = null, went = false, drawn = false;

  function open() {
    if (!panel.hidden) return;
    went = now.running;
    if (went) session.pause();
    panel.hidden = false;
    button.setAttribute('aria-expanded', 'true');
    for (const element of behind) element.inert = true;
    $('library-shut').hidden = !now.project;
    for (const item of panel.querySelectorAll('[data-id]')) item.setAttribute('aria-current', item.dataset.id === now.project?.id);
    list();
    pictures();
    $('h-library').focus();
  }
  function shut(goOn = false) {
    if (panel.hidden) return;
    panel.hidden = true;
    button.setAttribute('aria-expanded', 'false');
    for (const element of behind) element.inert = false;
    if (goOn && went) session.run();
    went = false;
  }
  const back = () => { if (now.project) { shut(true); button.focus(); } };
  function choose(project) {
    before();
    shut();
    if (project.id === 'own') session.again(project);
    else session.choose(project);
    $('go').focus();
  }

  button.addEventListener('click', () => { if (panel.hidden) open(); else back(); });
  $('library-shut').addEventListener('click', back);
  addEventListener('keydown', event => { if (event.key === 'Escape' && !panel.hidden) back(); });

  function row(parent, name, note, act) {
    const item = make('li', '', parent), choice = make('button', '', item);
    choice.type = 'button';
    make('b', name, choice);
    make('small', note, choice);
    choice.addEventListener('click', act);
    return choice;
  }

  function list() {
    $('recent').replaceChildren();
    const day = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
    for (const old of recent) {
      const example = PROJECTS.find(({ id }) => id === old.id);
      if (example) row($('recent'), example.name, 'example', () => choose(example));
      else if (old.given) {
        const choice = row($('recent'), old.name, `${isDrawn(old) ? 'drawn here' : 'your files'}, as of ${day.format(old.when)}`, () => choose(old));
        if (isDrawn(old)) gone(choice.parentElement, old);
      }
    }
    $('no-recent').hidden = $('recent').childElementCount > 0;
    $('forget').hidden = recent.every(isDrawn);
  }
  /** A drawing may be nowhere else: it goes only by its own button, pressed twice. */
  function gone(item, old) {
    const button = make('button', 'Delete', item);
    button.type = 'button';
    button.className = 'b gone';
    button.setAttribute('aria-label', `Delete ${old.name}`);
    let sure = false;
    button.addEventListener('blur', () => { sure = false; button.textContent = 'Delete'; });
    button.addEventListener('click', () => {
      if (!sure) { sure = true; button.textContent = 'Really delete?'; button.setAttribute('aria-label', `Really delete ${old.name}?`); return; }
      write(kept => kept.filter(({ id, name }) => id !== old.id || name !== old.name));
      $('h-library').focus();
    });
  }
  $('forget').addEventListener('click', () => { write(kept => kept.filter(isDrawn)); $('h-library').focus(); });

  /** Changes the list as it is now: another window may have written to it. */
  let writing = Promise.resolve();
  function write(act) {
    recent = act(recent);
    list();
    writing = writing.then(async () => {
      const kept = await keptRecent();
      if (!kept) return;
      recent = act(kept);
      await keepRecent(recent);
      if (!panel.hidden) list();
    });
    return writing;
  }

  // Drawn from the examples themselves, the first time the menu opens.
  async function pictures() {
    if (drawn) return;
    drawn = true;
    await Promise.all(SHOWN.map(async ([id, kind, line]) => {
      const project = PROJECTS.find(each => each.id === id);
      const choice = make('button', '', make('li', '', $('pictures')));
      choice.type = 'button';
      choice.dataset.id = id;
      const view = make('span', '', choice), words = make('span', '', choice);
      view.className = 'drawing';
      view.inert = true;
      words.className = 'words';
      make('small', kind, words);
      make('b', project.name, words);
      make('small', line, words);
      choice.addEventListener('click', () => choose(project));
      try {
        const file = await fetch(project.files.find(name => name.endsWith('diagram.json')));
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        svg.setAttribute('class', 'picture bench');
        svg.setAttribute('aria-hidden', 'true');
        drawBench(svg, readDiagram(await file.text()), () => {});
        view.append(svg);
      } catch { /* The example can be opened without its picture. */ }
    }));
  }
  for (const project of PROJECTS) row($('projects'), project.name, project.chip + (project.needsRom ? ', needs the start file' : ''), () => choose(project)).dataset.id = project.id;

  $('part').addEventListener('input', async () => {
    known ??= fetch('desk/known.json').then(answer => answer.json());
    const parts = await known, typed = $('part').value.trim(), found = lookUp(parts, typed);
    $('part-list').replaceChildren(...found.slice(0, MOST).map(([name, kind]) => {
      const item = make('li');
      make('b', name, item);
      make('small', kind, item);
      return item;
    }));
    $('part-says').textContent = typed.length < 2 ? ''
      : !found.length ? `"${typed}" is not known. A circuit with it opens and runs all the same: this part does nothing, and SIMPLE says so.`
        : found.length > MOST ? `Yes: ${found.length} names fit. The first ${MOST}:` : 'Yes:';
  });

  const loading = keptRecent().then(kept => { recent = kept ?? []; if (!panel.hidden) list(); });
  return {
    open, shut,
    /** Remembers what was opened. `was` is the name that a drawing had until now. */
    async opened(project, was = null) {
      await loading;
      const when = Date.now();
      return write(kept => withRecent(was === null ? kept : kept.filter(({ id, name }) => id !== 'own' || name !== was), project, when));
    },
    /** A name that no other project of the person has. */
    async free(name) { await loading; return freeName(recent, name); },
  };
}
