import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

import { handling, rings, shapeOf, statesOf, supplyOf, withSupply } from '../pcb.js';
import { centre, code, extentOf, lampsAlong, plan, stripOf, stripPlace, turned } from '../packages.js';
import { createWasmEngine } from '../wasm-engine.js';
import { pickBoard, wanted } from '../wokwi.js';

const file = (name, text = '') => ({ name, bytes: new TextEncoder().encode(text) });

test('a dropped KiCad folder gives the board, its settings and the programs', () => {
  const files = [file('my/a.kicad_pcb', '(property "Value" "RP2040")'), file('my/project.json', '{}'), file('my/build/app.elf'), file('my/build/bootloader.bin'), file('my/diagram.txt')];
  const board = pickBoard(files);
  assert.deepEqual(board.files.map(f => f.name), ['my/a.kicad_pcb', 'my/project.json', 'my/build/app.elf']);
  assert.equal(board.needsRom, true);
  assert.equal(pickBoard([file('b.kicad_pcb', '(property "Value" "ESP32-C3")')]).needsRom, false);
  for (const words of ['(descr "Molex PicoBlade, Pico")', '(property "Value" "PicoBlade")']) assert.equal(pickBoard([file('b.kicad_pcb', words)]).needsRom, false);
  for (const words of ['(fp_text value RP2040 (at 0 0))', '(property "Value" "Raspberry Pi Pico W")']) assert.equal(pickBoard([file('b.kicad_pcb', words)]).needsRom, true);
  assert.equal(pickBoard([file('diagram.json')]), null);
});

test('copies that KiCad saves on its own are not taken', () => {
  assert.ok(wanted('my/a.kicad_pcb'));
  assert.ok(!wanted('my/_autosave-a.kicad_pcb'));
  assert.ok(!wanted('my/a.kicad_sch'));
  assert.equal(pickBoard([file('_autosave-a.kicad_pcb')]), null);
});

test('two boards both reach the engine, which asks for one', () => {
  assert.equal(pickBoard([file('a.kicad_pcb'), file('b.kicad_pcb')]).files.length, 2);
});

test('the states of a module belong to its part', () => {
  const states = { U1: { kind: 'chip' }, 'U1.LED': { kind: 'led' }, U10: { kind: 'chip' } };
  assert.deepEqual(statesOf('U1', states).map(s => s.name), ['U1', 'U1.LED']);
  assert.equal(handling('switch'), 'flip');
  assert.equal(handling('chip'), null);
});

test('power can be put at another net without losing other settings', () => {
  const settings = { board: 'a.kicad_pcb', power: [{ net: 'VBUS', volts: 5 }] };
  assert.deepEqual(supplyOf(settings), { net: 'VBUS', volts: 5 });
  assert.deepEqual(withSupply(settings, '+3V3', 3.3), { board: 'a.kicad_pcb', power: [{ net: '+3V3', volts: 3.3, type: 'bench' }] });
  assert.equal(supplyOf(withSupply(settings, '', 0)), null);
  assert.equal(supplyOf(null), null);
});

const module = await WebAssembly.compile(fs.readFileSync(new URL('../studio.wasm', import.meta.url)));
/** Stands for the boot ROM, which is not part of the project: the board is only looked at. */
const rom = Uint8Array.from(Buffer.from('f0VMRgEBAQAAAAAAAAAAAAIAKAABAAAACQAAADQAAAAAAAAAAAAAADQAIAABAAAAAAAAAAEAAABUAAAAAAAAAAAAAAAQAAAAEAAAAAUAAAAEAAAAABAEIAkAAAD+5/7n/uf+5w==', 'base64'));

/** A board of an example as the engine hands it to the page. */
async function look(folder, board, ...more) {
  const files = [`${board}.kicad_pcb`, ...more].map(name => ({ name, bytes: fs.readFileSync(new URL(`../projects/${folder}/${name}`, import.meta.url)) }));
  return (await createWasmEngine(module).open({ id: folder, files, rom })).pcb;
}
const boards = {};
for (const folder of ['musickit', 'console', 'car', 'cubesat']) {
  for (const file of fs.readdirSync(new URL(`../projects/${folder}`, import.meta.url)).filter(name => name.endsWith('.kicad_pcb'))) {
    boards[`${folder}/${file.replace('.kicad_pcb', '')}`] = await look(folder, file.replace('.kicad_pcb', ''), ...(folder === 'musickit' ? ['project.json'] : []));
  }
}
const kit = boards['musickit/music-kit'];
const part = (pcb, id) => pcb.parts.find(one => one.id === id);
const near = (a, b, by = 0.1) => assert.ok(Math.abs(a - b) <= by, `${a} is not ${b}`);

test('every footprint of the examples has a drawing', () => {
  const missing = Object.entries(boards).flatMap(([name, pcb]) => pcb.parts.filter(one => !plan(one)).map(one => `${name} ${one.id} ${one.footprint}`));
  assert.deepEqual(missing, []);
});

test('a drawing lies on its pads and has about their size', () => {
  for (const [name, pcb] of Object.entries(boards)) {
    for (const one of pcb.parts) {
      const { ext } = plan(one);
      if (!ext) continue;
      const [x, y, w, h] = extentOf(one, ext), [, , bw, bh] = one.box, what = `${name} ${one.id}`;
      for (const pad of one.pads) {
        const [px, py] = centre(pad);
        assert.ok(px > x - 0.7 && px < x + w + 0.7 && py > y - 0.7 && py < y + h + 0.7, `${what}: a pad is outside`);
      }
      assert.ok(w <= bw + 40 && h <= bh + 40, `${what}: ${w} x ${h} over pads of ${bw} x ${bh}`);
      assert.ok(w >= bw * 0.6 && h >= bh * 0.6, `${what}: ${w} x ${h} under pads of ${bw} x ${bh}`);
    }
  }
});

