// Reads the files of a Wokwi project and works out where everything is drawn.
// No browser objects. Sizes are CSS pixels as in the diagram: 0.1 inch is 9.6.

import { crosses, layWires } from './routes.js';
import { SPICE } from './desk/spice.js';
import { isBoard } from './desk/catalog.js';

export const PITCH = 9.6;
const MM = 96 / 25.4;

// ---------------------------------------------------------------- files

const PROGRAM = /\.(bin|elf|uf2|hex)$/i;
const SOURCE = /\.(ino|c|cpp|cc|h|hpp|s|py|rs|go|zig)$|platformio\.ini$|CMakeLists\.txt$/i;
/** Pieces of a flash image that are not the program. */
const PIECE = /bootloader|partition|boot_app0|ota_data|\/boot\./i;

/** KiCad's boards, without the copies it saves on its own. */
const BOARD = /(^|\/)(?!_autosave-)[^/]*\.kicad_pcb$/i;

export const base = name => name.replaceAll('\\', '/').split('/').pop();
const text = file => new TextDecoder().decode(file.bytes);

/** The folder whose files a project wants on its memory card. */
const ON_CARD = /(^|\/)sdcard\//i;

/** What lies on the card is data, whatever its name ends in. */
export const programs = files => files.filter(f => PROGRAM.test(f.name) && !PIECE.test(f.name) && !ON_CARD.test(f.name));
export const sources = files => files.filter(f => SOURCE.test(f.name));

/**
 * What goes on a memory card of the diagram, as the engine chooses it: the folder `sdcard`
 * beside the diagram, or else the project's own files. Only these are sent along.
 */
export function cardFiles(files, diagram, drawing, program) {
  if (!diagram.parts.some(part => part.type === 'wokwi-microsd-card')) return [];
  const root = drawing.name.slice(0, drawing.name.length - base(drawing.name).length);
  const others = files.filter(f => f !== drawing && f !== program && f.name.startsWith(root));
  const folder = others.filter(f => f.name.startsWith(`${root}sdcard/`));
  if (folder.length) return folder;
  return others.filter(f => !f.name.slice(root.length).includes('/') && !/\.(bin|elf|uf2|hex|zip|toml|kicad_pcb)$/i.test(f.name));
}

/** The test script beside the diagram, which goes to the engine with it. */
export function scriptFiles(files, drawing) {
  const root = drawing.name.slice(0, drawing.name.length - base(drawing.name).length);
  return files.filter(f => f.name === `${root}test.json`);
}

/** Files worth keeping when a whole folder is dropped. */
export const wanted = name => SPICE.test(name) || /\.project\.json$/i.test(name) || PROGRAM.test(name) || SOURCE.test(name) || ON_CARD.test(name) || /\.(txt|csv)$/i.test(name) || /(^|\/)(diagram\.json|wokwi\.toml|flasher_args\.json|project\.json|test\.json)$/.test(name) || /\.simple$/i.test(name) || BOARD.test(name) || /\.zip$/i.test(name);

/** The program named in wokwi.toml: `firmware = 'build/app.bin'`, or null. */
export function tomlFirmware(toml) {
  const line = toml.split(/\r?\n/).find(l => /^\s*firmware\s*=/.test(l));
  return line?.match(/=\s*(?:"([^"]*)"|'([^']*)')/)?.slice(1).find(Boolean) ?? null;
}

/** `name` may be a path from the project's folder; the person may have given only the file. */
function find(files, name) {
  const clean = name.replaceAll('\\', '/').replace(/^\.?\//, '');
  return files.find(f => f.name === clean || f.name.endsWith(`/${clean}`)) ?? files.find(f => base(f.name) === base(clean));
}

/**
 * Picks the diagram and one program. Answers `{ diagram, program, problem }`; `problem` says in
 * words what is missing, and `diagram` can be drawn even then.
 */
export function pickFiles(files) {
  const drawing = files.find(f => base(f.name) === 'diagram.json');
  if (!drawing) {
    const zip = files.find(f => /\.zip$/i.test(f.name));
    return { diagram: null, program: null, problem: zip ? `${base(zip.name)} is packed. Unpack it and choose the files inside.` : 'There is no diagram.json among these files. It is the drawing of a Wokwi project.' };
  }
  let diagram;
  try {
    diagram = readDiagram(text(drawing));
  } catch (error) {
    return { diagram: null, drawing, program: null, problem: `diagram.json cannot be read: ${error.message}` };
  }
  const give = (program, problem = null, programs = program ? [program] : []) => ({ diagram, drawing, program, programs, problem, asked });
  const boards = boardsOf(diagram);
  const toml = files.find(f => base(f.name) === 'wokwi.toml');
  let asked = toml && tomlFirmware(text(toml));
  let found = programs(files);

  // ESP-IDF writes down which of its images is the program.
  const flasher = files.find(f => base(f.name) === 'flasher_args.json');
  if (flasher && (!asked || base(asked) === 'flasher_args.json')) {
    try { asked = JSON.parse(text(flasher)).app.file; } catch { asked = null; }
  }
  const named = asked && find(files, asked);
  if (boards.length < 2 && named && PROGRAM.test(named.name)) return give(named);
  if (!found.length && !asked && standsAlone(diagram)) return give(null);

  if (!found.length) {
    const source = files.find(f => SOURCE.test(f.name));
    const how = 'Build it with the Arduino IDE (Sketch, Export Compiled Binary), PlatformIO or ESP-IDF and add the .bin, .elf or .uf2 file, or .hex for the ATmega328P.';
    if (source) return give(null, `${base(source.name)} is source code. The Studio runs finished programs and does not compile. ${how}`);
    if (asked) return give(null, `wokwi.toml asks for ${asked}. Add that file too.`);
    return give(null, `The program is missing. ${how}`);
  }
  // One build leaves the same program in several forms: `app.bin`, `app.elf`, `app.merged.bin`.
  const rank = f => [/\.merged\.bin$/i, /\.uf2$/i, /\.bin$/i, /\.hex$/i, /\.elf$/i].findIndex(form => form.test(f.name));
  found = [...found].sort((a, b) => rank(a) - rank(b));
  if (boards.length > 1) return shared(found, boards, named, give);
  const stems = [...new Set(found.map(programStem))];
  if (stems.length > 1) return give(null, `There is more than one program: ${stems.join(', ')}. Give only one of them.`);
  return give(found[0]);
}

export const programStem = f => base(f.name).replace(/(\.merged)?\.(bin|elf|uf2|hex)$/i, '');
/** The ids of the controller boards of a diagram. */
export const boardsOf = diagram => diagram.parts.filter(part => isBoard(part.type)).map(part => part.id);

/**
 * Several boards: a program named after a board's id is that board's; one that is named after none
 * is for all others. `toml` is what wokwi.toml names. The engine checks that it fits their chips.
 */
function shared(found, boards, toml, give) {
  const first = stem => found.find(f => programStem(f) === stem);
  const own = boards.map(first).filter(Boolean), others = [...new Set(found.map(programStem))].filter(stem => !boards.includes(stem));
  const without = boards.filter(id => !first(id));
  const names = id => `${id}.bin, ${id}.elf or ${id}.uf2`;
  if (!without.length) return give(own[0], null, own);
  const common = toml && PROGRAM.test(toml.name) && others.includes(programStem(toml)) ? toml : others.length === 1 ? first(others[0]) : null;
  if (common) return give(own[0] ?? common, null, [...own, common]);
  if (others.length) return give(null, `There is more than one program for all boards: ${others.join(', ')}. Name each after its board (${names(without[0])}), or give only one.`);
  return give(null, `${without.join(', ')} has no program. Add ${names(without[0])}, or one program for all boards.`);
}

/** A part whose value is the chip or its board; other words with pico in them, as PicoBlade, are not. */
const HAS_RP2040 = /\((?:property "Value"|fp_text value) "?[^")]*(?:RP2040|SC0914|Pico(?![a-z]))/i;
/**
 * The files of a KiCad project that the engine needs, or null if there is no board among them.
 * A program may be missing: the circuit runs without it.
 */
