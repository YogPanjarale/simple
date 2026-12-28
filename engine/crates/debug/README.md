# Debugging a program on a simulated chip

In `engine/`, once: `scripts/rp2040-rom.sh`. Then:

    cargo run --release -p debug -- path/to/program.elf
    arm-none-eabi-gdb path/to/program.elf -ex "target remote :3333"

Breakpoints, steps, variables, both cores as threads and `monitor reset` work as with a debug probe. While the program
stands still, simulated time does too. Watching a variable is slow, because GDB then steps through the program.

VS Code, with the extension Cortex-Debug, in `.vscode/launch.json`:

    {
      "version": "0.2.0",
      "configurations": [{
        "name": "Simulated Pico",
        "type": "cortex-debug",
        "request": "attach",
        "servertype": "external",
        "gdbTarget": "localhost:3333",
        "executable": "${workspaceFolder}/build/program.elf"
      }]
    }
