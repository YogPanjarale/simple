# SIMPLE Studio

A local page for running the board engine and its real firmware. The page and
worker use plain HTML, CSS and JavaScript; the Rust library wraps
`board::Session` for `wasm32-unknown-unknown`. There are no packages, network
resources or remote services.

To try it out, follow [TESTING.md](TESTING.md): ten things to do and what to write down.

## Build and open

In this folder, with Rust and its `wasm32-unknown-unknown` target installed:

```sh
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/studio.wasm .
python start.py
```

Open the `http://127.0.0.1:8765/` address printed by the server. The first
example is open already: press **Run**. **Pause** takes its place and stops
simulated time; **Reset** opens the same project again at zero. The server
listens only on `127.0.0.1`.

The ESP32, STM32 and SAMD21 projects open immediately. Projects with an RP2040 ask for its
boot ROM, a file from the user's own computer. The ROM is not included in the
source, page or wasm; the page says where Raspberry Pi offers it. A file that
worked is kept in this browser (IndexedDB) and is not asked for again.

## The page

`index.html` is the Studio; its scripts are in `desk/`. The first version is still at
`old.html`, with the same engine and the same drawings. The Studio has two views: **Simple**, where
the circuit fills the window, and **Advanced**, with findings, parts and values
beside it. The **View** menu changes between them; what runs, what is
open and what was set stays. The browser remembers the choice.

The circuit is moved by dragging or with the arrow keys, and made larger with the
wheel, two fingers or `+` and `-`; `0` shows all of it again.

**Guided tour**, in the Help menu and on the start page, is a strip above the circuit with seven
steps that tick themselves off. It opens only by that command. `desk/tour.js` holds the steps and
decides which are done, `desk/tour-view.js` shows them.

**Manual**, in the Help menu, is `desk/help.html`: projects, editor, violations, waveforms
and keys on one page.

The first visit begins with a circuit that waits for **Run**. After that the page
begins with the start page, which File > Open also opens: your own folder,
the last three projects (kept in this browser only; **Clear list** removes them),
examples by subject, and **Search catalog** for the supported parts. That list is
`desk/known.json`; `node test/known.js` writes it from the engine's rules. If a file
is missing, a list says what was found and how to get the rest.

The group **Full projects** holds the car, a handheld console, a touch music kit and a 3D printer
mainboard. Their programs are in their folders under `projects/`, each with `source/`, `licences/` and
`PROGRAMS.md` (what each file is built from, under which licence, and how); the printer also needs
the RP2040 boot ROM. **Variants** under an example open it
with a typical failure. It also holds the on-board computer of a CubeSat (SAMD21, solar cell and
lithium cell, LoRa beacon, FRAM, watchdog). Its time is scaled by 450: an orbit of 5400 s runs in
12 s, and the cell's capacity is divided by the same number.

File > **Export project...** writes everything into one `NAME.project.json`: circuit, program,
test script and changed values (`desk/bundle.js`). It opens like any other file. Text stays
readable in it, other bytes are base64. The boot ROM of the RP2040 is never written.

**Waveforms** has three tools on the same probes. Put a probe on a pin or a wire in the
circuit, or choose it from the list. The oscilloscope draws up to four of them, with
lowest and highest voltage, frequency and the share of time that is high; it holds the
picture at an edge if one is chosen. The logic analyser shows up to eight as high and
low and saves them as a VCD file. The bus reader lists what is said on I2C, SPI,
1-Wire, CAN (on the wire between the transceiver and the chip) or a serial line. Probes
only listen: the solver notes the steps it takes anyway, so a run with probes gives the
same numbers as one without. The last 200,000 changes of each line are kept. The browser remembers the probes of each project.

**Edit circuit** opens it for drawing, and **New circuit** in the File menu begins with an
empty canvas. **Code** shows the same circuit as text beside it, with completion and
errors by line; the selected line and part go together (`desk/code.js`, `desk/editor.js`). Click a part to place it or drag it to its place; dropped on
a breadboard it is plugged in, rotated if it only fits that way. While it is dragged it
snaps to the holes, and J plugs it in at the nearest free ones. Drag from pin to pin for a wire,
or click for each bend; a selected wire can be reshaped by its segments and ends (`desk/lay.js`).
R rotates, a breadboard with all that is in it, D duplicates, Delete removes, the arrow keys move, Tab goes from part to part, Ctrl+Z takes back; the keys that apply are shown at the bottom right. Drawings stay in this
browser, the last 30 of them; **Save as file** gives one to keep or to share.