export function pickBoard(files) {
  const boards = files.filter(f => BOARD.test(f.name));
  if (!boards.length) return null;
  const settings = files.find(f => base(f.name) === 'project.json');
  const script = files.find(f => base(f.name) === 'test.json');
  const found = programs(files);
  // A project file with `boards` says which board is which; without one only one may be given.
  let named = false;
  try { named = Boolean(settings && JSON.parse(text(settings)).boards); } catch { /* the engine says what is wrong */ }
  return { files: [...boards, settings, script, ...found].filter(Boolean), settings, programs: found, named, several: !named && boards.length > 1, needsRom: boards.some(board => HAS_RP2040.test(text(board))) };
}

/** A circuit with a supply of its own and no controller board: it runs without a program. */
export const standsAlone = diagram => diagram.parts.some(part => part.type === 'wokwi-vcc') && !diagram.parts.some(part => /^(board-(?!ds18b20|ssd1306)|wokwi-pi-pico|wokwi-arduino|wokwi-attiny|wokwi-esp32|wokwi-franzininho|wokwi-nano|seeed-|stm32-)/.test(part.type));
export const needsRom = diagram => diagram.parts.some(part => /^(wokwi|board)-pi-pico(-w)?$/.test(part.type));

/** The diagram with everything the drawing uses checked. */
export function readDiagram(json) {
  const { parts, connections } = JSON.parse(json);
  if (!Array.isArray(parts) || !Array.isArray(connections)) throw new Error('it has no parts or connections');
  const number = v => (Number.isFinite(Number(v)) ? Number(v) : 0);
  return {
    parts: parts.map(p => ({
      id: String(p?.id ?? ''), type: String(p?.type ?? ''), left: number(p?.left), top: number(p?.top), rotate: number(p?.rotate),
      attrs: p?.attrs && typeof p.attrs === 'object' ? p.attrs : {},
    })),
    wires: connections.filter(Array.isArray).map(([from, to, color, path]) => ({
      from: String(from), to: String(to), color: typeof color === 'string' ? color : '', path: Array.isArray(path) ? path.map(String) : [],
    })),
  };
}

// ---------------------------------------------------------------- sizes and pins

/** Two rows of pins beside each other, named from the top. */
function rows(width, height, first, inset, left, right) {
  const pins = {};
  left.split(' ').forEach((name, i) => { pins[name] = [inset, first + i * PITCH]; });
  right.split(' ').forEach((name, i) => { pins[name] = [width - inset, first + i * PITCH]; });
  return { size: [width, height], pins, shape: 'controller' };
}
const line = (names, x, y, step = PITCH) => Object.fromEntries(names.split(' ').map((name, i) => [name, [x + i * step, y]]));

// Boards: outlines and pin order from the user guides of Espressif's boards and the Raspberry Pi
// Pico datasheet. Small parts: pin places as in the diagrams' own drawings.
const PICO = rows(21 * MM, 51 * MM, 1.37 * MM, 1.61 * MM,
  'GP0 GP1 GND.1 GP2 GP3 GP4 GP5 GND.2 GP6 GP7 GP8 GP9 GND.3 GP10 GP11 GP12 GP13 GND.4 GP14 GP15',
  'VBUS VSYS GND.8 3V3_EN 3V3 ADC_VREF GP28 GND.7 GP27 GP26 RUN GP22 GND.6 GP21 GP20 GP19 GP18 GND.5 GP17 GP16');
const DEVKIT_V1 = rows(106, 200, 32, 5,
  'EN VP VN D34 D35 D32 D33 D25 D26 D27 D14 D12 D13 GND.2 VIN',
  'D23 D22 TX0 RX0 D21 D19 D18 D5 TX2 RX2 D4 D2 D15 GND.1 3V3');
