// Files are fetched from this local folder and handed to the engine. The
// RP2040 boot ROM is always chosen by the person using the page.

// The first one opens with the page.
export const PROJECTS = [
  {
    id: 'wokwi-knob',
    name: 'Two knobs',
    chip: 'ESP32-C3',
    hint: 'Press Run, then turn a knob: the program measures its voltage.',
    files: ['projects/wokwi-knob/diagram.json', 'projects/wokwi-knob/wokwi.toml', 'projects/wokwi-knob/adc-c3.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'lock',
    name: 'Code lock',
    chip: 'ESP32-S3',
    hint: 'Press Run, then type 1 2 3 4 # on the keypad: the servo opens the door.',
    files: ['projects/lock/diagram.json', 'projects/lock/wokwi.toml', 'projects/lock/lock.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'parking',
    name: 'Parking sensor',
    chip: 'ESP32-C3',
    hint: 'Press Run, then move the wall with the distance slider below.',
    files: ['projects/parking/diagram.json', 'projects/parking/wokwi.toml', 'projects/parking/parking.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'climate',
    name: 'Room climate',
    chip: 'ESP32-C3',
    hint: 'Press Run, then change the temperature. Above 26 degrees the light warns.',
    files: ['projects/climate/diagram.json', 'projects/climate/wokwi.toml', 'projects/climate/climate.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'dial',
    name: 'Dial and digits',
    chip: 'ESP32-C3',
    hint: 'Turn the knob with its arrows to change the number; press it for zero.',
    files: ['projects/dial/diagram.json', 'projects/dial/wokwi.toml', 'projects/dial/dial.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'colour',
    name: 'Colour display',
    chip: 'ESP32-C3',
    hint: 'Press Run and watch the screen being filled, then the ball. It draws slower here than on a real board.',
    files: ['projects/colour/diagram.json', 'projects/colour/wokwi.toml', 'projects/colour/colour.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'mistake',
    name: 'Find the mistake',
    chip: 'ESP32-C3',
    hint: 'It lights up, and still something is wrong. Press Run and read the findings.',
    files: ['projects/mistake/diagram.json', 'projects/mistake/wokwi.toml', 'projects/wokwi-fade/fade-c3.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'wokwi-fade',
    name: 'Fading LEDs',
    chip: 'ESP32-C3',
    hint: 'Two LEDs fade, one of them the other way round.',
    files: ['projects/wokwi-fade/diagram.json', 'projects/wokwi-fade/wokwi.toml', 'projects/wokwi-fade/fade-c3.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'wokwi-button',
    name: 'Button on a breadboard',
    chip: 'Raspberry Pi Pico',
    hint: 'Press the button, or the B key, to light the LED.',
    files: ['projects/wokwi-button/diagram.json', 'projects/wokwi-button/wokwi.toml', 'projects/wokwi-button/hello_gpio_irq.elf'],
    needsRom: true,
    wokwi: true,
  },
  {
    id: 'led-button',
    name: 'LED and button',
    chip: 'RP2040',
    hint: 'Hold SW1 to light D1. The program reports every press as text.',
    files: ['projects/led-button/board.txt', 'projects/led-button/project.json', 'projects/led-button/hello_gpio_irq.elf'],
    needsRom: true,
  },
  {
    id: 'display',
    name: 'Picture on a display',
    chip: 'RP2040',
    hint: 'The program draws a border and a box on a small display.',
    files: ['projects/display/board.txt', 'projects/display/project.json', 'projects/display/handheld.elf'],
    needsRom: true,
  },
  {
    id: 'esp-serial',
    name: 'Hello from an ESP32-C3',
    chip: 'ESP32-C3',
    hint: 'Press Run and read what the chip prints while it starts.',
    files: ['projects/esp-serial/board.txt', 'projects/esp-serial/project.json', 'projects/esp-serial/hello-c3.bin'],
    needsRom: false,
  },
  {
    id: 'esp32-serial',
    name: 'Hello from an ESP32',
    chip: 'ESP32',
    hint: 'The classic ESP32 with two cores prints what it is made of.',
    files: ['projects/esp32-serial/board.txt', 'projects/esp32-serial/project.json', 'projects/esp32-serial/hello-esp32.bin'],
    needsRom: false,
  },
  {
    id: 's3-serial',
    name: 'Hello from an ESP32-S3',
    chip: 'ESP32-S3',
    hint: 'The same greeting from an ESP32-S3.',
    files: ['projects/s3-serial/board.txt', 'projects/s3-serial/project.json', 'projects/s3-serial/hello-s3.bin'],
    needsRom: false,
  },
];

/** What stands in the way of opening a project, in words, or null. */
export function missing(project, rom) {
  if (project.needsRom && !rom) {
    return `${project.name} needs the boot ROM of the Pico: choose the file below.`;
  }
  return null;
}
