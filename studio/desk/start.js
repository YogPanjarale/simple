// The start menu: own files, the last projects, the search for a part, examples with their pictures.
import { drawBench } from '../bench.js';
import { GROUPS, PROJECTS } from '../projects.js';
import { exampleBy, withVariant } from '../variants.js';
import { readDiagram } from '../wokwi.js';
import { freeName, isDrawn, lookUp, withPreview, withRecent } from './arrive.js';
import { keepRecent, keptRecent } from './files.js';

const MOST = 8;

/** `before()` is called before another project is opened. */
export function createStart({ $, make, session, body, before }) {
  const { now } = session, panel = $('library'), button = $('project'), behind = [body.querySelector('main'), $('tour')];
  let recent = [], known = null, went = false, drawn = false;

  function open() {
    if (!panel.hidden) return;
    went = now.running;
    if (went) session.pause();
    panel.hidden = false;
    button.setAttribute('aria-expanded', 'true');
    for (const element of behind) element.inert = true;
    $('library-shut').hidden = !now.project;
    for (const item of panel.querySelectorAll('[data-id], [data-variant]')) item.setAttribute('aria-current', (item.dataset.id ?? item.dataset.variant) === now.project?.id);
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
      const example = exampleBy(PROJECTS, old.id);
      if (example) row($('recent'), example.name, 'example', () => choose(example));
      else if (old.given) {
        const choice = row($('recent'), old.name, `${isDrawn(old) ? 'circuit' : 'imported'}, ${day.format(old.when)}`, () => choose(old));
        if (old.preview) {
          const image = document.createElement('img');
          Object.assign(image, { className: 'thumb', alt: '', src: URL.createObjectURL(new Blob([old.preview], { type: 'image/webp' })) });
          for (const end of ['load', 'error']) image.addEventListener(end, () => URL.revokeObjectURL(image.src), { once: true });
          choice.prepend(image);
        }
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
      if (!sure) { sure = true; button.textContent = 'Confirm delete'; button.setAttribute('aria-label', `Confirm: delete ${old.name}`); return; }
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

  const cards = new Map();
  for (const [group, title, note] of GROUPS) {
    make('h3', title, $('projects'));
    if (note) make('p', note, $('projects')).className = 'soft';
    const list = make('ul', '', $('projects'));
    list.className = 'cards';
    list.setAttribute('aria-label', title);
    for (const project of PROJECTS.filter(each => each.group === group)) {
      const item = make('li', '', list), choice = make('button', '', item);
      choice.type = 'button';
      choice.dataset.id = project.id;
      const words = make('span', '', choice);
      words.className = 'words';
      make('b', project.name, words);
      make('span', project.what, words);
      make('small', project.chip, words);
      choice.addEventListener('click', () => choose(project));
      cards.set(project, choice);
      if (project.variants) variants(project, item);
    }
  }
  function variants(project, item) {
    const bar = make('div', '', item);
    bar.className = 'variants';
    bar.setAttribute('role', 'group');
    bar.setAttribute('aria-label', `Variants of ${project.name}`);
    make('small', 'Variants', bar);
    for (const variant of project.variants) {
      const button = make('button', variant.name, bar);
      button.type = 'button';
      button.className = 'b';
      button.title = variant.what;
      button.dataset.variant = `${project.id}:${variant.id}`;
      button.addEventListener('click', () => choose(withVariant(project, variant)));
    }
  }
  // The first time the menu opens: drawn from the examples themselves, or a picture of the board.
  async function pictures() {
    if (drawn) return;
    drawn = true;
    await Promise.all([...cards].map(async ([project, choice]) => {
      const source = project.files.find(name => name.endsWith('diagram.json'));
      if (!source && !project.preview) return;
      const view = make('span');
      view.className = 'drawing';
      view.inert = true;
      choice.prepend(view);
      // A board file is too large to be drawn for the menu.
      if (project.preview) {
        const image = make('img', '', view);
        Object.assign(image, { className: 'picture', alt: '', loading: 'lazy', src: project.preview });
        return;
      }
      try {
        const file = await fetch(source);
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        svg.setAttribute('class', 'picture bench');
        svg.setAttribute('aria-hidden', 'true');
        drawBench(svg, readDiagram(await file.text()), () => {});
        view.append(svg);
      } catch { /* The example can be opened without its picture. */ }
    }));
  }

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
      : !found.length ? `No match for "${typed}". Unsupported parts load with open pins and are reported.`
        : found.length > MOST ? `${found.length} matches, first ${MOST} shown.` : `${found.length} ${found.length === 1 ? 'match' : 'matches'}.`;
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
    /** The picture of an own project for the list. */
    pictured: (name, preview) => write(kept => withPreview(kept, name, preview)),
    /** A name that no other project of the person has. */
    async free(name) { await loading; return freeName(recent, name); },
  };
}