const BUTTON = { size: [67, 45], pins: { '1.l': [0, 13], '2.l': [0, 32], '1.r': [67, 13], '2.r': [67, 32] }, shape: 'button' };
const POT = { size: [76, 76], pins: line('GND SIG VCC', 29, 68.5, 10), shape: 'pot' };
const DS18B20 = { size: [28, 48], pins: line('GND DQ VCC', 4.4, 46), shape: 'to92' };
const SERVO = { size: [170, 119], pins: { GND: [0, 50], 'V+': [0, 59.5], PWM: [0, 69] }, shape: 'servo' };
const SONAR = { size: [170, 94.5], pins: line('VCC TRIG ECHO GND', 71.3, 94.5, 10), shape: 'sonar' };
const DHT22 = { size: [57, 117], pins: line('VCC SDA NC GND', 15, 115, 9.5), shape: 'dht' };
// A thin sheet of keys with a flat cable below it; the pins are at the end of the cable.
const KEYPAD = { size: [266, 338], pins: line('R1 R2 R3 R4 C1 C2 C3 C4', 100, 338), shape: 'keypad' };
const KEYPAD3 = { size: [200, 338], pins: line('R1 R2 R3 R4 C1 C2 C3', 71.2, 338), shape: 'keypad' };
/** A character display: pins in a row at the bottom, or four at the left side with the I2C adapter. */
function lcd(columns, lines, width, height) {
  const size = [width, height], shape = 'lcd';
  return {
    full: { size, columns, lines, shape, pins: line('VSS VDD V0 RS RW E D0 D1 D2 D3 D4 D5 D6 D7 A K', 32, height) },
    i2c: { size, columns, lines, shape, pins: Object.fromEntries('GND VCC SDA SCL'.split(' ').map((name, i) => [name, [4, 32 + i * PITCH]])) },
  };
}
const LCDS = { 'wokwi-lcd1602': lcd(16, 2, 80 * MM, 36 * MM), 'wokwi-lcd2004': lcd(20, 4, 98 * MM, 60 * MM) };
// Modules on small boards. Their pins are named at the edge; wires find them by name.
const JOYSTICK = { size: [104, 122], pins: line('VCC VERT HORZ SEL GND', 33, 116), shape: 'joystick' };
const ENCODER = { size: [117, 72], pins: Object.fromEntries('CLK DT SW VCC GND'.split(' ').map((name, i) => [name, [113, 17 + i * PITCH]])), shape: 'encoder' };
const EYE = { size: [174, 62], pins: Object.fromEntries('VCC GND DO AO'.split(' ').map((name, i) => [name, [170, 16 + i * PITCH]])), shape: 'light' };
// Sensor modules with a comparator, drawn like the light sensor; sizes are ours.
const module4 = (shape, width = 174) => ({ size: [width, 62], pins: Object.fromEntries('VCC GND DOUT AOUT'.split(' ').map((name, i) => [name, [width - 4, 16 + i * PITCH]])), shape });
const HEART = { size: [150, 62], pins: Object.fromEntries('VCC OUT GND'.split(' ').map((name, i) => [name, [146, 21 + i * PITCH]])), shape: 'heart' };
// The display as large as Wokwi's page says, 46.4 by 23.1 mm, with its four pins below; the relay
// is our own size, the coil at the left and the two sets of contacts beside it.
const TM1637 = { size: [46.4 * MM, 23.1 * MM + 8], pins: line('CLK DIO VCC GND', 46.4 * MM / 2 - 1.5 * PITCH, 23.1 * MM + 6), shape: 'tm1637' };
const DPDT = { size: [96, 74], pins: { COIL1: [4, 20], COIL2: [4, 54], P1: [33.6, 70], NC1: [33.6, 4], NO1: [48, 4], P2: [72, 70], NC2: [72, 4], NO2: [86.4, 4] }, shape: 'dpdt' };
// Logic symbols and the clock, drawn on the grid of a breadboard; sizes are ours.
const logic = (inputs, outputs, shape, below = {}) => ({
  size: [76.8, 48],
  pins: { ...Object.fromEntries(inputs.split(' ').map((name, i, all) => [name, [0, 24 + (i - (all.length - 1) / 2) * 2 * PITCH]])), ...Object.fromEntries(outputs.split(' ').map((name, i, all) => [name, [76.8, 24 + (i - (all.length - 1) / 2) * 2 * PITCH]])), ...below },
  shape,
});
const GATE = logic('A B', 'OUT', 'gate');
const flop = extra => ({ ...logic('D CLK', 'Q NOTQ', 'flipflop', extra) });
const NTC = { size: [136, 72], pins: Object.fromEntries('GND VCC OUT'.split(' ').map((name, i) => [name, [4, 26 + i * PITCH]])), shape: 'ntc' };
const PIR = { size: [91, 100], pins: line('VCC OUT GND', 36, 96), shape: 'motion' };
const RELAY = { size: [138, 70], pins: { VCC: [4, 25], GND: [4, 34.6], IN: [4, 44.2], NC: [134, 21], COM: [134, 35], NO: [134, 49] }, shape: 'relay' };
// The GY-521 board of the motion sensor, and the clock board with its coin cell.
const IMU = { size: [86, 68], pins: line('INT AD0 XCL XDA SDA SCL GND VCC', 9.4, 5), shape: 'imu' };
const RTC = { size: [116, 84], pins: Object.fromEntries('GND 5V SDA SCL SQW'.split(' ').map((name, i) => [name, [4, 23 + i * PITCH]])), shape: 'rtc' };
/** A chip on its side: pins 1 to 8 below from the left, 9 to 16 above from the right. */
const HC595 = { size: [82, 42], pins: { ...line('Q1 Q2 Q3 Q4 Q5 Q6 Q7 GND', 7.4, 40), ...line('VCC Q0 DS OE STCP SHCP MR Q7S', 7.4, 2) }, shape: 'dip' };
const DIP = { size: [84, 54], pins: { ...line('1a 2a 3a 4a 5a 6a 7a 8a', 8.4, 52), ...line('1b 2b 3b 4b 5b 6b 7b 8b', 8.4, 2) }, shape: 'switches' };
// The small CAN board: four pins at the left, the two bus lines at the right, on the grid of a
// breadboard; about 22 by 15 mm.
const CAN = { size: [84.8, 56], pins: { ...Object.fromEntries('3V3 GND CTX CRX'.split(' ').map((name, i) => [name, [4, 13.6 + i * PITCH]])), CANH: [80.8, 23.2], CANL: [80.8, 32.8] }, shape: 'can' };
// The blue CAN module with its SPI controller: seven pins at the left, the screw terminal at the
// right; about 40 by 23 mm.
const CAN_SPI = { size: [152, 84.8], pins: { ...Object.fromEntries('INT SCK SI SO CS GND VCC'.split(' ').map((name, i) => [name, [4, 13.6 + i * PITCH]])), H: [148, 32.8], L: [148, 42.4] }, shape: 'canspi' };
// DIP-8: pins 2.54 mm apart in two rows 7.62 mm apart, pin 1 at the lower left, counted anticlockwise.
const dip8 = (below, above) => ({ size: [38.4, 36], pins: { ...line(below, 4.8, 32.4), ...line(above, 4.8, 3.6) }, shape: 'dip8' });
// Two legs 5.08 mm apart.
const CAPACITOR = { size: [28.8, 40], pins: { 1: [4.8, 38], 2: [24, 38] }, shape: 'capacitor' };
// DO-35: 0.4 inch between the legs. TO-92 and TO-220: three legs 2.54 mm apart, in the order of
// the usual part: E B C (2N3904, data sheet) and G D S (IRLZ44N).
const DIODE = { size: [59, 11.4], pins: { A: [0, 5.7], K: [58.8, 5.7] }, shape: 'diode' };
const transistor = names => ({ size: [28.8, 40], pins: line(names, 4.8, 38), shape: 'transistor' });
const TO220 = { size: [38.4, 68], pins: line('G D S', 9.6, 66), shape: 'to220' };
const dip16 = (below, above) => ({ size: [76.8, 36], pins: { ...line(below, 4.8, 32.4), ...line(above, 4.8, 3.6) }, shape: 'dip8' });
const BAR = { size: [40, 98], pins: Object.fromEntries(Array.from({ length: 10 }, (_, i) => [[`A${i + 1}`, [3, 6 + i * PITCH]], [`C${i + 1}`, [37, 6 + i * PITCH]]]).flat()), shape: 'bar' };
// Sizes and pin places of these three as in the diagrams' own drawings.
const SDCARD = { size: [21.6 * MM, 20.4 * MM], pins: Object.fromEntries('CD DO GND SCK VCC DI CS'.split(' ').map((name, i) => [name, [76.7, 9.4 + i * PITCH]])), shape: 'sdcard' };
const TILT = { size: [88.4, 55.6], pins: Object.fromEntries('GND VCC OUT'.split(' ').map((name, i) => [name, [88, 18.2 + i * PITCH]])), shape: 'tilt' };

/** A slide potentiometer: 25 mm longer than the way of its handle, which is 30 mm unless said. */
function slider(travel) {
  const way = Math.min(200, Math.max(5, Number(travel) || 30));
  return { size: [(way + 25) * MM, 29 * MM], way: way * MM, pins: { VCC: [1, 43], SIG: [1, 63], GND: [93.6 + way * MM, 43] }, shape: 'slider' };
}

