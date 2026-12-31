// What is open and what it does, without a word about how it looks. The page listens through `on`.
import { bundle, unbundle } from './bundle.js';
import { createEngine } from '../engine.js';
import { ENDING, asDiagram, circuitFile } from './circuit-text.js';
import { updateFirmware } from '../firmware.js';
import { pythonFiles, withMain, withPython } from './python.js';
import { withKnown, withType } from './missing.js';
import { withBoardValue, withDiagramValue } from './findings.js';
import { missing } from '../projects.js';
import { lacksProgram, variantFiles, withProgram } from '../variants.js';
import { supplyOf, withSupply } from '../pcb.js';
import { withSettings, withSupplyAt, withSupplyIn } from './power.js';
import { applySnapshot, createView } from '../view.js';
import { boardsOf, cardFiles, clockStarts, needsRom, pickBoard, pickFiles, programStem, programs as programsOf, scriptFiles } from '../wokwi.js';
import { SPICE, modelNames } from './spice.js';
import { readKeys, withKeys, withoutKeys } from './keys.js';

/** What an own project is called: its board file, or the folder of its diagram. */
export function titleOf(files, ending, other) {
  const path = files.find(file => file.name.endsWith(ending))?.name.split('/') ?? [];
  return (ending.startsWith('.') ? path.at(-1)?.slice(0, -ending.length) : path.at(-2)) || other;
}

const load = name => fetch(name).then(async answer => {
  if (!answer.ok) throw new Error(`${name} could not be loaded (${answer.status})`);
  return { name, bytes: new Uint8Array(await answer.arrayBuffer()) };
});

/** The files with other kinds for these parts of a drawn circuit. */
function withCircuitType(files, circuit, ids, type) {
  const other = structuredClone(circuit);
  for (const part of other.parts) if (ids.includes(part.id)) part.type = type;
  return files.map(file => (file.name.toLowerCase().endsWith(ENDING) ? { ...file, bytes: circuitFile(other).bytes } : file));
}

/** The files with another value for this part of a drawn circuit. */
function withCircuitValue(files, circuit, id, value) {
  const other = structuredClone(circuit), part = other.parts.find(part => part.id === id);
  if (part) part.attrs.value = value;
  return files.map(file => (file.name.toLowerCase().endsWith(ENDING) ? { ...file, bytes: circuitFile(other).bytes } : file));
}

/**
 * `on.cleared()` when another board comes, `on.drawing()` when a diagram can be drawn before it runs,
 * `on.opened(snapshot)`, `on.shown(message)` for each picture of the running board, and `on.changed()`
 * when it runs, stops or fails. `fetchFile(name)` answers `{ name, bytes }`.
 */
