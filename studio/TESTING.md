# Testing SIMPLE

Thank you for trying it. SIMPLE simulates a circuit and, where there is a microcontroller,
runs its real firmware. Everything runs in your browser and no file is uploaded.

**Open** the address you were given. On your own computer: `python start.py` in this folder,
then `http://127.0.0.1:8765/`. Use a current Chrome, Edge, Firefox or Safari.

The first visit shows a circuit. Later visits show the start page. The button at the top
left (or File > Open) shows the start page with all examples at any time.

## Ten things to try

| # | Do this | This should happen |
|---|---------|--------------------|
| 1 | Open **Potentiometer ADC**, press **Run**, then **Console**. | The time counts up. The Console prints readings. |
| 2 | Turn a potentiometer (drag it, or focus it and use the arrow keys). | The printed readings change. |
| 3 | Open **LED overcurrent**, press **Run**, open the violation. Press **Apply and rerun**. | It names `led1` and its current. After the change the violation is gone. |
| 4 | Open **555 flasher** and **Run**. Turn the potentiometer. | The LED flashes: about once a second at the left end, twice a second at the right end. |
| 5 | Open **Light threshold switch** and **Run**. Turn the potentiometer right, then left. | The LED goes on a little above the middle (2.61 V) and off a little below it (2.39 V). |
| 6 | In the 555 flasher, press **Waveforms**, set **Span** to 2 s, press **Add probe**, click the wire at the capacitor. | A slow saw-tooth wave between about 1.7 V and 3.3 V. |
| 7 | Press **Edit circuit**, move a part, add a resistor from the Library, press **Done**, then **Run**. | The circuit keeps your change and runs. |
| 8 | Press **Schematic**, then click a line. | The same circuit with symbols. The connected pins are listed. |
| 9 | File > **Export project...**. Then File > **Open...**, **Open files**, choose the file you got. | The same circuit opens again. |
| 10 | Help > **Guided tour** and do the seven steps. If you can, also try it on a phone. | Each step is ticked when you have done it. Nothing covers the buttons. |

## Limits we know

- RP2040 (Raspberry Pi Pico) examples need its boot ROM file from your computer. The page
  links to Raspberry Pi's download. It is not included.
- Some examples run slower than real time in the browser, for example **Distance-controlled tone**.
  How slow depends on your computer. The times shown are simulated time.
- SIMPLE has no compiler: your own project needs the compiled `.bin`, `.elf` or `.uf2` file.
- A part that SIMPLE does not know is left open and named.
- "No violations" covers only the checked limits. Tolerances, noise and radio links are not simulated.

## When something is wrong, write down

1. Browser and its version, and computer or phone.
2. The example (or your own project).
3. The step number above, what you did and what happened.
4. The text in the **Console** and in **Violations**.
5. The project file: File > **Export project...**, and attach it.