/** The two ends of the handle's way, from the left of the part. */
export const slideEnds = part => [(part.size[0] - part.way) / 2, (part.size[0] + part.way) / 2];

const RGB = { size: [44, 72], pins: { R: [8, 64], COM: [17.6, 70], G: [27.2, 64], B: [36.8, 64] }, shape: 'rgb' };

/** A display of 1 to 4 digits, with its pins where the real ones have them. */
function digits(count) {
  const n = Math.min(4, Math.max(1, Number.parseInt(count, 10) || 1)), width = 48 * n, middle = width / 2;
  const row = (names, y) => { const list = names.split(' '); return line(names, middle - ((list.length - 1) * PITCH) / 2, y); };
  const pins = n === 1
    ? { ...row('G F COM.1 A B', 2), ...row('E D COM C DP', 92) }
    : { ...row(['DIG1 A F DIG2', 'DIG1 A F DIG2 DIG3 B', 'DIG1 A F DIG2 DIG3 B'][n - 2], 2), ...row([`E D DP C G${n === 2 ? ' B' : ''}`, 'E D DP C G', 'E D DP C G DIG4'][n - 2], 92), CLN: [width - 3, 47] };
  if (n === 1) pins['COM.2'] = pins.COM;
  return { size: [width, 94], pins, digits: n, shape: 'digits' };
}

/** Pixels in a circle, as large as it takes. */
function ring(count) {
  const n = Math.min(256, Math.max(1, Number.parseInt(count, 10) || 16)), radius = Math.max(24, (n * 20) / (2 * Math.PI)), width = 2 * radius + 26;
  return { size: [width, width + 8], pins: line('GND VCC DIN DOUT', width / 2 - 14.4, width + 6), pixels: n, radius, shape: 'ring' };
}

// A 2.8 inch TFT on its board, and 8 x 8 modules of 32 mm in a row with the input at the right, as
// the Parola and FC-16 modules have it. These sizes are ours.
const TFT = { size: [196, 290], pins: line('VCC GND CS RST D/C MOSI SCK LED MISO', 59.6, 284), glass: [10, 14, 176, 235], shape: 'tft' };

/** MAX7219 modules side by side. */
function modules(chain) {
  const n = Math.min(32, Math.max(1, Number.parseInt(chain, 10) || 1)), width = 122 * n + 38;
  const pins = { ...Object.fromEntries('VCC GND DIN CS CLK'.split(' ').map((name, i) => [name, [width - 3, 23 + i * PITCH * 2]])), DOUT: [3, 61.4] };
  return { size: [width, 122], pins, units: n, shape: 'matrix' };
}

/** A panel of WS2812 pixels. The room for one goes by the size of its package (our choice). */
function panel({ rows, cols, pixelSize }) {
  const count = text => Math.min(1024, Math.max(1, Number.parseInt(text, 10) || 8));
  const down = count(rows), across = Math.min(count(cols), Math.floor(1024 / down));
  const pitch = { 2020: 10, 3535: 15 }[pixelSize] ?? 20, width = Math.max(48, across * pitch + 8), height = down * pitch + 18;
  return { size: [width, height], pins: line('DIN VDD VSS DOUT', width / 2 - 14.4, height - 3), rows: down, cols: across, pitch, shape: 'panel' };
}

/** Column and row of pixel `k`, counted from 0 along the chain, on a panel `cols` wide. */
export function pixelPlace(k, cols, layout) {
  const row = Math.floor(k / cols), along = k % cols;
  return [layout === 'serpentine' && row % 2 ? cols - 1 - along : along, row];
}

/** A motor seen at its shaft. A NEMA frame is its number in tenths of an inch wide (NEMA ICS 16). */
function stepper(size) {
  const frame = [8, 11, 14, 17, 23, 34].includes(Number(size)) ? Number(size) : 23;
  const width = frame * 0.1 * 96;
  return { size: [width, width + 8], pins: line('A- A+ B+ B-', width / 2 - 1.5 * PITCH, width + 6), shape: 'stepper' };
}

// The usual module, 15.2 by 20.3 mm with two rows of eight pins half an inch apart. The two
// ground pins have their places; a diagram may name the upper one `GND`.
const A4988 = (() => {
  const right = 'VMOT GND.2 2B 2A 1A 1B VDD GND.1', size = [57.6, 76.8];
  const pins = {
    ...rows(...size, 4.8, 4.8, 'ENABLE MS1 MS2 MS3 RESET SLEEP STEP DIR', right).pins,
  };
  pins.GND = pins['GND.1'];
  return { size, pins, shape: 'a4988' };
})();

// Infrared and the scale: our own sizes. The remote has its 20 keys in seven rows.
const IR_RECEIVER = { size: [48, 76], pins: line('GND VCC DAT', 14.4, 74), shape: 'irreceiver' };
export const REMOTE_KEYS = ['Power', 'Menu', 'Test', 'Plus', 'Back', 'Previous', 'Play', 'Next', '0', 'Minus', 'C', '1', '2', '3', '4', '5', '6', '7', '8', '9'];
const IR_REMOTE = { size: [130, 292], pins: {}, shape: 'irremote' };

/** A converter board with its load cell above; `range` is what the cell takes, in kilograms. */
function scale(type) {
  return { size: [164, 142], pins: line('VCC DT SCK GND', 67.6, 140), range: type === '5kg' ? 5 : 50, shape: 'scale' };
}

// XIAO boards are 17.8 by 21 mm with their USB socket above (Seeed's pages). The Rust board has
// 16 pins at the left and 12 at the right; its size is our own.
const xiao = look => ({ ...rows(17.8 * MM, 21 * MM, 2.9 * MM, 1.3 * MM, 'D0 D1 D2 D3 D4 D5 D6', '5V GND 3V3 D10 D9 D8 D7'), look });
// Arduino Zero: the outline and headers of the Uno layout, 2.7 by 2.1 inch with the USB socket at
// the left. Places in thousandths of an inch from the left edge; the ICSP header is near the right.
const ZERO = (() => {
  const mil = 0.096, pins = {};
  const row = (names, from, y) => names.split(' ').forEach((name, i) => { pins[name] = [from * mil + i * PITCH, y]; });
  row('SCL SDA AREF GND.1 13 12 11 10 9 8', 740, PITCH);
  row('7 6 5 4 3 2 1 0', 1800, PITCH);
  // The first hole of the power header, ATN, is not connected to anything here.
  row('IOREF RESET 3.3V 5V GND.2 GND.3 VIN', 1200, 201.6 - PITCH);
  row('A0 A1 A2 A3 A4 A5', 2000, 201.6 - PITCH);
  for (const [i, pair] of [['MISO', '3.3V.2'], ['SCK', 'MOSI'], ['RESET.2', 'GND.4']].entries()) row(pair.join(' '), 2500, 900 * mil + i * PITCH);
  return { size: [259.2, 201.6], pins, shape: 'controller', look: 'zero' };
})();
// Arduino Uno R3: the same outline and headers without an ICSP header of its own pins; the two holes
// of the I2C bus are A4 and A5 once more.
const UNO = (() => {
  const mil = 0.096, pins = {};
  const row = (names, from, y) => names.split(' ').forEach((name, i) => { pins[name] = [from * mil + i * PITCH, y]; });
  row('A5.2 A4.2 AREF GND.1 13 12 11 10 9 8', 740, PITCH);
  row('7 6 5 4 3 2 1 0', 1800, PITCH);
  row('IOREF RESET 3.3V 5V GND.2 GND.3 VIN', 1200, 201.6 - PITCH);
  row('A0 A1 A2 A3 A4 A5', 2000, 201.6 - PITCH);
  return { size: [259.2, 201.6], pins, shape: 'controller', look: 'uno' };
})();
// Arduino Nano: 18 by 45 mm, two rows of fifteen pins 0.6 inch apart, seen with the USB socket above.
const NANO = { ...rows(18 * MM, 45 * MM, (45 * MM - 14 * PITCH) / 2, (18 * MM - 6 * PITCH) / 2, '13 3.3V AREF A0 A1 A2 A3 A4 A5 A6 A7 5V RESET GND.1 VIN', '12 11 10 9 8 7 6 5 4 3 2 GND.2 RESET.2 0 1'), look: 'nano' };
const RUST = (() => {
  const size = [23 * MM, 51 * MM], inset = 1.3 * MM, first = 8;
  const column = (names, x, from) => Object.fromEntries(names.split(' ').map((name, i) => [name, [x, from + i * PITCH]]));
  const pins = { ...column('RST 3V3 NC.1 GND 0 1 2 3 4 5 6 7 8.1 21 20 9', inset, first), ...column('VBAT EN VBUS NC.2 NC.3 NC.4 NC.5 NC.6 18 19 8.2 10', size[0] - inset, first + 4 * PITCH) };
  return { size, pins, shape: 'controller', look: 'rust' };
})();

