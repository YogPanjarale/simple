// The parts that the engine knows, read from its own rules. `node test/known.js` writes them for the page.
import fs from 'node:fs';

const at = name => new URL(`../${name}`, import.meta.url), text = name => fs.readFileSync(at(name), 'utf8');
const RULES = '../engine/crates/board/src/parts/';
export const LIST = at('desk/known.json');

const KINDS = {
  mcu: 'microcontroller', ldo: 'voltage regulator', converter: 'voltage converter', charger: 'battery charger', protect: 'battery protection',
  mos: 'MOSFET', mos2: 'dual MOSFET', bjt: 'bipolar transistor', diode: 'diode', led: 'LED', resistor: 'resistor', capacitor: 'capacitor', inductor: 'inductor',
  button: 'push button', switch: 'switch', selector: 'SPDT switch', jumper: 'jumper', relay: 'relay', dpdt: 'relay', pot: 'potentiometer', encoder: 'rotary encoder', keypad: 'keypad',
  battery: 'battery', source: 'voltage source', heater: 'heater', fan: 'fan', dcmotor: 'DC motor', steppermotor: 'stepper motor', servo: 'servo',
  tmc2209: 'stepper driver', drv8833: 'motor driver', tb6612: 'motor driver', l298: 'motor driver', uln2003: 'motor driver', a4988: 'stepper driver',
  ws2812: 'addressable RGB LED', apa102: 'addressable RGB LED', tlc5947: 'LED driver', pca9685: 'PWM driver', ht16k33: 'display driver',
  ssd1306: 'display', st7789: 'display', st7735: 'display', st7920: 'display', pcd8544: 'display', lcd: 'character LCD',
  buzzer: 'buzzer', speaker: 'speaker', amplifier: 'amplifier', max98357a: 'amplifier', opamp: 'operational amplifier', comparator: 'comparator', timer555: 'timer',
  tl431: 'voltage reference', optocoupler: 'optocoupler', ssr: 'solid state relay', can: 'CAN / RS-485 transceiver', translator: 'level shifter', buffer: 'logic IC', multi: 'logic IC', analog: 'analog switch',
  hc595: 'logic IC', hc165: 'logic IC', eeprom: 'EEPROM', flash: 'flash memory', sd: 'memory card', terminal: 'USB-UART bridge',
  ntc: 'NTC thermistor', ds18b20: 'temperature sensor', max6675: 'thermocouple converter, temperature sensor', max31855: 'thermocouple converter, temperature sensor',
  dht: 'environmental sensor', bmp280: 'environmental sensor', sht3x: 'environmental sensor', aht20: 'environmental sensor', bh1750: 'light sensor', as5600: 'magnetic angle sensor', sonar: 'distance sensor', vl53l0x: 'distance sensor',
  motion: 'motion sensor', mpu6050: 'motion sensor', adxl345: 'motion sensor', hmc5883: 'magnetometer', qmc5883: 'magnetometer', mpr121: 'touch sensor',
  ds1307: 'real-time clock', ds3231: 'real-time clock', pcf8563: 'real-time clock', pcf8574: 'I/O expander', mcp23017: 'I/O expander', ads1115: 'ADC', mcp3x0x: 'ADC', mcp4725: 'DAC',
  i2cswitch: 'I2C switch', inmp441: 'microphone', pcm5102: 'audio DAC', dfplayer: 'MP3 player',
  lis3mdl: 'magnetometer', fram: 'FRAM memory', solar: 'solar cell', sx1276: 'LoRa radio', max6373: 'watchdog timer', max6374: 'watchdog timer',
  ina219: 'current sensor', ina226: 'current sensor', acs712: 'current sensor', mcp2515: 'CAN controller',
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
  for (const [, name] of text(`${RULES}modules.txt`).matchAll(/^module (\S+)/gm)) parts.set(name.toUpperCase(), [name.replaceAll('-', ' '), 'module']);
  const folder = '../engine/crates/diagram/src/';
  for (const file of fs.readdirSync(at(folder))) {
    for (const [, maker, name] of text(folder + file).matchAll(/"(wokwi|board)-([a-z0-9-]+)"/g)) {
      const plain = name.replaceAll('-', ' ');
      if (!parts.has(plain.toUpperCase())) parts.set(plain.toUpperCase(), [plain, maker === 'board' ? 'Wokwi board' : 'Wokwi part']);
    }
  }
  return [...parts.values()].sort(([a], [b]) => (a.toUpperCase() < b.toUpperCase() ? -1 : 1));
}
export const written = list => `[\n${list.map(part => JSON.stringify(part)).join(',\n')}\n]\n`;

if (process.argv[1]?.endsWith('known.js')) fs.writeFileSync(LIST, written(known()));
