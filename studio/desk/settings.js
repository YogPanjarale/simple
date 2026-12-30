// The settings: the theme, the hints, and the files that this browser keeps.
import { keepPython, keepRom, remember, remembered } from './files.js';

const THEMES = ['system', 'light', 'dark'];
const size = bytes => `${Math.max(1, Math.round((bytes.byteLength ?? bytes.length) / 1024))} KB`;

/** `hints` has `on()` and `set(on)`; `changed()` shows that a kept file is gone. */
export function createSettings({ $, now, hints, changed }) {
  const dialog = $('settings'), kept = [['rom', 'kept-rom', keepRom], ['python', 'kept-python', keepPython]];
  function paint(theme) { document.documentElement.dataset.theme = theme; }
  function show() {
    $('theme').value = document.documentElement.dataset.theme;
    $('hints-on').checked = hints.on();
    for (const [name, id] of kept) {
      const row = $(id);
      row.querySelector('span').textContent = now[name] ? size(now[name]) : 'not stored';
      row.querySelector('button').disabled = !now[name];
    }
  }
  const old = remembered('simple-theme');
  paint(THEMES.includes(old) ? old : 'system');
  $('theme').addEventListener('change', () => { paint($('theme').value); remember('simple-theme', $('theme').value); });
  $('hints-on').addEventListener('change', () => hints.set($('hints-on').checked));
  for (const [name, id, keep] of kept) {
    $(id).querySelector('button').addEventListener('click', async () => {
      await keep(null);
      now[name] = null;
      show();
      changed();
      $('settings-shut').focus();
    });
  }
  $('open-settings').addEventListener('click', () => { show(); dialog.showModal(); });
  $('settings-shut').addEventListener('click', () => dialog.close());
}
