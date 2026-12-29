// Files are fetched from this local folder and handed to the engine. The
// RP2040 boot ROM is always chosen by the person using the page.

export const PROJECTS = [
  {
    id: 'esp-serial',
    name: 'ESP32-C3 serial',
    summary: 'Real ESP32-C3 firmware sends its boot log and greeting over a wire.',
    files: ['projects/esp-serial/board.txt', 'projects/esp-serial/project.json', 'projects/esp-serial/hello-c3.bin'],
    needsRom: false,
  },
  {
    id: 'esp32-serial',
    name: 'ESP32 serial',
    summary: 'The classic ESP32 with two Xtensa cores prints its chip facts and a greeting.',
    files: ['projects/esp32-serial/board.txt', 'projects/esp32-serial/project.json', 'projects/esp32-serial/hello-esp32.bin'],
    needsRom: false,
  },
  {
    id: 's3-serial',
    name: 'ESP32-S3 serial',
    summary: 'The same greeting from an ESP32-S3.',
    files: ['projects/s3-serial/board.txt', 'projects/s3-serial/project.json', 'projects/s3-serial/hello-s3.bin'],
    needsRom: false,
  },
  {
    id: 'led-button',
    name: 'LED and button',
    summary: 'Hold SW1 to light D1; the RP2040 reports both edges as serial text.',
    files: ['projects/led-button/board.txt', 'projects/led-button/project.json', 'projects/led-button/hello_gpio_irq.elf'],
    needsRom: true,
  },
  {
    id: 'display',
    name: 'I2C display',
    summary: 'RP2040 firmware draws a border and box on an SSD1306 over wired I2C.',
    files: ['projects/display/board.txt', 'projects/display/project.json', 'projects/display/handheld.elf'],
    needsRom: true,
  },
  {
    id: 'wokwi-fade',
    name: 'Fading LEDs (Wokwi)',
    summary: 'A Wokwi diagram: an ESP32-C3 fades two LEDs on a breadboard, one of them inverted.',
    files: ['projects/wokwi-fade/diagram.json', 'projects/wokwi-fade/wokwi.toml', 'projects/wokwi-fade/fade-c3.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'wokwi-knob',
    name: 'Two knobs (Wokwi)',
    summary: 'Turn a potentiometer; the ESP32-C3 measures both voltages and prints them.',
    files: ['projects/wokwi-knob/diagram.json', 'projects/wokwi-knob/wokwi.toml', 'projects/wokwi-knob/adc-c3.bin'],
    needsRom: false,
    wokwi: true,
  },
  {
    id: 'wokwi-button',
    name: 'Button on a breadboard (Wokwi)',
    summary: 'A Pico on a breadboard. Press the button, or the B key, to light the LED.',
    files: ['projects/wokwi-button/diagram.json', 'projects/wokwi-button/wokwi.toml', 'projects/wokwi-button/hello_gpio_irq.elf'],
    needsRom: true,
    wokwi: true,
  },
];

/** What stands in the way of opening a project, in words, or null. */
export function missing(project, rom) {
  if (project.needsRom && !rom) {
    return `${project.name} needs the RP2040 boot ROM. It is not part of this page: choose the file from your own computer.`;
  }
  return null;
}
