// A project in one file: the circuit, its program and all that came with it, as JSON. No browser objects.
export const ENDING = '.project.json';
const FORMAT = 'simple-project', VERSION = 1, TEXT = /\.(json|toml|txt|py|c|h|cpp|ino|csv|md|simple|lib|mod|sub|spice|kicad_(pcb|pro|sch|dru))$/i;

function base64(bytes) {
  let text = '';
  for (let at = 0; at < bytes.length; at += 0x8000) text += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  return btoa(text);
}
const bytesOf = text => Uint8Array.from(atob(text), sign => sign.charCodeAt(0));

/** Bytes as text if they are that and come back the same, else null. */
function plain(name, bytes) {
  if (!TEXT.test(name)) return null;
  try { return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes); } catch { return null; }
}

/** The start file of the Pico may not be passed on; everybody loads their own. */
const kept = ({ name }) => !/(^|\/)(rp2040-)?b[012]\.(elf|bin)$/i.test(name);

/** One file for a project: `{ name, bytes, left }`. `left` are the files that are not in it. `kind` is 'board' for the text boards of the first examples. */
export function bundle({ name, files, changes = new Map(), kind = '', rom = false }) {
  const given = files.filter(kept);
  const project = {
    format: FORMAT, version: VERSION, name, kind, rom,
    changes: Object.fromEntries(changes),
    files: Object.fromEntries(given.map(({ name: file, bytes }) => { const text = plain(file, bytes); return [file, text === null ? { base64: base64(bytes) } : { text }]; })),
  };
  return {
    name: `${name.replace(/[^\p{L}\p{N} _-]/gu, '').trim() || 'project'}${ENDING}`,
    bytes: new TextEncoder().encode(`${JSON.stringify(project, null, 2)}\n`),
    left: files.filter(file => !kept(file)).map(file => file.name),
  };
}

/** The project in these files, `{ name, kind, rom, files, changes }`, or null if none of them is one. Throws for one that cannot be read. */
export function unbundle(files) {
  const file = files.find(({ name }) => name.toLowerCase().endsWith(ENDING));
  if (!file) return null;
  let project;
  try { project = JSON.parse(new TextDecoder().decode(file.bytes)); } catch { throw new Error(`${file.name} is not valid JSON.`); }
  if (project?.format !== FORMAT || typeof project.files !== 'object' || !project.files) throw new Error(`${file.name} is not a SIMPLE project.`);
  if (!(project.version <= VERSION)) throw new Error(`${file.name} was made by a newer version of SIMPLE.`);
  const encode = new TextEncoder();
  const inside = Object.entries(project.files).map(([name, content]) => {
    if (typeof content?.text === 'string') return { name, bytes: encode.encode(content.text) };
    if (typeof content?.base64 !== 'string') throw new Error(`${file.name}: ${name} has no content.`);
    try { return { name, bytes: bytesOf(content.base64) }; } catch { throw new Error(`${file.name}: ${name} is damaged.`); }
  });
  const changes = new Map(Object.entries(project.changes ?? {}).filter(([, change]) => typeof change?.was === 'string' && typeof change.value === 'string').map(([id, { was, value }]) => [id, { was, value }]));
  // Files that were dropped with it, such as a newer program, count more.
  const beside = files.filter(other => other !== file), base = name => name.split('/').pop();
  return { name: String(project.name ?? ''), kind: project.kind, rom: project.rom === true, files: [...beside, ...inside.filter(({ name }) => !beside.some(other => base(other.name) === base(name)))], changes };
}
