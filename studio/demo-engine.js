// ============================================================================
// STAND-IN, NOT A SIMULATOR. Made-up data for looking at the page and for
// tests. No program runs, no circuit is solved, every number is invented.
// Delete it when the real engine is connected.
// ============================================================================

const WIDTH = 128, HEIGHT = 64;

export function createDemoEngine() {
  let t = 0, pressed = false, version = 0, frame = -1, second = 0, told = false;
  let serial = '', findings = [];

  const blink = () => Math.floor(t * 2 + 1e-9) % 2 === 0;

  function redraw() {
    const next = Math.floor(t * 10 + 1e-9);
    if (next !== frame) { frame = next; version += 1; }
  }

  function picture() {
    const rgb = new Uint8Array(WIDTH * HEIGHT * 3);
    const fill = (x0, y0, w, h) => {
      for (let y = y0; y < y0 + h; y++) rgb.fill(255, (y * WIDTH + x0) * 3, (y * WIDTH + x0 + w) * 3);
    };
    fill(0, 0, WIDTH, 1);
    fill(0, HEIGHT - 1, WIDTH, 1);
    // A block that walks along, and a large one while the button is held.
    fill((Math.max(frame, 0) * 4) % (WIDTH - 12), 12, 12, 8);
    if (pressed) fill(44, 32, 40, 20);
    return rgb;
  }

  redraw();
  serial = 'demo: made-up serial text, no program is running\n';

  return {
    demo: true,

    open() {
      const pin = (number, name, net) => [number, name, net];
      const part = (id, value, kind, pins, status = 'simulated') => ({ id, value, kind, status, pins });
      return {
        parts: [
          part('U1', 'demo chip', null, [pin('1', '3V3', '+3V3'), pin('2', 'GND', 'GND'), pin('3', 'IO2', 'BUTTON'), pin('4', 'IO3', 'LED'), pin('5', 'SDA', 'SDA'), pin('6', 'SCL', 'SCL'), pin('7', 'TX', 'TX')], 'chip'),
          part('SW1', 'push button', 'button', [pin('1', '1', 'BUTTON'), pin('2', '2', 'GND')]),
          part('R1', '330', 'resistor', [pin('1', '1', 'LED'), pin('2', '2', 'LED_A')]),
          part('D1', 'red LED', 'led', [pin('1', 'K', 'GND'), pin('2', 'A', 'LED_A')]),
          part('DS1', '128x64 display', 'ssd1306', [pin('1', 'GND', 'GND'), pin('2', 'VCC', '+3V3'), pin('3', 'SCL', 'SCL'), pin('4', 'SDA', 'SDA')]),
        ],
        nets: ['+3V3', 'GND', 'BUTTON', 'LED', 'LED_A', 'SDA', 'SCL', 'TX'],
        mismatches: [],
      };
    },

    run(seconds) {
      t += seconds;
      while (t >= second + 1) {
        second += 1;
        serial += `demo: ${second} s\n`;
      }
      redraw();
    },

    command({ part, do: action }) {
      if (part !== 'SW1') throw new Error(`${part} takes no commands`);
      if (action !== 'press' && action !== 'release') throw new Error(`${part} does not understand "${action}"`);
      const down = action === 'press';
      if (down === pressed) return;
      pressed = down;
      version += 1;
      serial += `demo: button ${down ? 'pressed' : 'released'}\n`;
      if (down && !told) {
        told = true;
        findings.push({ id: 0, t, until: t, severity: 'note', code: 'demo-example', part: 'SW1', net: 'BUTTON', detail: 'Demo data: this line only shows what a finding looks like.', rule: 'none, invented', count: 1, numbers: {}, wave: [] });
      }
    },

    snapshot() {
      const lit = pressed || blink();
      const amps = lit ? 0.004 : 0;
      const snapshot = {
        t,
        nets: [3.3, 0, pressed ? 0 : 3.3, lit ? 3.3 : 0, lit ? 1.9 : 0, 3.3, 3.3, 3.3],
        parts: {
          U1: { kind: 'chip', name: 'demo chip', volts: 3.3, asleep: false, instructions: 0, resets: 0 },
          SW1: { kind: 'button', closed: pressed },
          R1: { amps },
          D1: { kind: 'led', color: 'red', amps, light: amps / 0.02 },
          DS1: { kind: 'display', on: true, width: WIDTH, height: HEIGHT, version, charge_pump: true },
        },
        serial: serial ? [{ part: 'U1', port: 'uart0', text: serial }] : [],
        probes: {}, bus: {}, can: [], findings, notes: [],
      };
      serial = '';
      findings = [];
      return snapshot;
    },

    screen(part) {
      return part === 'DS1' ? { width: WIDTH, height: HEIGHT, version, rgb: picture() } : null;
    },
  };
}
