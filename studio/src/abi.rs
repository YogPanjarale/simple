//! Byte buffers keep JavaScript and wasm independent of a binding generator.

use crate::{Engine, Project};
use serde_json::{json, Value};
use std::cell::RefCell;

thread_local! {
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static FILES: RefCell<Vec<(String, Vec<u8>)>> = const { RefCell::new(Vec::new()) };
    static ROM: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
    static BOARD: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

fn take_input() -> Vec<u8> {
    INPUT.with(|input| input.take())
}

fn output(bytes: Vec<u8>) -> usize {
    OUTPUT.with(|output| {
        let mut output = output.borrow_mut();
        let length = bytes.len();
        *output = bytes;
        length
    })
}

fn answer(result: Result<Value, String>) -> usize {
    let value = match result {
        Ok(value) => json!({"ok": value}),
        Err(message) => json!({"error": message}),
    };
    output(value.to_string().into_bytes())
}

fn with_board(action: impl FnOnce(&mut Engine) -> Result<Value, String>) -> Result<Value, String> {
    BOARD.with(|board| {
        let mut board = board.borrow_mut();
        let engine = board.as_mut().ok_or("no board is open")?;
        action(engine)
    })
}

#[no_mangle]
pub extern "C" fn room(length: usize) -> *mut u8 {
    INPUT.with(|input| {
        let mut input = input.borrow_mut();
        *input = vec![0; length];
        input.as_mut_ptr()
    })
}

#[no_mangle]
pub extern "C" fn out() -> *const u8 {
    OUTPUT.with(|output| output.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn start() {
    BOARD.with(|board| *board.borrow_mut() = None);
    FILES.with(|files| files.borrow_mut().clear());
    ROM.with(|rom| *rom.borrow_mut() = None);
    let _ = take_input();
}

#[no_mangle]
pub extern "C" fn file() -> usize {
    answer((|| {
        let bytes = take_input();
        if bytes.len() < 4 {
            return Err("a file packet needs a name length".into());
        }
        let name_length = u32::from_le_bytes(
            bytes[..4]
                .try_into()
                .map_err(|_| "invalid file name length")?,
        ) as usize;
        if name_length == 0 || bytes.len() < 4 + name_length {
            return Err("a file packet has an invalid name".into());
        }
        let name = String::from_utf8(bytes[4..4 + name_length].to_vec())
            .map_err(|_| "a file name is not UTF-8")?;
        FILES.with(|files| {
            files
                .borrow_mut()
                .push((name, bytes[4 + name_length..].to_vec()))
        });
        Ok(Value::Null)
    })())
}

#[no_mangle]
pub extern "C" fn set_rom() {
    ROM.with(|rom| *rom.borrow_mut() = Some(take_input()));
}

#[no_mangle]
pub extern "C" fn open_board() -> usize {
    answer((|| {
        let id = String::from_utf8(take_input()).map_err(|_| "the project id is not UTF-8")?;
        let files = FILES.with(|files| files.take());
        let rom = ROM.with(|rom| rom.take());
        let engine = Engine::open(Project { id, files, rom })?;
        let describe = engine.describe();
        BOARD.with(|board| *board.borrow_mut() = Some(engine));
        Ok(describe)
    })())
}

/// Takes the files given with `file` as the new program of the controller named in the input,
/// or of the only one if that is empty. Answers as `Session::update_firmware` does.
#[no_mangle]
pub extern "C" fn update_firmware() -> usize {
    answer((|| {
        let part = String::from_utf8(take_input()).map_err(|_| "the part id is not UTF-8")?;
        let files = FILES.with(|files| files.take());
        let part = (!part.is_empty()).then_some(part.as_str());
        with_board(|engine| Ok(engine.update_firmware(part, &files)))
    })())
}

#[no_mangle]
pub extern "C" fn run(seconds: f64) -> usize {
    answer(with_board(|engine| {
        engine.run(seconds)?;
        Ok(Value::Null)
    }))
}

#[no_mangle]
pub extern "C" fn command() -> usize {
    answer((|| {
        let command: Value =
            serde_json::from_slice(&take_input()).map_err(|error| format!("command: {error}"))?;
        with_board(|engine| engine.command(&command))
    })())
}

#[no_mangle]
pub extern "C" fn snapshot() -> usize {
    answer(with_board(|engine| Ok(engine.snapshot())))
}

/// The rate and then the new samples of a speaker; nothing for other parts.
#[no_mangle]
pub extern "C" fn sound() -> usize {
    let part = String::from_utf8(take_input()).unwrap_or_default();
    let sound = BOARD.with(|board| {
        board
            .borrow_mut()
            .as_mut()
            .and_then(|engine| engine.sound(&part))
    });
    let Some((rate, samples)) = sound else {
        return output(Vec::new());
    };
    let mut bytes = Vec::with_capacity(4 + 4 * samples.len());
    bytes.extend_from_slice(&rate.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    output(bytes)
}

#[no_mangle]
pub extern "C" fn screen() -> usize {
    let part = String::from_utf8(take_input()).unwrap_or_default();
    let screen = BOARD.with(|board| board.borrow().as_ref().map(|engine| engine.screen(&part)));
    let Some(Ok(Some(screen))) = screen else {
        return output(Vec::new());
    };
    let mut bytes = Vec::with_capacity(12 + screen.rgb.len());
    bytes.extend_from_slice(&screen.width.to_le_bytes());
    bytes.extend_from_slice(&screen.height.to_le_bytes());
    bytes.extend_from_slice(&(screen.version as u32).to_le_bytes());
    bytes.extend_from_slice(&screen.rgb);
    output(bytes)
}