A part that SIMPLE does not know is left open and named. If it works like a known one, it
can be treated as that (`desk/missing.js`): on a board by the name of the known part, in a
circuit by one of the parts with the same pins.

**Schematic** draws a circuit with symbols (`desk/schematic.js` lays it out, `desk/schemaview.js`
shows it; `desk/boardschema.js` makes it from the pads of a KiCad board). It cannot be edited. The test reads the connections back from the drawn lines and
compares them with the circuit, for every example and for a thousand circuits made by chance.
File > **Export KiCad schematic...** writes a drawn or Wokwi circuit as a `.kicad_sch`
(`desk/kicadsch.js`), with symbols of its own.

**Report** gathers a run on one page: how it went, the picture, what was found, the steps of
a run-through, which limits of which parts were watched, and what was not checked.
**Download as PDF** makes the file in the browser (`desk/pdf.js`); nothing is sent.
`desk/report.js` holds the words. The engine names the watched limits of each part as
`checks` in its description.

A finding says what is wrong, why, and what to do. Findings with one cause are shown
as one, with a tag on each part. The value of a resistor or capacitor can be changed
there or in the list of parts; the circuit then runs again from the start. The files
that were opened stay as they are.

`desk/findings.js` words the findings from the part, net, value and limit that the
engine reports. `desk/session.js` knows what is open and what it does, `desk/page.js` shows it.
`circuit.css` holds the look of the drawings for both pages. The font is Atkinson
Hyperlegible Next; its licence lies beside it.

## A circuit as text

A drawing is saved as a `.simple` file, which can as well be written by hand:

```
circuit Fading LED
parts
  esp   ESP32-C3
  r1    resistor 100 ohm
  led1  LED red
wires
  esp.5 - r1.1 green
  r1.2 - led1.A
  led1.C - esp.GND
tools
  scope esp.5
picture
  esp  at 0 0
```

- **parts**: a name, the kind, its main value, and other settings as `key=value`.
  `desk/catalog.js` lists the kinds. A type of a Wokwi diagram is understood too.
- **wires**: two ends as `part.pin`, and a colour if wanted. `in` instead of `-` plugs a
  pin into a hole of a breadboard: `led1.A in bb.8t.c`. Where several pins have one name,
  such as `GND`, the first is taken.
- **tools**: probes (`scope`) and a bus to read, such as `i2c sda=esp.7 scl=esp.6`.
- **picture**: places (`at`), turns (`turn 90`) and the way of a wire (`via`). It never
  changes the circuit, and what has no place gets one. A wire without a way goes around
  the parts (`routes.js`).
- `#` begins a remark. Drawing the circuit and saving it again leaves remarks out.

A mistake is named with its line and what may help. `desk/circuit-text.js` reads and
writes the text, `desk/draft.js` holds what is drawn and takes back, `desk/draw.js` is the table.

## Your own KiCad board

Drop the project's folder on the page, or choose the `.kicad_pcb` file (KiCad 8
or newer) and the compiled program. The board is drawn from its copper, front
and back; LEDs shine, and buttons, switches and knobs work with mouse and keys.
Sensors, cells and thermistors have sliders below the drawing.

A part is known by its value, footprint and symbol. The pins of a chip have the
names that the schematic gives them; KiCad stores these with the pads. If they
are missing or say something else, `project.json` can name them:
`"parts": {"U2": {"pins": {"3": "SDA"}}}`.

A board file does not say where power comes in. A part called `BT1` becomes a
battery; otherwise the net `VBUS`, or the rail with the highest voltage in its
name, gets a supply: a laptop's USB port at `VBUS`, a bench supply elsewhere. The page shows the choice above the board and changes it.
If one chip can run programs, it gets the program. For anything else add a
`project.json`, described under "Projects" below.

A `test.json` in the folder is a run-through: steps like "press SW1" and "the
display shows something within 1 s". The page lists them, plays them on a fresh
board and marks each one. How to write one is explained at the top of
`engine/crates/board/src/script.rs`; `projects/musickit/test.json` is an example.