// Both STM32 boards: order of the pins and outlines from stm32-base.org, rows 15.24 mm apart, seen with
// the USB socket above.
const pill = (width, right, look) => ({ ...rows(width * MM, 52.8 * MM, 2.27 * MM, ((width - 15.24) / 2) * MM, 'B12 B13 B14 B15 A8 A9 A10 A11 A12 A15 B3 B4 B5 B6 B7 B8 B9 5V.1 GND.1 3V3.1', right), look });
const BLUE_PILL = pill(23, 'GND.2 GND.3 3V3.2 R B11 B10 B1 B0 A7 A6 A5 A4 A3 A2 A1 A0 C15 C14 C13 VB', 'bluepill');

// Boards of our own list. Pins on the 2.54 mm grid, outlines about as large as the boards that are sold.
const edge = (names, width, height, x, y, shape) => ({ size: [width, height], pins: line(names, x, y), shape });
const sides = (left, right, width, height, x, y, shape) => ({ ...rows(width, height, y, x, left, right), shape });
const SWITCH8 = sides('VIN GND SDA SCL RST A0 A1 A2 SD0 SC0 SD1 SC1', 'SC7 SD7 SC6 SD6 SC5 SD5 SC4 SD4 SC3 SD3 SC2 SD2', 76.8, 120, 4.8, 7.2, 'mux');
const LASER = edge('VIN GND SCL SDA GPIO1 XSHUT', 94, 40, 23, 33.5, 'laser');
const DAC = { size: [120, 66], pins: { ...line('SCK BCK DIN LCK GND VIN', 36, 60), ...line('LOUT GND.2 ROUT', 50.4, 6) }, shape: 'dac' };
const MICROPHONE = { size: [56, 56], pins: { ...line('L/R WS SCK', 18.4, 8.8), ...line('SD VDD GND', 18.4, 47.2) }, shape: 'microphone' };
const PLAYER = sides('VCC RX TX DAC_R DAC_L SPK2 GND SPK1', 'BUSY USB- USB+ ADKEY2 ADKEY1 IO2 GND.2 IO1', 76.8, 78, 4.8, 5.4, 'player');
const AMPLIFIER = { size: [72, 70], pins: { ...line('LRC BCLK DIN GAIN SD GND VIN', 7.2, 64), 'OUT+': [31.2, 6], 'OUT-': [40.8, 6] }, shape: 'amplifier' };
const SPEAKER = { size: [120, 132], pins: line('1 2', 55.2, 128), shape: 'speaker' };