export function createSession(worker, on, fetchFile = load) {
  const now = {
    view: createView(), describe: { parts: [] }, project: null, diagram: null, circuit: null, rom: null, python: null, program: null, given: [],
    opening: false, open: false, running: false, problem: '', fatal: false, acted: 0, keys: { list: [], problem: '' },
  };
  let loaded = null, next = '';
  /** The running board has another program than the one it was opened with. */
  let updated = false;
  /** All files of the project, also those that the engine does not need. */
  let whole = [];

  function clear() {
    Object.assign(now, { view: createView(), describe: { parts: [] }, open: false, running: false, problem: '', fatal: false });
    on.cleared();
  }
  function stop(problem, fatal = false) {
    Object.assign(now, { opening: false, running: false, problem, fatal });
    on.changed();
  }

  const engine = createEngine(worker, {
    opened(message) {
      Object.assign(now, { describe: message.describe, open: true, opening: false });
      applySnapshot(now.view, { parts: message.snapshot.parts });
      on.opened(message.snapshot);
      take(message);
      for (const [id, time] of now.diagram ? clockStarts(now.diagram, new Date()) : []) act(id, 'time', time);
      on.changed();
      if (next === 'play') engine.command(undefined, 'play');
      if (next) engine.run();
      next = '';
    },
    snapshot: take,
    state(message) {
      now.running = message.running;
      on.changed();
    },
    error(message) {
      if (message.fatal) now.open = false;
      stop(message.message, message.fatal === true);
    },
  });

  function take(message) {
    // Also without new text: what a USB port said a moment ago is compared by now.
    const waiting = now.view.recent.size > 0;
    applySnapshot(now.view, message.snapshot);
    on.shown(message, waiting);
  }

  /** `after` is what happens as soon as it is open: 'run', 'play' or nothing. */
  async function choose(project, after = '') {
    Object.assign(now, { project, diagram: null, circuit: null, program: null, opening: true });
    loaded = null;
    updated = false;
    next = after;
    engine.drop();
    clear();
    on.changed();
    try {
      let files = project.given ?? await Promise.all(project.files.map(fetchFile));
      // Another project may have been chosen while the files were on their way.
      if (now.project !== project) return;
      // Files that were given have the changes of a variant in them already.
      if (!project.given) files = variantFiles(project, files);
      whole = files;
      now.keys = readKeys(files);
      files = withoutKeys(files);
      // The example stays open and waits for the program, which the person adds.
      if (lacksProgram(project, files)) {
        now.given = files;
        return stop(`Missing file: ${project.needsProgram.name}`);
      }
      if (project.wokwi) {
        const own = asDiagram(files);
        files = withPython(own.files, now.python, project.needsRom);
        now.circuit = own.circuit;
        const { diagram, drawing, program, programs, problem } = pickFiles(files);
        now.program = program;
        // The drawing is shown even when something is still missing.
        if (diagram) {
          now.diagram = diagram;
          on.drawing();
        }
        if (own.problems.length) return stop(`Line ${own.problems[0].line} of the circuit: ${own.problems[0].text} ${own.problems[0].advice}`.trim());
        if (problem) return stop(problem);
        // The script may also be one of the files on the card.
        files = [...new Set([drawing, ...programs, ...pythonFiles(files, program), ...scriptFiles(files, drawing), ...cardFiles(files, diagram, drawing, program).filter(file => !programs.includes(file)), ...whole.filter(isSpice)])].filter(Boolean);
      }
      if (project.kicad) {
        const board = pickBoard(files);
        if (board.several) return stop('There is more than one board: name each under "boards" in project.json.');
        files = [...board.files, ...whole.filter(isSpice)];
      }
      const why = missing(project, now.rom);
      if (why) return stop(why);
      loaded = project;
      engine.open({ id: project.id, files, rom: project.needsRom ? now.rom : null });
    } catch (error) {
      if (now.project === project) stop(error.message);
    }
  }

  /** Opens what was chosen or dropped; files given before stay unless a new circuit came, or these are `all`. */
  function takeFiles(files, all = false) {
    if (!files.length) return;
    // A program for an example that names one goes into the example.
    const waiting = !all && now.project?.needsProgram && whole.length ? withProgram(whole, files, now.project.needsProgram.name) : null;
    if (waiting) {
      now.given = waiting;
      return choose({ ...now.project, given: waiting });
    }
    let project = null;
    try { project = unbundle(files); } catch (error) {
      now.project = { id: 'own', name: 'Import', given: [] };
      engine.drop();
      clear();
      return stop(error.message);
    }
    if (project?.kind === 'board') {
      now.given = project.files;
      return choose({ id: 'own', name: project.name, given: project.files, changes: project.changes, needsRom: project.rom });
    }
    if (project) { files = project.files; all = true; }
    const fresh = all || files.some(file => file.name.split('/').pop() === 'diagram.json' || file.name.toLowerCase().endsWith(ENDING)) || pickBoard(files);
    now.given = fresh ? files : [...files, ...now.given.filter(old => !files.some(file => file.name === old.name))];
    const given = now.given, board = pickBoard(given), changes = project ? project.changes : fresh ? undefined : now.project?.changes;
    if (board) return choose({ id: 'own', name: project?.name || titleOf(given, board.named ? 'project.json' : '.kicad_pcb', 'Your board'), given, changes, kicad: true, needsRom: board.needsRom });
    const own = asDiagram(given), { diagram } = pickFiles(own.files);
    return choose({ id: 'own', name: project?.name || own.circuit?.name || titleOf(given, 'diagram.json', 'Your project'), given, changes, wokwi: true, needsRom: diagram ? needsRom(diagram) : false });
  }

  const isSpice = ({ name }) => SPICE.test(name);
  const baseOf = name => name.split('/').pop();
  /**
   * Puts these model files beside what is open; a file of the same name is replaced. With `run`
   * the project opens again as one of the person, called `name`.
   */
  function addModels(files, name, run = true) {
    const { project } = now, added = new Set(files.map(file => baseOf(file.name)));
    whole = [...whole.filter(file => !(isSpice(file) && added.has(baseOf(file.name)))), ...files];
    now.given = whole;
    if (run && project) return choose({ ...project, id: 'own', name, given: whole });
  }

  /**
   * Gives a board of several this program, or all of them that have none of their own if `board`
   * is empty. It takes the place of the one that had this part.
   */
  function addProgram(files, board) {
    const { project, diagram } = now, boards = boardsOf(diagram);
    const renamed = board ? files.map(file => ({ ...file, name: `${board}.${file.name.split('.').pop()}` })) : files;
    const replaced = new Set(programsOf(whole).filter(file => (board ? programStem(file) === board : !boards.includes(programStem(file)))));
    const given = [...renamed, ...whole.filter(file => !replaced.has(file) && !renamed.some(other => other.name === file.name))];
    now.given = given;
    return choose({ ...project, id: 'own', name: project.id === 'own' ? project.name : `${project.name}, mine`, given }, 'run');
  }

  /** Opens a project of the person as it was kept. */
  function again(project, after = '') {
    now.given = project.given;
    return choose(project, after);
  }

  /**
   * Gives a controller of the running project another program: `updateFirmware`. The board goes
   * on as it is; the project keeps the new program, for Reset and export too.
   */
  async function update(given, controller) {
    const project = now.project;
    if (!now.open || !project) return { ok: false, problems: ['no board is running'], files: [] };
    const result = await updateFirmware({ engine, files: whole, describe: now.describe, drawing: Boolean(now.diagram) }, { controller, given });
    if (!result.ok || now.project !== project) return result;
    whole = result.project;
    now.given = whole;
    now.project = { ...project, given: whole };
    loaded = now.project;
    updated = true;
    return result;
  }

  /** A part of a diagram is operated under its name on the board. */
  function act(id, action, value) {
    if (!now.open) return;
    now.acted += 1;
    engine.command(now.diagram ? now.describe.imported.names[id] : id, action, value);
  }

  /** Other files for the open project, while the board goes on. */
  function keep(files) {
    const { project } = now;
    whole = files;
    now.given = whole;
    now.project = { ...project, given: whole };
    if (loaded === project) loaded = now.project;
  }

  function withFeed(id, what) {
    if (!now.diagram) return withSettings(whole, settings => withSupplyAt(Object.keys(settings).length ? settings : now.describe.pcb?.settings ?? {}, id, what));
    if (now.circuit) return whole.map(file => (file.name.toLowerCase().endsWith(ENDING) ? { ...file, bytes: circuitFile(withSupplyIn(now.circuit, id, what)).bytes } : file));
    const change = file => new TextEncoder().encode(JSON.stringify(withSupplyIn(JSON.parse(new TextDecoder().decode(file.bytes)), id, what), null, 2));
    return whole.map(file => (file.name.split('/').pop() === 'diagram.json' ? { ...file, bytes: change(file) } : file));
  }

  function restart(play = false) {
    if (!loaded) return;
    if (updated) return choose(loaded, play ? 'play' : '');
    next = play ? 'play' : '';
    now.opening = true;
    clear();
    on.changed();
    engine.reset();
  }

  return {
    /** Other keys for this project. The board goes on; the project keeps them, for export too. */
    setKeys(list) {
      if (!now.project) return;
      keep(withKeys(whole, list));
      now.keys = readKeys(whole);
    },
    /** Another test script for this project, from the next run of it on. */
    setScript(script) {
      if (!now.open) return;
      const base = name => name.split('/').pop(), old = whole.find(({ name }) => base(name) === 'test.json'), main = whole.find(({ name }) => /(^|\/)(project\.json|diagram\.json)$|\.(kicad_pcb|simple)$/i.test(name));
      const name = old?.name ?? `${main ? main.name.slice(0, main.name.length - base(main.name).length) : ''}test.json`;
      keep([...whole.filter(file => file !== old), { name, bytes: new TextEncoder().encode(`${JSON.stringify(script, null, 2)}\n`) }]);
      now.describe.script = script;
      updated = true;
    },
    /** The settings of a supply `{ type, volts, amps }`: kept with the project, or with `swap` another one from the start. */
    feed(id, what, swap = false) {
      if (!now.open) return;
      const given = withFeed(id, what);
      if (!swap) { keep(given); updated = true; return; }
      now.given = given;
      return choose({ ...now.project, given }, now.running ? 'run' : '');
    },
    now, choose, takeFiles, addModels, addProgram, update, again, act, restart,
    /** The names of models that the files of this project hold. */
    models: () => modelNames(whole),
    /**
     * Gives a part another value and runs the circuit from the start. `id` is the person's name for it.
     * Only what is open here changes; `project.changes` keeps what it was.
     */
    change(id, value) {
      const { project } = now;
      if (!now.open) return;
      const was = now.describe.parts.find(part => part.id === (now.diagram ? now.describe.imported.names[id] : id))?.value;
      const given = now.circuit ? withCircuitValue(whole, now.circuit, id, value) : project.wokwi ? withDiagramValue(whole, id, value) : withBoardValue(whole, now.describe.pcb?.settings, id, value);
      const changes = new Map(project.changes), first = changes.get(id)?.was ?? was;
      changes.delete(id);
      if (first !== value) changes.set(id, { was: first, value });
      if (project.id === 'own') now.given = given;
      return choose({ ...project, given, changes }, 'run');
    },
    /** Takes these unknown parts for a known one, and runs the circuit from the start. `as` is a type of a diagram or a value on a board. */
    treat(ids, what, as) {
      const { project } = now;
      if (!now.open) return;
      const given = now.circuit ? withCircuitType(whole, now.circuit, ids, as) : project.wokwi ? withType(whole, ids, as) : withKnown(whole, now.describe.pcb?.settings, ids, as);
      const changes = new Map(project.changes);
      for (const id of ids) changes.set(id, { was: changes.get(id)?.was ?? what, value: as });
      if (project.id === 'own') now.given = given;
      return choose({ ...project, given, changes }, 'run');
    },
    /** The circuit as it can be drawn, or null for a board from KiCad. */
    drawn: () => (now.circuit ? structuredClone(now.circuit) : now.diagram ? { name: now.project.id === 'own' ? now.project.name : `${now.project.name}, mine`, parts: structuredClone(now.diagram.parts), wires: structuredClone(now.diagram.wires.filter(({ from, to }) => !`${from}${to}`.includes('$'))), tools: [] } : null),
    /** The project with this circuit in place of its own. The program and the other files stay. */
    withCircuit(circuit) {
      const given = [circuitFile(circuit), ...(now.project ? whole : whole.filter(isSpice)).filter(({ name }) => !/(^|\/)(diagram\.json|wokwi\.toml)$|\.simple$|\.kicad_pcb$/i.test(name))];
      return { id: 'own', name: circuit.name || 'My circuit', given, wokwi: true, needsRom: needsRom(circuit) };
    },
    /** Forgets what is open, for an empty table. */
    leave() {
      Object.assign(now, { project: null, diagram: null, circuit: null, opening: false, given: [] });
      loaded = null;
      whole = [];
      engine.drop();
      clear();
      on.changed();
    },
    /** Another text for main.py, and the chip starts again with it. */
    write(text) {
      const { project } = now, given = withMain(whole, text);
      now.given = given;
      return choose({ ...project, given }, 'run');
    },
    /** The open project as one file. */
    pack(project = now.project) {
      const files = project === now.project ? whole : project.given;
      return project && files.length ? bundle({ name: project.name, files, changes: project.changes, kind: project.wokwi || project.kicad ? '' : 'board', rom: Boolean(project.needsRom) }) : null;
    },
    measure: command => engine.measure(command),
    run: () => engine.run(),
    pause: () => engine.pause(),
    canRestart: () => loaded !== null && loaded === now.project,
    /** Text for a program; `part` has the board's own name. */
    send(part, text) { if (now.open) engine.command(part, 'send', text); },
    useRom(bytes) {
      now.rom = bytes;
      if (now.project) return choose(now.project);
    },
    supply: () => supplyOf(now.describe.pcb?.settings),
    /** Opens the same board again with power at another place. */
    power(net, volts) {
      if (!now.open || !now.describe.pcb || !Number.isFinite(volts)) return;
      const bytes = new TextEncoder().encode(JSON.stringify(withSupply(now.describe.pcb.settings, net, volts), null, 2));
      now.given = [{ name: 'project.json', bytes }, ...now.project.given.filter(file => file.name.split('/').pop() !== 'project.json')];
      return choose({ ...now.project, given: now.given });
    },
  };
}
