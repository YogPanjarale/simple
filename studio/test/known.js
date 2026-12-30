// The parts that the engine knows, read from its own rules. `node test/known.js` writes them for the page.
import fs from 'node:fs';

const at = name => new URL(`../${name}`, import.meta.url), text = name => fs.readFileSync(at(name), 'utf8');
const RULES = '../engine/crates/board/src/parts/';
export const LIST = at('desk/known.json');

const KINDS = {
  mcu: 'chip with a program', ldo: 'voltage regulator', converter: 'voltage converter', charger: 'battery charger', protect: 'battery protection',
  mos: 'transistor', mos2: 'double transistor', bjt: 'transistor', diode: 'diode', led: 'LED', resistor: 'resistor', capacitor: 'capacitor', inductor: 'coil',
  button: 'button', switch: 'switch', selector: 'switch', jumper: 'jumper', relay: 'relay', pot: 'knob', encoder: 'knob', keypad: 'keypad',
  battery: 'battery', source: 'supply', heater: 'heater', fan: 'fan', dcmotor: 'motor', steppermotor: 'step motor', servo: 'servo',
  tmc2209: 'motor driver', drv8833: 'motor driver', tb6612: 'motor driver', l298: 'motor driver', uln2003: 'motor driver', a4988: 'motor driver',
  ws2812: 'colour LED', apa102: 'colour LED', tlc5947: 'LED driver', pca9685: 'servo and LED driver', ht16k33: 'display driver',
  ssd1306: 'display', st7789: 'display', st7735: 'display', st7920: 'display', pcd8544: 'display', lcd: 'text display',
  buzzer: 'buzzer', speaker: 'speaker', amplifier: 'amplifier', max98357a: 'amplifier', opamp: 'amplifier', comparator: 'comparator', timer555: 'timer',
  tl431: 'voltage reference', optocoupler: 'optocoupler', can: 'CAN and RS-485 driver', translator: 'level shifter', buffer: 'logic chip', multi: 'logic chip', analog: 'analog switch',
  hc595: 'logic chip', hc165: 'logic chip', eeprom: 'memory', flash: 'memory', sd: 'memory card', terminal: 'USB to serial',
  ntc: 'temperature sensor', ds18b20: 'temperature sensor', max6675: 'temperature sensor', max31855: 'temperature sensor',
  dht: 'climate sensor', bmp280: 'climate sensor', sht3x: 'climate sensor', aht20: 'climate sensor', bh1750: 'light sensor', sonar: 'distance sensor', vl53l0x: 'distance sensor',
  motion: 'motion sensor', mpu6050: 'motion sensor', adxl345: 'motion sensor', hmc5883: 'compass', qmc5883: 'compass', mpr121: 'touch sensor',
  ds1307: 'clock', ds3231: 'clock', pcf8563: 'clock', pcf8574: 'more pins', mcp23017: 'more pins', ads1115: 'analog input', mcp3x0x: 'analog input', mcp4725: 'analog output',
  i2cswitch: 'I2C switch', inmp441: 'microphone', pcm5102: 'sound output', dfplayer: 'MP3 player',
  ina219: 'current sensor', ina226: 'current sensor', acs712: 'current sensor',
};

export function known() {
  const parts = new Map();
  for (const line of text(`${RULES}rules.txt`).split(/\r?\n/)) {
    const [kind, patterns] = line.split('|').map(piece => piece.trim());
    if (!patterns || line.startsWith('#') || !kind || kind === 'open') continue;
    if (!KINDS[kind]) throw new Error(`test/known.js has no words for the kind ${kind}`);
    for (const pattern of patterns.split(/\s+/)) {
      // Patterns for a symbol, a footprint or a letter are no names of parts.
      const name = pattern.split('&')[0].replace(/\*+/g, ' ').trim().replaceAll('?', 'x');
      if (/^[sfr]:/.test(pattern) || name.length < 3 || name === 'script') continue;
      if (!parts.has(name.toUpperCase())) parts.set(name.toUpperCase(), [name, KINDS[kind]]);
    }
  }
  for (const [, name] of text(`${RULES}modules.txt`).matchAll(/^module (\S+)/gm)) parts.set(name.toUpperCase(), [name.replaceAll('-', ' '), 'ready-made module']);
  const folder = '../engine/crates/diagram/src/';
  for (const file of fs.readdirSync(at(folder))) {
    for (const [, maker, name] of text(folder + file).matchAll(/"(wokwi|board)-([a-z0-9-]+)"/g)) {
      const plain = name.replaceAll('-', ' ');
      if (!parts.has(plain.toUpperCase())) parts.set(plain.toUpperCase(), [plain, maker === 'board' ? 'board of a Wokwi project' : 'part of a Wokwi project']);
    }
  }
  return [...parts.values()].sort(([a], [b]) => (a.toUpperCase() < b.toUpperCase() ? -1 : 1));
}
export const written = list => `[\n${list.map(part => JSON.stringify(part)).join(',\n')}\n]\n`;

if (process.argv[1]?.endsWith('known.js')) fs.writeFileSync(LIST, written(known()));