const KINDS = {
  'simple-tca9548a': SWITCH8,
  'simple-vl53l0x': LASER,
  'simple-pcm5102': DAC,
  'simple-inmp441': MICROPHONE,
  'simple-dfplayer': PLAYER,
  'simple-max98357a': AMPLIFIER,
  'simple-speaker': SPEAKER,
  'simple-sn65hvd230': CAN,
  'simple-mcp2515': CAN_SPI,
  'simple-capacitor': CAPACITOR,
  'simple-diode': DIODE,
  'simple-npn': transistor('E B C'),
  'simple-pnp': transistor('E B C'),
  'simple-nmos': TO220,
  'simple-dip8': dip8('1 2 3 4', '8 7 6 5'),
  'simple-cd4017': dip16('Q5 Q1 Q0 Q2 Q6 Q7 Q3 VSS', 'VDD RST CLK INH COUT Q9 Q4 Q8'),
  'simple-ne555': dip8('GND TRIG OUT RESET', 'VCC DISCH THRES CONT'),
  'simple-lm393': dip8('1OUT 1IN- 1IN+ GND', 'VCC 2OUT 2IN- 2IN+'),
  'wokwi-ili9341': TFT,
  'wokwi-max7219-matrix': modules(1),
  'wokwi-led-matrix': panel({}),
  'wokwi-ir-receiver': IR_RECEIVER,
  'wokwi-ir-remote': IR_REMOTE,
  'wokwi-hx711': scale(),
  'wokwi-stepper-motor': stepper(),
  'wokwi-a4988': A4988,
  'wokwi-analog-joystick': JOYSTICK,
  'wokwi-ky-040': ENCODER,
  'wokwi-photoresistor-sensor': EYE,
  'wokwi-gas-sensor': module4('gas'),
  'wokwi-flame-sensor': module4('flame'),
  'wokwi-small-sound-sensor': module4('sound'),
  'wokwi-big-sound-sensor': module4('sound', 196),
  'wokwi-heart-beat-sensor': HEART,
  'wokwi-ntc-temperature-sensor': NTC,
  'wokwi-pir-motion-sensor': PIR,
  'wokwi-relay-module': RELAY,
  'wokwi-tm1637-7segment': TM1637,
  'wokwi-ks2e-m-dc5': DPDT,
  'wokwi-gate-not': logic('IN', 'OUT', 'gate'),
  'wokwi-gate-and-2': GATE,
  'wokwi-gate-or-2': GATE,
  'wokwi-gate-nand-2': GATE,
  'wokwi-gate-nor-2': GATE,
  'wokwi-gate-xor-2': GATE,
  'wokwi-gate-xnor-2': GATE,
  'wokwi-mux-2': logic('A B', 'OUT', 'gate', { SEL: [38.4, 48] }),
  'wokwi-flip-flop-d': flop(),
  'wokwi-flip-flop-dr': flop({ R: [38.4, 48] }),
  'wokwi-flip-flop-dsr': flop({ S: [38.4, 0], R: [38.4, 48] }),
  'wokwi-clock-generator': { size: [48, 38.4], pins: { CLK: [48, 19.2] }, shape: 'clock' },
  'wokwi-mpu6050': IMU,
  'wokwi-ds1307': RTC,
  'wokwi-74hc595': HC595,
  'wokwi-dip-switch-8': DIP,
  'wokwi-led-bar-graph': BAR,
  'wokwi-microsd-card': SDCARD,
  'wokwi-tilt-switch': TILT,
  'wokwi-rgb-led': RGB,
  'wokwi-7segment': digits(1),
  'wokwi-led-ring': ring(16),
  'wokwi-servo': SERVO,
  'wokwi-hc-sr04': SONAR,
  'wokwi-dht22': DHT22,
  'wokwi-membrane-keypad': KEYPAD,
  'wokwi-pi-pico': { ...PICO, look: 'pico' },
  'board-pi-pico-w': { ...PICO, look: 'picow' },
  'wokwi-pi-pico-w': { ...PICO, look: 'picow' },
  'board-xiao-esp32-c3': xiao('xiaoc3'),
  'board-xiao-esp32-s3': xiao('xiaos3'),
  'board-xiao-esp32-c6': xiao('xiaoc6'),
  'board-xiao-samd21': xiao('xiaosamd'),
  'seeed-xiao-samd21': xiao('xiaosamd'),
  'board-arduino-zero': ZERO,
  'wokwi-arduino-uno': UNO,
  'wokwi-arduino-nano': NANO,
  'board-stm32-bluepill': BLUE_PILL,
  'stm32-bluepill': BLUE_PILL,
  'board-stm32-blackpill': pill(20.8, '5V.2 GND.2 3V3.2 B10 B2 B1 B0 A7 A6 A5 A4 A3 A2 A1 A0 R C15 C14 C13 VB', 'blackpill'),
  'board-esp32-c3-rust-1': RUST,
  'board-esp32-devkit-c-v4': { ...rows(28 * MM, 54.4 * MM, 23, 5, '3V3 EN VP VN 34 35 32 33 25 26 27 14 12 GND.1 13 D2 D3 CMD 5V', 'GND.2 23 22 TX RX 21 GND.3 19 18 5 17 16 4 0 2 15 D1 D0 CLK'), look: 'esp32' },
  'wokwi-esp32-devkit-v1': { ...DEVKIT_V1, look: 'esp32' },
  'board-esp32-devkit-v1': { ...DEVKIT_V1, look: 'esp32' },
  'board-esp32-s3-devkitc-1': { ...rows(25.4 * MM, 63 * MM, 24, 4, '3V3.1 3V3.2 RST 4 5 6 7 15 16 17 18 8 3 46 9 10 11 12 13 14 5V GND.1', 'GND.2 TX RX 1 2 42 41 40 39 38 37 36 35 0 45 48 47 21 20 19 GND.3 GND.4'), look: 's3' },
  'board-esp32-c3-devkitm-1': { ...rows(25.4 * MM, 42 * MM, 12, 4, 'GND.1 3V3.1 3V3.2 2 3 GND.2 RST GND.3 0 1 10 GND.4 5V.1 5V.2 GND.5', 'GND.6 TX RX GND.7 9 8 GND.8 7 6 5 4 GND.9 18 19 GND.10'), look: 'c3' },
  'board-esp32-c6-devkitc-1': { ...rows(25.4 * MM, 52 * MM, 26, 4, '3V3 RST 4 5 6 7 0 1 8 10 11 2 3 5V GND.1 NC', 'GND.2 TX RX 15 23 22 21 20 19 18 9 GND.3 13 12 GND.4 NC.2'), look: 'c6' },
  'wokwi-led': { size: [40, 50], pins: { A: [25, 42], C: [15, 42] }, shape: 'led' },
  'wokwi-resistor': { size: [59, 11.4], pins: { 1: [0, 5.7], 2: [58.8, 5.7] }, shape: 'resistor' },
  'wokwi-pushbutton': BUTTON,
  'wokwi-pushbutton-6mm': { size: [28, 28], pins: { '1.l': [0, 7], '2.l': [0, 21], '1.r': [28, 7], '2.r': [28, 21] }, shape: 'button' },
  'wokwi-potentiometer': POT,
  'wokwi-slide-potentiometer': slider(30),
  'wokwi-slide-switch': { size: [32, 35], pins: line('1 2 3', 6.5, 34, 9.5), shape: 'slide' },
  'wokwi-buzzer': { size: [64, 84], pins: line('1 2', 27, 84, 10), shape: 'buzzer' },
  'wokwi-neopixel': { size: [21.4, 19], pins: { VDD: [1, 3.5], DOUT: [1, 16], VSS: [20.4, 16], DIN: [20.4, 3.5] }, shape: 'pixel' },
  'board-ssd1306': { size: [103, 104], pins: line('GND VCC SCL SDA', 37, 7), glass: [7, 20, 89, 46], shape: 'display' },
  'wokwi-ssd1306': { size: [150, 116], pins: line('DATA CLK DC RST CS 3V3 VIN GND', 36.5, 12.5, 9.57), glass: [11, 28, 128, 66], shape: 'display' },
  'wokwi-ds18b20': DS18B20,
  'board-ds18b20': DS18B20,
  'wokwi-gnd': { size: [20, 16], pins: { GND: [10, 0] }, shape: 'gnd' },
  'wokwi-vcc': { size: [20, 16], pins: { VCC: [10, 16] }, shape: 'vcc' },
  'wokwi-junction': { size: [6, 6], pins: { J: [3, 3] }, shape: 'junction' },
};

const BREADBOARDS = {
  'wokwi-breadboard': { columns: 63, size: [624, 208], x: 14.4, a: 51.2, rail: { holes: 50, from: 2 } },
  'wokwi-breadboard-half': { columns: 30, size: [310, 208], x: 15.8, a: 51.2, rail: { holes: 25, from: 0 } },
  'wokwi-breadboard-mini': { columns: 17, size: [178, 132], x: 12.2, a: 13.2, rail: null },
};
const RAILS = { tp: -3.5, tn: -2.5, bp: 13.5, bn: 14.5 };

/** Place of a hole such as `12t.a` or `tp.3` on its board, or null. */
export function hole(type, name) {
  const board = BREADBOARDS[type];
  const [, first, second] = name.match(/^(\w+)\.(\w+)$/) ?? [];
  if (!board || !first) return null;
  if (Object.hasOwn(RAILS, first)) {
    const n = Number(second);
    if (!board.rail || !(n >= 1 && n <= board.rail.holes)) return null;
    // Five holes, then one place without.
    return [board.x + (board.rail.from + n - 1 + Math.floor((n - 1) / 5)) * PITCH, board.a + RAILS[first] * PITCH];
  }
  const column = parseInt(first, 10), row = 'abcdefghij'.indexOf(second);
  if (!(column >= 1 && column <= board.columns) || row < 0 || second.length !== 1 || first !== `${column}${row < 5 ? 't' : 'b'}`) return null;
  // The two halves are 0.3 inch apart.
  return [board.x + (column - 1) * PITCH, board.a + (row + (row > 4 ? 2 : 0)) * PITCH];
}

