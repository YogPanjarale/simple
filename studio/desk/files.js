// Files that the person gives: chosen, dropped, or kept by this browser.
import { wanted } from '../wokwi.js';
import { SPICE, holdsModels } from './spice.js';

export const read = async (file, name) => ({ name, bytes: new Uint8Array(await file.arrayBuffer()) });

const LARGE = /^(\.git|node_modules|libdeps|managed_components|esp-idf|CMakeFiles)$/;
/** All useful files of a folder that was chosen: the browser lists every file in it. */
export function chosen(list) {
  const useful = [...list].filter(file => {
    const path = file.webkitRelativePath || file.name;
    return wanted(path) && !path.split('/').slice(0, -1).some(folder => LARGE.test(folder));
  });
  return Promise.all(useful.map(file => read(file, file.webkitRelativePath || file.name))).then(models);
}

/** Without the files that only end like a SPICE file, such as `go.mod` or an old library of KiCad. */
const models = files => files.filter(file => !SPICE.test(file.name) || holdsModels(file));

/** All useful files of dropped folders; build folders hold thousands of others. */
export async function walk(entry, depth = 0) {
  if (entry.isFile) {
    const name = entry.fullPath.replace(/^\//, '');
    if (!wanted(name)) return [];
    return models([await read(await new Promise((done, fail) => entry.file(done, fail)), name)]);
  }
  if (depth > 6 || LARGE.test(entry.name)) return [];
  const reader = entry.createReader(), found = [];
  for (;;) {
    const some = await new Promise((done, fail) => reader.readEntries(done, fail));
    if (!some.length) return found;
    for (const inner of some) found.push(...await walk(inner, depth + 1));
  }
}

/** The page must start even if the browser does not answer about what it kept. */
const soon = (answer, otherwise) => Promise.race([answer.catch(() => otherwise), new Promise(done => setTimeout(done, 2000, otherwise))]);

const store = (mode, act) => new Promise((done, fail) => {
  const asked = indexedDB.open('simple-studio', 1);
  asked.onupgradeneeded = () => asked.result.createObjectStore('files');
  asked.onerror = () => fail(asked.error);
  asked.onsuccess = () => {
    const request = act(asked.result.transaction('files', mode).objectStore('files'));
    request.onsuccess = () => done(request.result);
    request.onerror = () => fail(request.error);
  };
});

// The boot ROM that worked last stays in this browser, and only here. A private window may
// refuse to keep anything: then the file is asked for again.
export const keepRom = bytes => store('readwrite', files => files.put(bytes, 'rom')).catch(() => {});
export const keptRom = () => soon(store('readonly', files => files.get('rom')), null);

// MicroPython for the Pico: brought once, used for every Python file.
export const keepPython = bytes => store('readwrite', files => files.put(bytes, 'python')).catch(() => {});
export const keptPython = () => soon(store('readonly', files => files.get('python')), null);

// The last projects, to open them again. They too stay in this browser.
export const keepRecent = list => store('readwrite', files => files.put(list, 'recent')).catch(() => {});
/** Null if the browser does not answer: then nothing may be written over what it has. */
export const keptRecent = () => soon(store('readonly', files => files.get('recent')).then(list => list ?? []), null);

/** A choice of the person, remembered where the browser allows it. */
export const remember = (name, value) => { try { localStorage.setItem(name, value); } catch { /* it only forgets */ } };
export const remembered = name => { try { return localStorage.getItem(name); } catch { return null; } };

/** Puts a text on the clipboard; false if the browser does not allow it. */
export async function copied(text) {
  try { await navigator.clipboard.writeText(text); return true; } catch { /* The older way needs no permission. */ }
  const box = document.createElement('textarea'), had = document.activeElement;
  box.value = text;
  document.body.append(box);
  box.select();
  const done = document.execCommand('copy');
  box.remove();
  had?.focus();
  return done;
}

/** Gives a file to the person, through the browser's own download. */
export function handOut({ name, bytes }, type = 'application/json') {
  const link = document.createElement('a');
  link.href = URL.createObjectURL(new Blob([bytes], { type }));
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}
