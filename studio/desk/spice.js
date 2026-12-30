// SPICE model files among the files of a project. No browser objects. The engine converts them.

/** The endings the engine reads as SPICE files. */
export const SPICE = /\.(lib|mod|sub|spice)$/i;

const text = bytes => new TextDecoder().decode(bytes);

/** Whether this file has a model in it: the same endings are also used for other things. */
export const holdsModels = ({ bytes }) => /^[ \t]*\.(model|subckt)[ \t]/im.test(text(bytes));

/** The kinds of `.model` that the engine converts. */
const KINDS = /^(d|npn|pnp|nmos|pmos|vdmos)$/i;

/** The names that a part can have from these files: every `.subckt`, and every `.model` outside one. */
export function modelNames(files) {
  const names = new Set();
  for (const { name, bytes } of files) {
    if (!SPICE.test(name)) continue;
    let inside = 0;
    for (const line of text(bytes).split(/\r?\n/)) {
      const [, word, model = '', type = ''] = line.match(/^\s*\.(model|subckt|ends)\b[ \t]*([^\s(]*)[ \t]*([a-z]*)/i) ?? [];
      const kind = word?.toLowerCase();
      if (kind === 'ends') inside = Math.max(0, inside - 1);
      else if (model && (kind === 'subckt' || (!inside && KINDS.test(type)))) names.add(model);
      if (kind === 'subckt') inside += 1;
    }
  }
  return [...names];
}
