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
];

/** What stands in the way of opening a project, in words, or null. */
export function missing(project, rom) {
  if (project.needsRom && !rom) {
    return `${project.name} needs the RP2040 boot ROM. It is not part of this page: choose the file from your own computer.`;
  }
  return null;
}