/** All holes of a board. */
export function holes(type) {
  const board = BREADBOARDS[type], all = [];
  for (let c = 1; c <= board.columns; c++) for (const row of 'abcdefghij') all.push(hole(type, `${c}${row < 'f' ? 't' : 'b'}.${row}`));
  if (board.rail) for (const rail in RAILS) for (let n = 1; n <= board.rail.holes; n++) all.push(hole(type, `${rail}.${n}`));
  return all;
}

// ---------------------------------------------------------------- the drawing

const round = n => Math.round(n * 10) / 10;

/** A place on a part, turned with it around its middle. */
export function turned(part, [x, y]) {
  const angle = (part.rotate * Math.PI) / 180, [w, h] = part.size;
  const dx = x - w / 2, dy = y - h / 2, cos = Math.cos(angle), sin = Math.sin(angle);
  return [round(part.x + w / 2 + dx * cos - dy * sin), round(part.y + h / 2 + dx * sin + dy * cos)];
}

/** Corners of a wire: moves from its start, then `*`, then the moves that lead to its end. */
export function route(from, to, path) {
  const star = path.indexOf('*');
  const walk = (start, moves) => {
    const points = [start];
    let last = null;
    for (const move of moves) {
      const [, way, length] = move.match(/^([hv])(-?[\d.]+)$/) ?? [];
      if (!way) continue;
      const [x, y] = points.at(-1), n = Number(length);
      points.push(way === 'h' ? [round(x + n), y] : [x, round(y + n)]);
      last = way;
    }
    return { points, last };
  };
  const head = walk(from, star < 0 ? path : path.slice(0, star));
  const tail = walk(to, star < 0 ? [] : path.slice(star + 1).reverse());
  const [x1, y1] = head.points.at(-1), [x2, y2] = tail.points.at(-1);
  const corner = [];
  if (Math.abs(x1 - x2) > 0.5 && Math.abs(y1 - y2) > 0.5) corner.push(head.last === 'h' ? [x1, y2] : [x2, y1]);
  return [...head.points, ...corner, ...tail.points.reverse()].filter((p, i, all) => !i || p[0] !== all[i - 1][0] || p[1] !== all[i - 1][1]);
}

/** What a part without a drawing of its own gets: a box with the pins that have wires. */
function unknown(pins, type) {
  const width = Math.max(type.length * 5.4 + 14, pins.length * 24 + 8, 70);
  return { size: [width, 44], pins: Object.fromEntries(pins.map((name, i) => [name, [(width * (i + 0.5)) / pins.length, 44]])), shape: 'unknown' };
}

/** Size, pins and shape of a part of this type, or null if there is no drawing of it. A breadboard has no pins here. */
export function lookOf(type, attrs = {}) {
  if (Object.hasOwn(BREADBOARDS, type)) return { ...BREADBOARDS[type], pins: {}, shape: 'breadboard' };
  if (Object.hasOwn(LCDS, type)) return LCDS[type][attrs.pins === 'i2c' ? 'i2c' : 'full'];
  if (type === 'wokwi-7segment') return digits(attrs.digits);
  if (type === 'wokwi-led-ring') return ring(attrs.pixels);
  if (type === 'wokwi-slide-potentiometer') return slider(attrs.travelLength);
  if (type === 'wokwi-max7219-matrix') return modules(attrs.chain);
  if (type === 'wokwi-led-matrix') return panel(attrs);
  if (type === 'wokwi-stepper-motor') return stepper(attrs.size);
  if (type === 'wokwi-hx711') return scale(attrs.type);
  if (type === 'wokwi-membrane-keypad' && String(attrs.columns) === '3') return KEYPAD3;
  const known = Object.hasOwn(KINDS, type) ? KINDS[type] : null;
  if (type === 'wokwi-led' && String(attrs.flip ?? '') === '1') return { ...known, pins: { A: [15, 42], C: [25, 42] } };
  return known;
}
/** Every type that has a drawing. */
export const drawable = () => [...new Set([...Object.keys(BREADBOARDS), ...Object.keys(LCDS), ...Object.keys(KINDS)])];

/**
 * Everything with its place. `parts` have `x y size rotate pins shape`, `wires` have `points`
 * and `color`, `box` is what the drawing covers.
 */
export function plan(diagram) {
  const boards = new Map(), parts = new Map(), used = new Map();
  const split = end => [end.slice(0, end.indexOf(':')), end.slice(end.indexOf(':') + 1)];
  for (const end of diagram.wires.flatMap(w => [w.from, w.to])) {
    const [id, pin] = split(end);
    if (!used.has(id)) used.set(id, new Set());
    used.get(id).add(pin);
  }
  for (const part of diagram.parts) {
    const at = { id: part.id, type: part.type, attrs: part.attrs, x: part.left, y: part.top, rotate: part.rotate };
    if (Object.hasOwn(BREADBOARDS, part.type)) {
      const { size, columns } = BREADBOARDS[part.type];
      boards.set(part.id, { ...at, size, columns });
      continue;
    }
    if (part.type === 'wokwi-text') {
      const lines = String(part.attrs.text ?? '').split('\n');
      parts.set(part.id, { ...at, shape: 'text', lines, pins: {}, size: [Math.max(...lines.map(l => l.length)) * 7.5, lines.length * 17] });
      continue;
    }
    const known = lookOf(part.type, part.attrs) ?? unknown([...(used.get(part.id) ?? [])], part.type), pins = { ...known.pins };
    // A name that our list lacks still gets a place, so its wire is seen.
    const strange = [...(used.get(part.id) ?? [])].filter(name => !Object.hasOwn(pins, name));
    strange.forEach((name, i) => { pins[name] = [known.size[0] / 2 + i * PITCH, known.size[1]]; });
    parts.set(part.id, { ...at, ...known, pins });
  }

  const place = end => {
    const [id, pin] = split(end);
    const board = boards.get(id), part = parts.get(id);
    const spot = board ? hole(board.type, pin) : part?.pins[pin];
    return spot ? turned(board ?? part, spot) : null;
  };

  // Parts that sit in a breadboard are moved until their pins meet the holes: our sizes are not
  // to the pixel those of the diagram.
  const plugged = new Set(), pulls = new Map();
  for (const wire of diagram.wires) {
    if (!wire.path.includes('$bb')) continue;
    const [end, other] = boards.has(split(wire.from)[0]) ? [wire.to, wire.from] : [wire.from, wire.to];
    const pin = place(end), socket = place(other), id = split(end)[0];
    if (!pin || !socket || !parts.has(id)) continue;
    plugged.add(wire);
    if (!pulls.has(id)) pulls.set(id, []);
    pulls.get(id).push([socket[0] - pin[0], socket[1] - pin[1]]);
  }
  for (const [id, list] of pulls) {
    const mean = i => list.reduce((sum, pull) => sum + pull[i], 0) / list.length;
    const part = parts.get(id);
    part.x += mean(0);
    part.y += mean(1);
  }

  const wires = [];
  for (const wire of diagram.wires) {
    if (plugged.has(wire)) continue;
    const from = place(wire.from), to = place(wire.to);
    // The serial monitor is not on the drawing.
    if (!from || !to) continue;
    wires.push({ n: diagram.wires.indexOf(wire), from, to, laid: wire.path.length > 0, points: route(from, to, wire.path), color: wireColor(wire.color), end: wire.from, title: `${wire.from} to ${wire.to}` });
  }
  // Wires without a way of their own go around the parts, if the short way leads over one.
  const boxes = [...parts.values()].filter(({ shape }) => shape !== 'text').map(part => {
    const ends = [[0, 0], [part.size[0], 0], [0, part.size[1]], part.size].map(corner => turned(part, corner));
    const [xs, ys] = [0, 1].map(i => ends.map(end => end[i]));
    return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
  });
  if (wires.some(({ laid, points }) => !laid && crosses(points, boxes))) {
    const ways = layWires(wires.map(({ from, to, laid, points }) => ({ from, to, points: laid ? points : undefined })), boxes);
    wires.forEach((wire, i) => { if (ways[i]) wire.points = ways[i]; });
  }

  const corners = [...boards.values(), ...parts.values()].flatMap(p => [[0, 0], [p.size[0], 0], [0, p.size[1]], p.size].map(c => turned(p, c)));
  corners.push(...wires.flatMap(w => w.points));
  const xs = corners.map(c => c[0]), ys = corners.map(c => c[1]), margin = 14;
  const x = Math.min(...xs, Infinity) - margin, y = Math.min(...ys, Infinity) - margin;
  const box = corners.length ? { x, y, w: Math.max(...xs) + margin - x, h: Math.max(...ys) + margin - y } : { x: 0, y: 0, w: 100, h: 60 };
  // Where a probe can be put.
  const ends = [...new Set(diagram.wires.flatMap(wire => [wire.from, wire.to]))].filter(end => parts.has(split(end)[0]));
  const pins = ends.map(end => ({ end, at: place(end) })).filter(({ at }) => at);
  return { boards: [...boards.values()], parts: [...parts.values()], wires, pins, box };
}

