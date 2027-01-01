# SIMPLE: simulate problems, learn early

SIMPLE runs the **compiled program** of a microcontroller on a **simulated circuit**. Press a
button, turn a knob, break a solder joint, and see what your board really does before you build it.

It opens [KiCad](https://www.kicad.org) boards and [Wokwi](https://wokwi.com) diagrams, and runs in
the browser, on your own computer.

![An ESP32-C3 on a breadboard measures two knobs](pictures/studio.png)

*Version 0.1, an early preview. The engine is well tested, the Studio is new and still changes.*

![A code lock: keypad, text display and servo on an ESP32-S3](pictures/lock.png)

*The code lock, one of the examples: type 1 2 3 4 # and the servo opens.*

![The same circuit as code, beside its drawing](pictures/code.png)

*Circuits are drawn or written as code. Each changes the other.*

## What is different

Many simulators replace the program or treat a wire as "on" or "off". Here

- the chip runs the same `.bin`, `.elf` or `.uf2` that you would flash, instruction by instruction;
- every wire has a voltage and every part a current, worked out from the circuit;
- mistakes show: a missing pull-up, too much current through a pin, a supply that sags;
- boards can be broken on purpose: open joints, shorts, missing parts, one after the other.

## What works

| | |
|---|---|
| Chips | RP2040 (Raspberry Pi Pico), ESP32, ESP32-S3, ESP32-C3, ESP32-C6, STM32F103, F405, F407, F411 (Blue Pill, Black Pill), SAMD21G18 (Seeed XIAO SAMD21, Arduino Zero), ATmega328P (Arduino Uno, Nano) |
| Basic parts | resistor, capacitor, coil, diode, LED, transistors, regulators, battery and charger |
| Chips without a program | NE555, op-amps, comparators, 74HC and CD4000 logic; more from SPICE files (`.lib`, `.mod`): diodes, transistors and subcircuits made of them |
| Input | button, switch, DIP switch, tilt switch, knob, slider, joystick, rotary encoder, touch pads, keypad |
| Output | SSD1306, LCD1602 and LCD2004, ST7920, ILI9341 colour screen, MAX7219 and NeoPixel panels, 7-segment digits, LED bar, NeoPixel, buzzer, speaker, PCM5102, DFPlayer Mini, relay, servo, stepper motor with A4988 or TMC2209, fan |
| Sensors and memory | DS18B20, DHT11, DHT22, HC-SR04, VL53L0X, thermistor, light and motion modules, MPU-6050, DS1307, HX711, infrared, INMP441 microphone, EEPROM, flash, SD card, 74HC595 |
| Wires | UART, I2C (also behind a TCA9548A), SPI, I2S, 1-Wire, CAN (built into the ESP32 and STM32, or an MCP2515), and Wi-Fi to a simulated network; several controller boards in one circuit, each with its own program; several KiCad boards joined by cables |
| Python | MicroPython on a Pico, with a small editor in the page |
| Tools | circuit editor with code, schematic (also of KiCad boards), export as KiCad schematic, oscilloscope, logic and protocol analyzer, comparing two runs, report as PDF, export of a project as one file, scripted run-throughs of a board, trying out defects, debugging with GDB |

![A KiCad board runs in the Studio, with one violation](pictures/kicad.png)

*A KiCad board, drawn from its copper, with its own program: the Touch Music Kit. The supply of its
LEDs is too low, and the Studio says so.*

## Try it

**[Open the Studio in your browser](https://yogpanjarale.github.io/simple/)**,
press **Run** and turn a knob. *Help > Guided tour* shows the rest in seven steps; what to try and
what to report is in [studio/TESTING.md](studio/TESTING.md). Everything runs on your own computer; your
files are not sent anywhere.

To build it yourself you need [Rust](https://rustup.rs), Python 3 and a browser.

```sh
git clone https://github.com/YogPanjarale/simple.git
cd simple/studio
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/studio.wasm .
python start.py
```

Then open the address it prints.

The ESP32, STM32, SAMD21 and ATmega328P projects start right away. Projects with a Pico ask for the boot ROM of the RP2040, which may not
be passed on here; `engine/scripts/rp2040-rom.sh` fetches it from Raspberry Pi. More about the
Studio, and how to open your own board, is in [studio/README.md](studio/README.md).

## How it is built

Plain Rust and plain JavaScript, without a framework.

| Folder | What it does |
|---|---|
| `engine/crates/arm`, `riscv`, `xtensa` | run the instructions of the processors |
| `engine/crates/rp2`, `esp`, `stm32`, `samd`, `avr` | the chips around them: timers, pins, buses, radio |
| `engine/crates/solver` | voltages and currents of a circuit over time |
| `engine/crates/board` | parts, wires, checks, defects and run-throughs |
| `engine/crates/copper`, `diagram` | read KiCad boards and Wokwi diagrams |
| `engine/crates/debug` | lets GDB connect to a simulated chip |
| `studio` | the page in the browser |

## How we know that it is right

The models are compared with something else wherever that is possible: the processors with the
official RISC-V tests, QEMU and CoreMark, the circuit solver with formulas and ngspice, and the
connections of a board with KiCad. Parts follow their data sheets, and the source of each is noted in
[rules.txt](engine/crates/board/src/parts/rules.txt).

```sh
cd engine
cargo test --workspace
```

These are 1417 tests. Those that need a file which may not be passed on say so and are skipped.

## Not there yet

- **Speed.** Data for displays and sound goes from chip to part in rows of bits, and I2C in whole
  bytes, unless something else is on the wires or a probe looks at them; then every edge is
  simulated. In the browser a small ESP32 project and the flight computer run in real time, the
  console at 0.9 and the music kit at 0.7 of it, the printer at a fifth, the car with its three
  boards at a fiftieth.
- **Sound.** A speaker plays its real sound when the board keeps up with real time. A slower board, such
  as one with an amplifier, is heard as one plain tone for each speaker.
- **Changing a KiCad board.** Circuits can be drawn in the Studio; boards from KiCad are opened, and only their values change.
- **Compiling.** Bring the compiled program along. Only Python on a Pico needs none.

## Looking for your opinion

Does it start for you? Where did you get stuck? Is something wrong compared with a real board?
Please [open an issue](https://github.com/YogPanjarale/simple/issues).

## Licence

No licence has been chosen for the project yet. Files made by others and their licences are listed in
[engine/THIRD_PARTY.md](engine/THIRD_PARTY.md).