When a run-through has ended, a folded line below it says which parts it leaves
unchecked. A part is checked when a `state`, `serial` or `screen` expectation
names it. The others are never looked at, only operated by a step, or seen only
through the expected voltage of a net they are wired to. Connectors, mounting
holes, test points and supply capacitors are not counted. `findings` does not
count either: it checks limits, not what a part does.

## Several KiCad boards

One project can hold several KiCad boards joined by cables, as `projects/car` does.
Its `project.json` names them:

```json
{"boards": {"engine": "engine.kicad_pcb", "brake": "brake.kicad_pcb"},
 "cables": [{"id": "W1", "from": "engine.J2", "to": "brake.J1", "length": 2, "awg": 18}],
 "firmware": {"engine.U1": "engine.elf", "brake.U1": "brake.elf"}}
```

- **`boards`**: a name and a board file for each. A name has no dot and no slash.
- **Names**: every part and net gets the board's name in front (`engine.U1`, `brake.+3V3`).
  `firmware`, `parts`, `power` and `test.json` use these names.
- **Ground**: every board needs a ground net (a name that contains `GND`) and keeps its
  own. Boards share a ground only through a cable wire that joins the two.
- **`cables`**: `from` and `to` name a connector on a board, as `board.J1`. `id` is the
  name of the cable as a part, without a dot; without one it is `CABLE1`, `CABLE2`, ...
- **Wires**: pins of equal number are joined. `"pins": [1, 2]` picks some,
  `"pins": {"1": "2"}` crosses them. A pin can also be named by what it is called.
- **Resistance**: each wire is one resistance, from `length` (metres) and `awg`, plus two
  contacts of `contact` ohm each (0.01 if not given). `ohm` gives the whole resistance
  of a wire instead. Inductance and capacitance of a cable are not modelled.

The page shows one tab for each board. A zip archive of the project opens like its
folder: stored or deflated entries, not encrypted, up to 64 MB unpacked.

## Your own Wokwi project

Drop the project's folder on the page, or choose its files: `diagram.json` and
the compiled program (`.bin`, `.elf` or `.uf2`). `wokwi.toml` and
`flasher_args.json` say which program is meant when there are several. The
Studio does not compile: with source code alone it draws the diagram and says
what is missing. A forgotten file can be added afterwards.

A microSD card starts formatted (FAT16, 64 MB) and holds the files of the
folder `sdcard` beside `diagram.json`; without that folder, the files beside the
diagram other than programs and `wokwi.toml`.

Parts of our own, not of Wokwi, have types that begin with `simple-`: TCA9548A, VL53L0X,
INMP441, PCM5102, DFPlayer Mini, MAX98357A, the SN65HVD230 CAN module and a speaker.

Simulated: LED, resistor, push button, slide switch, buzzer, potentiometer,
NeoPixel, DS18B20, DHT22, HC-SR04, servo, membrane keypad, SSD1306, LCD1602,
LCD2004, analog joystick, KY-040 rotary encoder, RGB LED, 7-segment display, LED
bar, LED ring, DIP switch, NTC and photoresistor modules, PIR motion sensor,
gas, flame, sound and heartbeat sensor modules, TM1637 display, relay module,
DPDT relay, 74HC595, slide potentiometer, tilt switch, microSD card, MPU-6050
motion sensor, DS1307 clock, ILI9341 colour TFT (240 x 320, SPI), MAX7219 LED
matrix modules, WS2812 LED matrix panel, stepper motor, A4988 stepper driver,
infrared receiver and remote, HX711 with its load cell, logic gates, 2-to-1
multiplexer, D flip-flops, clock generator, VCC, GND, junction, text,
breadboards, Pi Pico and Pico W (without radio), ESP32, ESP32-S3, ESP32-C3 and
ESP32-C6 boards of Espressif, XIAO ESP32-C3, S3 and C6, XIAO SAMD21 (`board-xiao-samd21`), and the ESP32-C3 Rust
board (its pins and LED), and the STM32 boards Blue Pill (F103C8, `board-stm32-bluepill`)
and Black Pill (F411CE, `board-stm32-blackpill`). The sensors have sliders below the drawing. While the
board runs, a hand reaches through the wires; paused, a wire tells where it
goes. Every other part is drawn as a dashed box and named under Findings.

The A4988 gives the coil currents of its table, without the chopper, and does
not look at `VMOT`. The remote sends NEC frames without the carrier and repeats
while a key is held; in a `test.json` that is
`{"do": {"part": "remote", "do": "press", "value": "1"}}`. The scale counts 420 a
kilogram at gain 128, ten times a second.