/** Colours as the diagram names them; anything else becomes the editor's usual green. */
export const wireColor = color => (/^[a-z]+$|^#[0-9a-f]{3,8}$/i.test(color) ? color : 'green');

/** Lit pixels as one SVG path of runs, in pixel units. */
export function litPath(rgb, width, height) {
  let path = '';
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const lit = i => rgb[(y * width + i) * 3] > 100;
      if (!lit(x)) continue;
      const from = x;
      while (x < width && lit(x)) x++;
      path += `M${from} ${y}h${x - from}v1h${from - x}z`;
    }
  }
  return path;
}

/** The keys of a keypad with 3 or 4 columns: name and middle, on a part of that width. */
export function keypadKeys(columns) {
  const four = String(columns) !== '3';
  const names = four ? '123A456B789C*0#D' : '123456789*0#', across = four ? 4 : 3;
  const left = ((four ? KEYPAD : KEYPAD3).size[0] - (across - 1) * 58) / 2;
  return [...names].map((name, i) => ({ name, x: left + (i % across) * 58, y: 40 + Math.floor(i / across) * 58 }));
}

/** What the person can set on a sensor, by shape. The part's state has the same names as `do`. */
export const SLIDERS = {
  scale: [{ do: 'load', label: 'weight', min: 0, max: 50, step: 0.01, unit: 'kg', start: 0 }],
  sonar: [{ do: 'distance', label: 'distance', min: 2, max: 400, step: 1, unit: 'cm', attr: 'distance', start: 400 }],
  laser: [{ do: 'distance', label: 'distance', min: 30, max: 2000, step: 1, unit: 'mm', attr: 'distance', start: 200 }],
  microphone: [
    { do: 'spl', label: 'loudness', min: 30, max: 120, step: 1, unit: 'dB', attr: 'spl', start: 60 },
    { do: 'hz', label: 'pitch', min: 60, max: 15000, step: 0.01, unit: 'Hz', attr: 'hz', start: 1000, powers: true },
  ],
  ntc: [{ do: 'temp', label: 'temperature', min: -24, max: 80, step: 0.1, unit: '°C', attr: 'temperature', start: 24 }],
  // Light is felt by its power of ten.
  light: [{ do: 'lux', label: 'light', min: 0.1, max: 100000, step: 0.05, unit: 'lux', attr: 'lux', start: 500, powers: true }],
  gas: [{ do: 'ppm', label: 'gas', min: 100, max: 100000, step: 0.05, unit: 'ppm', attr: 'ppm', start: 400, powers: true }],
  flame: [{ do: 'level', label: 'flame', min: 0, max: 100, step: 1, unit: '%', attr: 'level', start: 0 }],
  sound: [{ do: 'level', label: 'sound', min: 0, max: 100, step: 1, unit: '%', attr: 'level', start: 0 }],
  heart: [{ do: 'bpm', label: 'heart', min: 40, max: 180, step: 1, unit: 'bpm', attr: 'bpm', start: 70 }],
  // The state of the motion sensor has the names of its commands. The ranges are those it starts with.
  imu: [
    ...['X', 'Y', 'Z'].map(axis => ({ do: `accel${axis}`, label: `acceleration ${axis}`, min: -2, max: 2, step: 0.01, unit: 'g', attr: `accel${axis}`, start: axis === 'Z' ? 1 : 0 })),
    ...['X', 'Y', 'Z'].map(axis => ({ do: `rotation${axis}`, label: `rotation ${axis}`, min: -250, max: 250, step: 1, unit: '°/s', attr: `rotation${axis}`, start: 0 })),
    { do: 'temp', label: 'temperature', min: -40, max: 85, step: 0.1, unit: '°C', attr: 'temperature', start: 24 },
  ],
  dht: [
    { do: 'temp', label: 'temperature', min: -40, max: 80, step: 0.1, unit: '°C', attr: 'temperature', start: 24 },
    { do: 'humidity', label: 'humidity', min: 0, max: 100, step: 0.1, unit: '%', attr: 'humidity', start: 40 },
  ],
};

/**
 * The clocks that start at the time of this computer, as `[id, time]`: those without an `initTime`
 * of their own. The engine itself knows no time of day, so the page tells it.
 */
export function clockStarts(diagram, now) {
  const two = n => String(n).padStart(2, '0');
  const time = `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())}T${two(now.getHours())}:${two(now.getMinutes())}:${two(now.getSeconds())}`;
  return diagram.parts.filter(p => p.type === 'wokwi-ds1307' && String(p.attrs.initTime || 'now').trim() === 'now').map(p => [p.id, time]);
}

/** Angle of a knob for a place between 0 and 1, and back; it turns 270 degrees. */
export const knobAngle = at => -135 + 270 * at;
export function knobPlace(dx, dy) {
  const angle = (Math.atan2(dx, -dy) * 180) / Math.PI;
  return Math.min(1, Math.max(0, (angle + 135) / 270));
}
