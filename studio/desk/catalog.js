// The parts that can be placed: their type in a diagram, their word in a circuit file, a name for people
// and what can be set on them. Every part here has a drawing and is known to the engine.

const COLOURS = ['red', 'green', 'blue', 'yellow', 'orange', 'white', 'purple'];
const colour = { key: 'color', name: 'Colour', main: true, choose: COLOURS, start: 'red' };
/** Words, type, name, group, settings. */
const model = start => ({ key: 'model', name: 'Model', main: true, start });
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
  ['XIAO-SAMD21', 'board-xiao-samd21', 'XIAO SAMD21', 'Boards'],
  ['Arduino-Zero', 'board-arduino-zero', 'Arduino Zero', 'Boards'],
  ['Arduino-Uno', 'wokwi-arduino-uno', 'Arduino Uno R3', 'Boards'],
  ['Arduino-Nano', 'wokwi-arduino-nano', 'Arduino Nano', 'Boards'],
  ['Blue-Pill', 'board-stm32-bluepill', 'Blue Pill, STM32F103', 'Boards'],
  ['Black-Pill', 'board-stm32-blackpill', 'Black Pill, STM32F411', 'Boards'],
  ['breadboard', 'wokwi-breadboard-half', 'Breadboard, half', 'Basics'],
  ['breadboard-full', 'wokwi-breadboard', 'Breadboard, full', 'Basics'],
  ['breadboard-mini', 'wokwi-breadboard-mini', 'Breadboard, mini', 'Basics'],
  ['resistor', 'wokwi-resistor', 'Resistor', 'Basics', [{ key: 'value', name: 'Resistance', main: true, start: '220' }]],
  ['capacitor', 'simple-capacitor', 'Capacitor', 'Basics', [{ key: 'value', name: 'Capacitance', main: true, start: '100n' }]],
  ['diode', 'simple-diode', 'Diode', 'Discrete', [model('1N4148')]],
  ['NPN', 'simple-npn', 'NPN transistor', 'Discrete', [model('2N3904')]],
  ['PNP', 'simple-pnp', 'PNP transistor', 'Discrete', [model('2N3906')]],
  ['NMOS', 'simple-nmos', 'N-channel MOSFET', 'Discrete', [model('IRLZ44N')]],
  ['LED', 'wokwi-led', 'LED', 'LEDs', [colour]],
  ['RGB-LED', 'wokwi-rgb-led', 'RGB LED', 'LEDs', [{ key: 'common', name: 'Common pin', main: true, choose: ['cathode', 'anode'], start: 'cathode' }]],
  ['NeoPixel', 'wokwi-neopixel', 'NeoPixel', 'LEDs'],
  ['LED-ring', 'wokwi-led-ring', 'NeoPixel ring', 'LEDs', [{ key: 'pixels', name: 'Pixels', main: true, start: '16' }]],
  ['LED-bar', 'wokwi-led-bar-graph', 'LED bar', 'LEDs', [{ key: 'color', name: 'Colour', main: true, start: 'red' }]],
  ['button', 'wokwi-pushbutton', 'Push button', 'Input', [{ ...colour, main: false, start: 'green' }, { key: 'key', name: 'Key binding', start: '' }]],
  ['button-small', 'wokwi-pushbutton-6mm', 'Push button, small', 'Input', [{ key: 'key', name: 'Key binding', start: '' }]],
  ['switch', 'wokwi-slide-switch', 'Slide switch', 'Input'],
  ['switches', 'wokwi-dip-switch-8', 'DIP switch, 8-way', 'Input'],
  ['knob', 'wokwi-potentiometer', 'Potentiometer', 'Input'],
  ['slider', 'wokwi-slide-potentiometer', 'Slide potentiometer', 'Input'],
  ['encoder', 'wokwi-ky-040', 'Rotary encoder KY-040', 'Input'],
  ['joystick', 'wokwi-analog-joystick', 'Joystick', 'Input'],
  ['keypad', 'wokwi-membrane-keypad', 'Keypad', 'Input', [{ key: 'columns', name: 'Columns', main: true, choose: ['4', '3'], start: '4' }]],
  ['remote', 'wokwi-ir-remote', 'IR remote', 'Input'],
  ['remote-receiver', 'wokwi-ir-receiver', 'IR receiver', 'Input'],
  ['DHT22', 'wokwi-dht22', 'DHT22 temperature, humidity', 'Sensors'],
  ['DS18B20', 'wokwi-ds18b20', 'DS18B20 temperature', 'Sensors'],
  ['NTC', 'wokwi-ntc-temperature-sensor', 'NTC thermistor', 'Sensors'],
  ['MPU6050', 'wokwi-mpu6050', 'MPU6050 IMU', 'Sensors'],
  ['HC-SR04', 'wokwi-hc-sr04', 'HC-SR04 ultrasonic', 'Sensors'],
  ['PIR', 'wokwi-pir-motion-sensor', 'PIR motion sensor', 'Sensors'],
  ['VL53L0X', 'simple-vl53l0x', 'VL53L0X laser distance', 'Sensors'],
  ['INMP441', 'simple-inmp441', 'INMP441 microphone, I2S', 'Sensors'],
  ['light-sensor', 'wokwi-photoresistor-sensor', 'Photoresistor', 'Sensors'],
  ['gas-sensor', 'wokwi-gas-sensor', 'Gas sensor', 'Sensors'],
  ['flame-sensor', 'wokwi-flame-sensor', 'Flame sensor', 'Sensors'],
  ['sound-sensor', 'wokwi-small-sound-sensor', 'Sound sensor', 'Sensors'],
  ['heart-sensor', 'wokwi-heart-beat-sensor', 'Pulse sensor', 'Sensors'],
  ['tilt-switch', 'wokwi-tilt-switch', 'Tilt switch', 'Sensors'],
  ['HX711', 'wokwi-hx711', 'HX711 load cell', 'Sensors', [{ key: 'type', name: 'Load', main: true, choose: ['5kg', '50kg', 'gauge'], start: '5kg' }]],
  ['OLED', 'board-ssd1306', 'SSD1306 OLED 128 x 64', 'Displays'],
  ['LCD', 'wokwi-lcd1602', 'LCD 16 x 2', 'Displays', [{ key: 'pins', name: 'Connection', main: true, choose: ['i2c', 'full'], start: 'i2c' }]],
  ['LCD-large', 'wokwi-lcd2004', 'LCD 20 x 4', 'Displays', [{ key: 'pins', name: 'Connection', main: true, choose: ['i2c', 'full'], start: 'i2c' }]],
  ['TFT', 'wokwi-ili9341', 'ILI9341 TFT 240 x 320', 'Displays'],
  ['digit', 'wokwi-7segment', '7-segment display', 'Displays', [{ key: 'digits', name: 'Digits', main: true, choose: ['1', '2', '3', '4'], start: '1' }, { key: 'common', name: 'Common pin', choose: ['anode', 'cathode'], start: 'anode' }]],
  ['TM1637', 'wokwi-tm1637-7segment', 'TM1637 4-digit display', 'Displays'],
  ['MAX7219', 'wokwi-max7219-matrix', 'MAX7219 dot matrix', 'Displays', [{ key: 'chain', name: 'Modules', main: true, start: '1' }]],
  ['LED-matrix', 'wokwi-led-matrix', 'NeoPixel matrix', 'Displays'],
  ['buzzer', 'wokwi-buzzer', 'Buzzer', 'Sound'],
  ['speaker', 'simple-speaker', 'Speaker, 8 ohm', 'Sound'],
  ['MAX98357A', 'simple-max98357a', 'MAX98357A amplifier, I2S', 'Sound'],
  ['PCM5102', 'simple-pcm5102', 'PCM5102 DAC, I2S', 'Sound'],
  ['DFPlayer', 'simple-dfplayer', 'DFPlayer Mini MP3 player', 'Sound'],
  ['servo', 'wokwi-servo', 'Servo', 'Actuators'],
  ['stepper', 'wokwi-stepper-motor', 'Stepper motor', 'Actuators'],
  ['A4988', 'wokwi-a4988', 'A4988 stepper driver', 'Actuators'],
  ['relay', 'wokwi-relay-module', 'Relay', 'Actuators'],
  ['relay-double', 'wokwi-ks2e-m-dc5', 'Relay DPDT', 'Actuators'],
  ['custom-IC', 'simple-dip8', 'Custom IC, DIP-8', 'ICs', [model('')]],
  ['CD4017', 'simple-cd4017', 'CD4017 decade counter, DIP-16', 'ICs'],
  ['NE555', 'simple-ne555', 'NE555 timer, DIP-8', 'ICs'],
  ['LM393', 'simple-lm393', 'LM393 dual comparator, DIP-8', 'ICs'],
  ['74HC595', 'wokwi-74hc595', '74HC595 shift register', 'ICs'],
  ['TCA9548A', 'simple-tca9548a', 'TCA9548A I2C switch', 'ICs'],
  ['DS1307', 'wokwi-ds1307', 'DS1307 RTC', 'ICs'],
  ['SN65HVD230', 'simple-sn65hvd230', 'CAN transceiver SN65HVD230', 'ICs', [{ key: 'termination', name: '120 ohm termination', main: true, choose: ['on', 'off'], start: 'on' }]],
  ['MCP2515', 'simple-mcp2515', 'CAN module, MCP2515 with TJA1050', 'ICs', [{ key: 'termination', name: '120 ohm termination', main: true, choose: ['on', 'off'], start: 'on' }]],
  ['SD-card', 'wokwi-microsd-card', 'microSD card', 'ICs'],
  ['NOT', 'wokwi-gate-not', 'NOT gate', 'ICs'],
  ['AND', 'wokwi-gate-and-2', 'AND gate', 'ICs'],
  ['OR', 'wokwi-gate-or-2', 'OR gate', 'ICs'],
  ['NAND', 'wokwi-gate-nand-2', 'NAND gate', 'ICs'],
  ['NOR', 'wokwi-gate-nor-2', 'NOR gate', 'ICs'],
  ['XOR', 'wokwi-gate-xor-2', 'XOR gate', 'ICs'],
  ['flip-flop', 'wokwi-flip-flop-d', 'D flip-flop', 'ICs'],
  ['clock', 'wokwi-clock-generator', 'Clock generator', 'ICs', [{ key: 'frequency', name: 'Frequency', main: true, start: '1k' }]],
  ['text', 'wokwi-text', 'Text', 'Basics', [{ key: 'text', name: 'Text', main: true, start: 'Text' }]],
  ['GND', 'wokwi-gnd', 'Ground', 'Basics'],
  ['5V', 'wokwi-vcc', '5 V', 'Basics'],
];

export const CATALOG = LIST.map(([word, type, name, group, settings = []]) => ({ word, type, name, group, settings }));
const byType = new Map(CATALOG.map(entry => [entry.type, entry])), byWord = new Map(CATALOG.map(entry => [entry.word.toLowerCase(), entry]));
/** Other types of the same thing. */
const SAME = { 'seeed-xiao-samd21': 'board-xiao-samd21', 'stm32-bluepill': 'board-stm32-bluepill', 'board-pi-pico': 'wokwi-pi-pico', 'wokwi-esp32-devkit-v1': 'board-esp32-devkit-v1', 'board-ds18b20': 'wokwi-ds18b20' };

export const entryOf = type => byType.get(SAME[type] ?? type) ?? null;
/** The type for a word of a circuit file. A type of a diagram is understood as it is. */
export const typeOf = word => byWord.get(word.toLowerCase())?.type ?? (/^(wokwi|board|simple)-[\w-]+$/.test(word) ? word : null);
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