The DS1307 starts at the time of this computer unless its `initTime` says
otherwise, and then counts simulated time.

Added to what the diagram says: 3.3 V (and 5 V where it is used) at the
controller, the 10 kohm resistors on its reset and boot pins, the LED on the
board of the Pico and the DevKit V1 and at PC13 of the Blue Pill and Black Pill, 4.7 kohm pull-ups on a display module, a
clock module (to 5 V) and a motion sensor module (to its own 3.3 V), and a
listener on the serial output. The translation is shown as board text.

A diagram without a controller board runs too, if it has a 5 V part (`wokwi-vcc`) and every part
of it is known: no program, no serial monitor. Parts of our own for such circuits are
`simple-capacitor` (`value` in farads, such as `33u`), `simple-ne555` and `simple-lm393`, both with
the pins of the DIP-8 case. The examples **555 flasher** and **Light threshold switch** use them.

The serial monitor listens to the board's first serial port. On an ESP32-C3, -S3 or
-C6, what a program prints only over the chip's own USB port appears in a second box,
with its own line to type into; with `"serialInterface": "USB_SERIAL_JTAG"` on the
board the monitor is that USB port alone.

A diagram may hold several controller boards, each with its own program, in one
simulation. The first keeps the names of a single board; another's nets begin with
its id (`esp2.3V3`). Each has its own 3.3 V and 5 V; grounds are common. A program
named after a board's id (`esp2.bin`) is its own, one other program is for all the
rest. MicroPython is not supported with several.

A `test.json` beside `diagram.json` is a run-through, written as for a KiCad
board (below). Its names are the ids of the diagram, `id:piece` for a part that
is several (`rgb:G`, `stick:button`) and `$serialMonitor` for the serial text.
`volts` takes the nets of the board text. Marks and lists use the same names.

Buttons are pressed with the pointer, with Space or Enter, or with the key that
the diagram gives them (`"key": "b"`). A potentiometer is turned with the
pointer or the arrow keys.

## STM32

STM32F103 (Cortex-M3) and F405, F407 and F411 (Cortex-M4F) are simulated, on the two
boards above or on a KiCad board or circuit text (words `Blue-Pill` and `Black-Pill`). On a
KiCad board a part is recognised by a value that starts with STM32F103x8 or xB, STM32F405,
STM32F407 or STM32F411. No boot ROM file is needed. A program is an `.elf` or a `.bin`;
a plain `.bin` is placed at 0x08000000.

Modelled: GPIO, EXTI, RCC, flash programming, DMA, timers with PWM and capture, USART,
SPI, I2C as master and target on the pins, ADC, DAC (F405 and F407), RTC, watchdogs,
CRC, the USB device console, stop and standby. Not modelled: the clock output MCO
and I2S; a program that uses them gets the note `unmodelled-register`. The factory boot
program is not included: with BOOT0 high the chip reports `boot-mode`.

## SAMD21

The SAMD21G18A (Cortex-M0+) is simulated, on the Seeed XIAO SAMD21 or on a KiCad board or
circuit text (word `XIAO-SAMD21`). On a KiCad board a part is recognised by a value that
starts with ATSAMD21G18 or SAMD21G18. No boot ROM file is needed. A program is an `.elf`,
a `.uf2` or a `.bin`. Programs built for a board with a boot loader (Arduino) start
directly behind it, at 0x2000.

Modelled: GPIO, external interrupts, events, clocks, flash writing, DMA, timers with PWM,
serial ports, SPI, I2C as master and target on the pins, ADC, DAC, RTC, watchdog, the USB
serial port and standby. Not modelled: I2S, the analog comparators, touch and USB host;
a program that uses them gets a note.

## Python on a Pico

