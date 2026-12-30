// The parts that can be placed: their type in a diagram, their word in a circuit file, a name for people
// and what can be set on them. Every part here has a drawing and is known to the engine.

const COLOURS = ['red', 'green', 'blue', 'yellow', 'orange', 'white', 'purple'];
const colour = { key: 'color', name: 'Colour', main: true, choose: COLOURS, start: 'red' };
/** Words, type, name, group, settings. */
const LIST = [
  ['ESP32-C3', 'board-esp32-c3-devkitm-1', 'ESP32-C3 board', 'Boards'],
  ['ESP32-S3', 'board-esp32-s3-devkitc-1', 'ESP32-S3 board', 'Boards'],
  ['ESP32-C6', 'board-esp32-c6-devkitc-1', 'ESP32-C6 board', 'Boards'],
  ['ESP32', 'board-esp32-devkit-c-v4', 'ESP32 board', 'Boards'],
  ['ESP32-DevKit-V1', 'board-esp32-devkit-v1', 'ESP32 DevKit V1', 'Boards'],
  ['Pico', 'wokwi-pi-pico', 'Raspberry Pi Pico', 'Boards'],
  ['XIAO-C3', 'board-xiao-esp32-c3', 'XIAO ESP32-C3', 'Boards'],
  ['XIAO-S3', 'board-xiao-esp32-s3', 'XIAO ESP32-S3', 'Boards'],
  ['XIAO-C6', 'board-xiao-esp32-c6', 'XIAO ESP32-C6', 'Boards'],
  ['breadboard', 'wokwi-breadboard-half', 'Breadboard, half', 'Basics'],
  ['breadboard-full', 'wokwi-breadboard', 'Breadboard, full', 'Basics'],
  ['breadboard-mini', 'wokwi-breadboard-mini', 'Breadboard, mini', 'Basics'],
  ['resistor', 'wokwi-resistor', 'Resistor', 'Basics', [{ key: 'value', name: 'Ohm', main: true, start: '220' }]],
  ['LED', 'wokwi-led', 'LED', 'Light', [colour]],
  ['RGB-LED', 'wokwi-rgb-led', 'LED, three colours', 'Light', [{ key: 'common', name: 'Common pin', main: true, choose: ['cathode', 'anode'], start: 'cathode' }]],
  ['NeoPixel', 'wokwi-neopixel', 'NeoPixel', 'Light'],
  ['LED-ring', 'wokwi-led-ring', 'NeoPixel ring', 'Light', [{ key: 'pixels', name: 'Pixels', main: true, start: '16' }]],
  ['LED-bar', 'wokwi-led-bar-graph', 'LED bar', 'Light', [{ key: 'color', name: 'Colour', main: true, start: 'red' }]],
  ['button', 'wokwi-pushbutton', 'Push button', 'Input', [{ ...colour, main: false, start: 'green' }, { key: 'key', name: 'Key that presses it', start: '' }]],
  ['button-small', 'wokwi-pushbutton-6mm', 'Push button, small', 'Input', [{ key: 'key', name: 'Key that presses it', start: '' }]],
  ['switch', 'wokwi-slide-switch', 'Slide switch', 'Input'],
  ['switches', 'wokwi-dip-switch-8', 'Eight small switches', 'Input'],
  ['knob', 'wokwi-potentiometer', 'Knob', 'Input'],
  ['slider', 'wokwi-slide-potentiometer', 'Slider', 'Input'],
  ['encoder', 'wokwi-ky-040', 'Turning knob with steps', 'Input'],
  ['joystick', 'wokwi-analog-joystick', 'Joystick', 'Input'],
  ['keypad', 'wokwi-membrane-keypad', 'Keypad', 'Input', [{ key: 'columns', name: 'Columns', main: true, choose: ['4', '3'], start: '4' }]],
  ['remote', 'wokwi-ir-remote', 'Remote control', 'Input'],
  ['remote-receiver', 'wokwi-ir-receiver', 'Receiver for the remote', 'Input'],
  ['DHT22', 'wokwi-dht22', 'Climate sensor DHT22', 'Sensors'],
  ['DS18B20', 'wokwi-ds18b20', 'Temperature sensor DS18B20', 'Sensors'],
  ['NTC', 'wokwi-ntc-temperature-sensor', 'Temperature sensor, analog', 'Sensors'],
  ['MPU6050', 'wokwi-mpu6050', 'Motion and tilt sensor MPU6050', 'Sensors'],
  ['HC-SR04', 'wokwi-hc-sr04', 'Distance sensor HC-SR04', 'Sensors'],
  ['PIR', 'wokwi-pir-motion-sensor', 'Motion detector', 'Sensors'],
  ['light-sensor', 'wokwi-photoresistor-sensor', 'Light sensor', 'Sensors'],
  ['gas-sensor', 'wokwi-gas-sensor', 'Gas sensor', 'Sensors'],
  ['flame-sensor', 'wokwi-flame-sensor', 'Flame sensor', 'Sensors'],
  ['sound-sensor', 'wokwi-small-sound-sensor', 'Sound sensor', 'Sensors'],
  ['heart-sensor', 'wokwi-heart-beat-sensor', 'Heart beat sensor', 'Sensors'],
  ['tilt-switch', 'wokwi-tilt-switch', 'Tilt switch', 'Sensors'],
  ['HX711', 'wokwi-hx711', 'Scale with HX711', 'Sensors', [{ key: 'type', name: 'Load', main: true, choose: ['5kg', '50kg', 'gauge'], start: '5kg' }]],
  ['OLED', 'board-ssd1306', 'OLED display 128 x 64', 'Displays'],
  ['LCD', 'wokwi-lcd1602', 'Text display, 2 x 16', 'Displays', [{ key: 'pins', name: 'Connection', main: true, choose: ['i2c', 'full'], start: 'i2c' }]],
  ['LCD-large', 'wokwi-lcd2004', 'Text display, 4 x 20', 'Displays', [{ key: 'pins', name: 'Connection', main: true, choose: ['i2c', 'full'], start: 'i2c' }]],
  ['TFT', 'wokwi-ili9341', 'Colour display 240 x 320', 'Displays'],
  ['digit', 'wokwi-7segment', 'Number display', 'Displays', [{ key: 'digits', name: 'Digits', main: true, choose: ['1', '2', '3', '4'], start: '1' }, { key: 'common', name: 'Common pin', choose: ['anode', 'cathode'], start: 'anode' }]],
  ['TM1637', 'wokwi-tm1637-7segment', 'Four digits with TM1637', 'Displays'],
  ['MAX7219', 'wokwi-max7219-matrix', 'Dot display MAX7219', 'Displays', [{ key: 'chain', name: 'Modules', main: true, start: '1' }]],
  ['LED-matrix', 'wokwi-led-matrix', 'NeoPixel panel', 'Displays'],
  ['buzzer', 'wokwi-buzzer', 'Buzzer', 'Sound and motion'],
  ['servo', 'wokwi-servo', 'Servo', 'Sound and motion'],
  ['stepper', 'wokwi-stepper-motor', 'Step motor', 'Sound and motion'],
  ['A4988', 'wokwi-a4988', 'Step motor driver A4988', 'Sound and motion'],
  ['relay', 'wokwi-relay-module', 'Relay', 'Sound and motion'],
  ['relay-double', 'wokwi-ks2e-m-dc5', 'Relay, two contacts', 'Sound and motion'],
  ['74HC595', 'wokwi-74hc595', 'Shift register 74HC595', 'Chips'],
  ['DS1307', 'wokwi-ds1307', 'Clock DS1307', 'Chips'],
  ['SD-card', 'wokwi-microsd-card', 'Memory card', 'Chips'],
  ['NOT', 'wokwi-gate-not', 'NOT gate', 'Chips'],
  ['AND', 'wokwi-gate-and-2', 'AND gate', 'Chips'],
  ['OR', 'wokwi-gate-or-2', 'OR gate', 'Chips'],
  ['NAND', 'wokwi-gate-nand-2', 'NAND gate', 'Chips'],
  ['NOR', 'wokwi-gate-nor-2', 'NOR gate', 'Chips'],
  ['XOR', 'wokwi-gate-xor-2', 'XOR gate', 'Chips'],
  ['flip-flop', 'wokwi-flip-flop-d', 'Flip-flop', 'Chips'],
  ['clock', 'wokwi-clock-generator', 'Clock signal', 'Chips', [{ key: 'frequency', name: 'Frequency', main: true, start: '1k' }]],
  ['text', 'wokwi-text', 'Text', 'Basics', [{ key: 'text', name: 'Text', main: true, start: 'Text' }]],
  ['GND', 'wokwi-gnd', 'Ground', 'Basics'],
  ['5V', 'wokwi-vcc', '5 V', 'Basics'],
];

