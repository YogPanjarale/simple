// A small byte-buffer handoff to the Rust library. Each open uses a fresh
// instance, so a rejected project cannot contaminate the next board.

export async function loadModule(url = 'studio.wasm') {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`the simulator could not be loaded (${response.status}); build studio.wasm first`);
  return WebAssembly.compile(await response.arrayBuffer());
}

export function createWasmEngine(module) {
  let wasm = null;
  const encoder = new TextEncoder(), decoder = new TextDecoder();

  function give(bytes) {
    const at = wasm.room(bytes.length);
    new Uint8Array(wasm.memory.buffer, at, bytes.length).set(bytes);
  }
  function bytes(length) {
    return new Uint8Array(wasm.memory.buffer, wasm.out(), length).slice();
  }
  function add(file) {
    const name = encoder.encode(file.name), packet = new Uint8Array(4 + name.length + file.bytes.length);
    new DataView(packet.buffer).setUint32(0, name.length, true);
    packet.set(name, 4);
    packet.set(file.bytes, 4 + name.length);
    give(packet);
    answer(wasm.file());
  }
  function answer(length) {
    const message = JSON.parse(decoder.decode(bytes(length)));
    if (message.error !== undefined) throw new Error(message.error);
    return message.ok;
  }

  return {
    demo: false,
    async open(project) {
      wasm = (await WebAssembly.instantiate(await module, {})).exports;
      wasm.start();
      project.files.forEach(add);
      if (project.rom) {
        give(project.rom);
        wasm.set_rom();
      }
      give(encoder.encode(project.id));
      return answer(wasm.open_board());
    },
    /** Another program for a controller of the open board, see `firmware.js`. */
    update(part, files) {
      files.forEach(add);
      give(encoder.encode(part));
      return answer(wasm.update_firmware());
    },
    run(seconds) { answer(wasm.run(seconds)); },
    command(command) {
      give(encoder.encode(JSON.stringify(command)));
      return answer(wasm.command());
    },
    snapshot() { return answer(wasm.snapshot()); },
    sound(part) {
      give(encoder.encode(part));
      const data = bytes(wasm.sound());
      if (!data.length) return null;
      return { rate: new DataView(data.buffer).getUint32(0, true), samples: new Float32Array(data.buffer, 4) };
    },
    screen(part) {
      give(encoder.encode(part));
      const data = bytes(wasm.screen());
      if (!data.length) return null;
      const header = new DataView(data.buffer, data.byteOffset, 12);
      const width = header.getUint32(0, true), height = header.getUint32(4, true), version = header.getUint32(8, true);
      const rgb = data.slice(12);
      if (rgb.length !== width * height * 3) throw new Error('the display returned the wrong number of pixels');
      return { width, height, version, rgb };
    },
  };
}