A Pico runs a `.py` file with MicroPython, as the real one does. Give the page the circuit
and the Python file, and once the `.uf2` of MicroPython for the Pico
(<https://micropython.org/download/RPI_PICO/>); this browser keeps it. Or draw a circuit
with a Pico and press **New Python program**. The program is `main.py`, or the only
Python file there is; other `.py` files beside it can be imported.

The files are written over the USB serial port through the raw prompt of MicroPython, then
a soft reset starts the program. That takes simulated time too, before the first line
runs. **Python** opens the editor. An error that ends the program is a finding with its
line; after it, the prompt can be typed into in the **Console**.

On the command line, put the `.uf2` into the folder. The tests with MicroPython need
`MICROPYTHON=/path/to/file.uf2 cargo test` and are skipped without it.

## What is shown

The circuit view names every part, pin and wire. LED brightness follows
simulated current. Buttons work with pointer or keyboard input. The SSD1306
picture is sent as RGB pixels, and serial bytes are decoded into text. Findings
exclude the serial traffic itself. Simulated time, wall time spent running, and
measured simulated seconds per wall second are displayed separately. A slow
simulation falls behind; the page does not claim real-time speed.

A speaker plays the waveform that the board works out (48,000 samples a second)
while the board keeps up with real time (`sound.js`). A slower board would
leave holes in it, so its samples are collected from the first sound to the next
silence (at most 5 s) and played at true speed when the piece is complete: right,
but late. A buzzer is one tone with the pitch and strength of the moment.

## Projects

- `esp-serial`, `esp32-serial`, `s3-serial`: ESP-IDF's hello world on an
  ESP32-C3, a classic ESP32 and an ESP32-S3, with a wired UART listener.
- `led-button`: `hello_gpio_irq.elf` on an RP2040. Holding SW1 lights D1 and the
  firmware reports the falling and rising edges over UART.
- `display`: `handheld.elf` on an RP2040, wired to an SSD1306 over I2C.
- `dial`: also ours, a knob and two digits behind a shift register, on an ESP32-C3.
- `colour`: ours as well, an ILI9341 TFT on an ESP32-C3, written to with DMA at
  40 MHz.
- `tilt`, `remote`, `scale`: ours too, each with a run-through in `test.json`: a
  bubble level with an MPU-6050 and an SSD1306, and a stepper motor turned by an
  infrared remote, both on an ESP32-C3, and a kitchen scale with an HX711, an
  LCD1602 and a tare button on an ESP32-S3.
- `theremin`: ours, an air organ on an ESP32-C3. The distance to a VL53L0X chooses
  the note, a MAX98357A and a speaker play it.
- `lock`, `parking`, `climate`: our own programs, with their source in `main.c`:
  a code lock with keypad, text display and servo on an ESP32-S3, a parking
  sensor and a room thermometer on an ESP32-C3. `engine/scripts/studio-projects.sh`
  builds them with ESP-IDF.
- `wokwi-fade`, `wokwi-knob` (ESP32-C3) and `wokwi-button` (Pico): Wokwi
  diagrams with a breadboard, opened the same way as your own.
- `bluepill`: ours, on a Blue Pill: a potentiometer, a PWM LED, a button and the
  serial port.
- `blackpill`: ours, on a Black Pill: an MPU-6050 over I2C, printed on the serial
  port. Both are in `main.c`, use no library and are built by
  `engine/scripts/arm-projects.sh` with arm-none-eabi-gcc from `start.c` and
  `link.ld` in `engine/crates/arm/programs/`.
- `xiaolight`: ours, on a XIAO SAMD21: a photoresistor, shown on an SSD1306 and
  printed on the serial port. Built like `bluepill`.
- `mistake`: the diagram of `wokwi-fade` with 10 ohm instead of 220 at the red LED.

The other firmware files are copies of the existing engine fixtures. Project
text and settings are under `projects/`. In `project.json`, `firmware` names
the program of each chip and `start` may hold first commands.

`power` clips supplies to nets: `[{ "net": "+5V", "volts": 5, "type": "bench", "amps": 1 }]`. A supply at a connector is a
part, `"J1": { "kind": "source", "type": "adapter", "v": 5, "limit": 5 }`. The types are `bench` (1 A unless `amps` or
`limit` says otherwise), `laptop` (a USB port, 0.5 A), `usb` (no limit), `adapter` (5 A); a battery has `"kind": "battery"`
with `mah` and `soc`. In a `diagram.json` the controller board has the attributes `power`, `powerLimit` and `powerVolts`;
without them it hangs on a laptop. The regulator on such a board draws its current from there. At its limit a supply gives
way with its voltage, within about 0.1 ms. The Power panel (`desk/power.js`) shows the readings and their curves.

The page shows `test.json` over time in the panel "Script": press, release, tap and touch are blocks, `ramp` and `do volts`
are ramps of a supply, `expect` is a check, every other step a plain block. `desk/timeline.js` reads and writes the script
as plain data without a page (also its text, and the record of the values of a run); `desk/timeview.js` draws it. A change
writes the waits anew and leaves the other steps as they are; a check that is placed or moved gets `"at"`. `Session` is not
involved; the page keeps the file with the project (`setScript`) and the next run plays it, as the command line does.
`expect` with `at` runs beside the steps, and `{"ramp": {"part": "uno:supply", "do": "volts", "to": 2, "over": "300ms"}}`
moves a supply while the steps go on; both are described at the top of `script.rs`. A result has `have` for each
expectation about a state or a voltage: what the board had.

`keys.json` gives keys to the controls: a list of `{ "keys": ["ArrowUp", "W"], "part": "SW4", "do": "press", "label": "up",
"group": "buttons" }`. `do` is `press`, `toggle` (a switch), `turn` (`value` steps of an encoder, or `step` for the share of
a potentiometer) or `touch` (`value` is the pad). Entries with the same `group` share a line in the corner of the page.
Simulate > Keys... edits the list; a new project has none. `preview` of an example in `projects.js` is its picture in the
menu, for board files.

`firmware.js` updates the firmware of a running board (File, Update firmware): `updateFirmware` takes the engine,
the project's files and the new program, has the engine write it into the chip and reset it (`Session::update_firmware`,
message `update`), and answers `{ ok, controller, chip, format, files, problems, project }` with the new list of files.