test('drawings turn with their footprint', () => {
  const [x, y] = turned([1, 0], 90);
  near(x, 0);
  near(y, -1);
  // The amplifier stands where the board's own drawing has it.
  const [ax, ay, aw, ah] = extentOf(part(kit, 'PAM1'), plan(part(kit, 'PAM1')).ext);
  [[ax, 178.5], [ay, 109.34], [aw, 20], [ah, 29]].forEach(([a, b]) => near(a, b));
  // The development board is turned by a quarter: its antenna points to the right.
  const [dx, , dw, dh] = extentOf(part(kit, 'U2'), plan(part(kit, 'U2')).ext);
  near(dx + dw, 150.18);
  assert.ok(dw > dh);
});

test('the chips of a resistor read its value', () => {
  assert.deepEqual(['10k', '2.2k', '330', '120', '100k', '1M', '0'].map(code), ['103', '222', '331', '121', '104', '105', '0']);
});

test('the outline is closed, with its cut-outs and holes left open', () => {
  const loops = rings(kit.edges);
  for (const ring of loops) near(Math.hypot(ring[0][0] - ring.at(-1)[0], ring[0][1] - ring.at(-1)[1]), 0, 0.05);
  assert.equal(loops.length, 2);
  const shape = shapeOf(kit);
  assert.equal(shape.split('Z').length - 1, loops.length + kit.holes.length);
  // A board without an outline is its own rectangle.
  assert.equal(shapeOf({ box: [0, 0, 10, 5], edges: [], holes: [] }), 'M0 0L10 0L10 5L0 5Z');
});

test('each LED of the strip lies under its touch area, the first on the left', () => {
  const lamps = lampsAlong(stripOf(part(kit, 'LED1'), 7, kit), 7), areas = [...kit.areas].sort((a, b) => a.net.localeCompare(b.net));
  assert.equal(areas.length, 7);
  areas.forEach((area, i) => {
    near(lamps[i][0], centre(area)[0], 0.3);
    // Below the area, and above the parts that follow.
    assert.ok(lamps[i][1] - 5 > 96.8 && lamps[i][1] + 5 < part(kit, 'BT1').box[1] + 2);
  });
});

test('a strip that has no place of its own covers no other part', () => {
  const plug = part(kit, 'LED1'), others = kit.parts.filter(one => one !== plug).map(one => one.box);
  const { from, to } = stripPlace(plug, 7, others, kit.box);
  for (const [x, y, w, h] of others) assert.ok(x > to[0] + 4 || x + w < from[0] - 4 || y > from[1] + 5 || y + h < from[1] - 5);
  near(to[0] - from[0], 42);
});

test("common parts of KiCad's libraries are drawn to the size in their names", () => {
  const pads = (...at) => at.map(([x, y], i) => ({ name: String(i + 1), d: `M${x} ${y}h0` }));
  const size = (footprint, ...at) => {
    const [x1, y1, x2, y2] = plan({ footprint, at: [0, 0], angle: 0, value: '', pads: pads(...at) })?.ext ?? [];
    return [x2 - x1, y2 - y1].map(n => Math.round(n * 10) / 10);
  };
  assert.deepEqual(size('Package_DIP:DIP-8_W7.62mm', [0, 0], [7.62, 7.62]), [8.4, 9.9]);
  assert.deepEqual(size('Resistor_THT:R_Axial_DIN0207_L6.3mm_D2.5mm_P10.16mm_Horizontal', [0, 0], [10.16, 0]), [11.2, 2.5]);
  assert.deepEqual(size('Capacitor_THT:CP_Radial_D8.0mm_P3.50mm', [0, 0], [3.5, 0]), [8, 8]);
  assert.deepEqual(size('RF_Module:ESP32-WROOM-32', [-8.75, -8.25], [8.75, 8.25]), [18, 25.5]);
  // Pads that lie elsewhere belong to another part of that name.
  assert.equal(plan({ footprint: 'mine:ESP32-WROOM-32', at: [0, 0], angle: 0, value: '', pads: pads([0, 0], [25, 40]) }), null);
});

test('screw terminals, the XT60, the Ra-02 and a socketed DIP have drawings where their pads are', () => {
  const pads = (...at) => at.map(([x, y], i) => ({ name: String(i + 1), d: `M${x} ${y}h0` }));
  const ext = (footprint, ...at) => plan({ footprint, at: [0, 0], angle: 0, value: '', pads: pads(...at) })?.ext.map(n => Math.round(n * 100) / 100);
  assert.deepEqual(ext('TerminalBlock:TerminalBlock_bornier-2_P5.08mm', [0, 0], [5.08, 0]), [-2.54, -3.75, 7.62, 3.75]);
  assert.deepEqual(ext('Connector_AMASS:AMASS_XT60IPW-M_1x03_P7.20mm_Horizontal', [0, 0], [7.2, 0]), [-4.15, -16.35, 11.35, 0.95]);
  assert.deepEqual(ext('easyeda2kicad:WIRELM-SMD_RA-02-BL', [-7, 8], [7, -8]), [-8.5, -8.5, 8.5, 8.5]);
  // Pads about the middle: the socket goes there with them.
  const [x1, y1, x2, y2] = ext('PCM_SL_Devices:DIP-8_W7.62mm_IC_Socket', [-3.71, 0], [-3.71, 7.62], [3.81, 7.62], [3.81, 0]);
  assert.deepEqual([(x1 + x2) / 2, (y1 + y2) / 2].map(n => Math.round(n * 100) / 100), [0.05, 3.81]);
});