export const CATALOG = LIST.map(([word, type, name, group, settings = []]) => ({ word, type, name, group, settings }));
const byType = new Map(CATALOG.map(entry => [entry.type, entry])), byWord = new Map(CATALOG.map(entry => [entry.word.toLowerCase(), entry]));
/** Other types of the same thing. */
const SAME = { 'board-pi-pico': 'wokwi-pi-pico', 'wokwi-esp32-devkit-v1': 'board-esp32-devkit-v1', 'board-ds18b20': 'wokwi-ds18b20' };

export const entryOf = type => byType.get(SAME[type] ?? type) ?? null;
/** The type for a word of a circuit file. A type of a diagram is understood as it is. */
export const typeOf = word => byWord.get(word.toLowerCase())?.type ?? (/^(wokwi|board)-[\w-]+$/.test(word) ? word : null);
export const isBoard = type => entryOf(type)?.group === 'Boards' || type === 'board-pi-pico-w' || type === 'wokwi-pi-pico-w' || type === 'board-esp32-c3-rust-1';
export const isBreadboard = type => /^wokwi-breadboard/.test(type);
/** The settings of a new part. */
export const startOf = type => Object.fromEntries((entryOf(type)?.settings ?? []).filter(({ start }) => start !== '').map(({ key, start }) => [key, start]));

/** Entries for what was typed: names that begin with it first. */
export function search(typed) {
  const wanted = typed.trim().toLowerCase();
  if (!wanted) return CATALOG;
  const rank = ({ name, word }) => { const at = [name, word].map(text => text.toLowerCase().indexOf(wanted)).filter(i => i >= 0); return at.length ? Math.min(...at) : -1; };
  return CATALOG.map(entry => [entry, rank(entry)]).filter(([, at]) => at >= 0).sort((a, b) => a[1] - b[1]).map(([entry]) => entry);
}