## On the command line

With `studio.wasm` built and Node.js 22 or newer, the same engine runs without a page:

```
node simple.js run projects/tilt               what is wrong, and what was not checked
node simple.js test projects/tilt              plays test.json, step by step
node simple.js break projects/tilt --most 20   builds in one defect at a time: would the test notice?
```

`--firmware FILE` on `run`, `test` and `break` updates the firmware of the opened board first
(`--controller ID` if it has several).

A folder may be a KiCad board, a Wokwi project or a `.simple` circuit, each with its
program; single files work too. `--json` gives the answer for programs. It ends with 0
if all is well, with 1 if there is an error, a failed test or a missed defect, and with 2 if
it could not run. `break` leaves out parts, opens joints and bridges neighbouring pads. The
supply of a drawing gives any current, so bridges across it are not tried there.

## Engine border

`app.js`, the script of `old.html`, uses `engine.js` to number sessions and discard late answers.
`worker.js` runs `host.js`, which clocks the board in short slices. The worker
uses `wasm-engine.js` and `studio.wasm`; `demo-engine.js` is only a fixture for
the page's unit tests and is never imported by the worker.

Every message has `type` and `session`. Page requests are `open`, `run`, `pause`,
`reset`, `command`, `snapshot`, `measure` and `update`. Worker answers are `opened`, `snapshot`, `measured`,
`state` and `error`; failed commands are nonfatal, while failed opens and runs
stop that board. An open contains `{id, files:[{name, bytes}], rom}`. If one of
the files is a `diagram.json`, `src/wokwi.rs` translates it with the engine's
`diagram` crate, and the description has an `imported` entry: the names of the
parts on the board, what is missing, notes and the board text.

`circuit.js` lays out our own boards. For a diagram, `wokwi.js` picks the files
and works out places and wires, and `bench.js` draws them. `sliders.js` makes the
sliders below a drawing: for a diagram from the table in `wokwi.js`, for any other
board from the `controls` that the engine puts into the state of a part.

The Rust ABI follows the old byte-buffer handoff: JavaScript requests room,
copies bytes into wasm memory, calls an export, then copies the answer out.
Files have a small length-prefixed packet. JSON envelopes return either `ok` or
a readable `error`. Display answers have three little-endian 32-bit header
values (width, height and version), followed by RGB bytes. No binding generator
or JavaScript package is needed.

## Tests

Native library tests:

```sh
cargo test
```

After building and copying `studio.wasm` as above, page and wasm tests:

```sh
node --test test/*.test.js
```

The native button test leaves its snapshot in `target/`; the wasm test compares
its own with it, for the same project and input sequence. Both snapshots must
contain the firmware's two GPIO edge messages. Other tests cover ESP32-C3
serial firmware, I2C display pixels, broken input, recovery, missing ROMs and
the worker host. Tests of RP2040 projects are skipped without the boot ROM in
`../engine/crates/rp2/rom`.

Build output, including `target/` and `studio.wasm`, is excluded from delivery.
