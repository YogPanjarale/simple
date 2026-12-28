//! Debugs a program on a simulated ESP32-C3, with a small client of our own and with GDB itself.
//! The program crashes on purpose: `crates/esp/fixtures/panic`.

use esp::{Esp, Model, Parts};
use silicon::chip::{Chip, Halt, RunStop};
use silicon::debug::Debug;
use silicon::elf::{self, Image};
use silicon::time::MS;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::Command;
use std::time::Duration;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../esp/fixtures/");

fn program() -> Image {
    elf::elf(&std::fs::read(format!("{FIXTURES}panic-c3.elf")).unwrap()).unwrap()
}

fn chip() -> Esp {
    let mut chip = Esp::new(Model::C3, Parts::default()).unwrap();
    chip.load(&program()).unwrap();
    chip
}

/// Serves one debugger in a thread of its own.
fn served() -> SocketAddr {
    let mut chip = chip();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        debug::serve(&mut chip, 0, stream).unwrap();
    });
    address
}

struct Client(TcpStream);

impl Client {
    fn connect(address: SocketAddr) -> Client {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut client = Client(stream);
        assert_eq!(client.ask("QStartNoAckMode"), "OK");
        client.0.write_all(b"+").unwrap();
        client
    }

    fn answer(&mut self) -> String {
        let mut text = Vec::new();
        let mut byte = [0];
        while byte[0] != b'#' {
            self.0.read_exact(&mut byte).unwrap();
            text.push(byte[0]);
        }
        self.0.read_exact(&mut [0; 2]).unwrap();
        let text = String::from_utf8(text).unwrap();
        text.trim_start_matches(['+', '$']).trim_end_matches('#').into()
    }

    /// The answer, past what the chip has to say meanwhile.
    fn ask(&mut self, text: &str) -> String {
        let sum = text.bytes().fold(0u8, u8::wrapping_add);
        self.0.write_all(format!("${text}#{sum:02x}").as_bytes()).unwrap();
        loop {
            let answer = self.answer();
            if answer == "OK" || !answer.starts_with('O') {
                return answer;
            }
        }
    }

    /// Reads a word of memory, or register `p…`.
    fn word(&mut self, question: &str) -> u32 {
        u32::from_str_radix(&self.ask(question), 16).unwrap().swap_bytes()
    }
}

#[test]
fn esp_registers_memory_steps_and_reset() {
    let mut gdb = Client::connect(served());
    assert_eq!(gdb.ask("?"), "T05thread:1;");
    assert_eq!(gdb.ask("qfThreadInfo"), "m1");
    // 32 registers, the program counter and the five of a trap
    assert_eq!(gdb.ask("g").len(), 38 * 8);
    // The program counter is register 0x20 of the description.
    assert_eq!(gdb.word("p20"), 0x4000_0000);
    assert_eq!(gdb.ask("vCont;s:1"), "T05thread:1;");
    let second = gdb.word("p20");
    assert!(second != 0x4000_0000 && second >> 20 == 0x400, "{second:#x}");

    assert_eq!(gdb.ask("P7=78563412"), "OK");
    assert_eq!(gdb.word("p7"), 0x1234_5678);
    // x0 stays zero, the program counter can be set.
    assert_eq!(gdb.ask("P0=78563412"), "OK");
    assert_eq!(gdb.word("p0"), 0);
    assert_eq!(gdb.ask("P20=00000040"), "OK");
    assert_eq!(gdb.word("p20"), 0x4000_0000);
    // Odd places in RAM, the flash through its cache, and a register of a UART
    assert_eq!(gdb.ask("M3fc90101,5:0102030405"), "OK");
    assert_eq!(gdb.ask("m3fc90101,5"), "0102030405");
    assert_eq!(gdb.ask("m60000000,4").len(), 8);
    // Neither memory that does not exist, nor the mask ROM
    assert_eq!(gdb.ask("mf0000000,4"), "E01");
    assert_eq!(gdb.ask("M40000000,4:00000000"), "E01");
    assert_eq!(gdb.ask("M3ff00000,4:00000000"), "E01");

    assert!(gdb.ask("qRcmd,7265736574").len() > 20);
    assert_eq!(gdb.word("p20"), 0x4000_0000);
}

#[test]
fn esp_a_breakpoint_and_then_the_crash() {
    let mut gdb = Client::connect(served());
    let image = program();
    let read_sensor = image.symbol("read_sensor").unwrap().address;
    assert_eq!(gdb.ask(&format!("Z1,{read_sensor:x},2")), "OK");
    assert_eq!(gdb.ask("vCont;c"), "T05thread:1;");
    assert_eq!(gdb.word("p20"), read_sensor);
    // Its argument is the null pointer.
    assert_eq!(gdb.word("pa"), 0);
    // The flash can be read and written, as GDB's `load` does.
    let code = gdb.ask(&format!("m{read_sensor:x},4"));
    assert_eq!(gdb.ask(&format!("M{read_sensor:x},4:{code}")), "OK");
    assert_eq!(gdb.ask(&format!("m{read_sensor:x},4")), code);
    assert_eq!(gdb.ask(&format!("z1,{read_sensor:x},2")), "OK");
    // The fault is a stop of its own: SIGSEGV, before the first instruction of the handler.
    assert_eq!(gdb.ask("vCont;c"), "T0bthread:1;");
    // mepc, mcause and mtval: a load access fault at 0x0c
    let (name, offset) = image.lookup(gdb.word("p23")).unwrap();
    assert_eq!((name, offset < 8), ("read_sensor", true));
    assert_eq!(gdb.word("p24"), 5);
    assert_eq!(gdb.word("p25"), 0x0c);
}

#[test]
fn esp_a_debugger_changes_nothing() {
    let (mut alone, mut debugged) = (chip(), chip());
    debugged.attach(true);
    let image = program();
    let places: Vec<u32> = ["app_main", "vTaskDelay"]
        .iter()
        .map(|name| image.symbol(name).unwrap().address)
        .collect();
    debugged.stop_at(&places);
    let end = 600 * MS;
    alone.run(end);
    let mut halts = 0;
    loop {
        let run = debugged.run(end);
        let RunStop::Halted { by, .. } = run.stop else { break };
        halts += 1;
        if by == Halt::Breakpoint {
            debugged.step(0);
        }
    }
    assert!(halts > 2, "{halts} halts");
    assert_eq!(alone.drain_events(), debugged.drain_events());
}

/// The variable GDB_RISCV may name the program.
#[test]
fn esp_gdb_stops_and_shows_the_crash() {
    let named = std::env::var("GDB_RISCV").ok();
    let name = named
        .iter()
        .map(String::as_str)
        .chain(["riscv32-esp-elf-gdb", "gdb-multiarch"])
        .find(|name| Command::new(name).arg("--version").output().is_ok());
    let Some(name) = name else {
        eprintln!("skipped: no GDB for RISC-V; the variable GDB_RISCV can name one");
        return;
    };
    let mut command = Command::new(name);
    command.args(["-nx", "-batch", "-ex", "set confirm off"]);
    command.args(["-ex", &format!("target remote {}", served())]);
    for line in ["break read_sensor", "continue", "backtrace", "delete", "continue"] {
        command.args(["-ex", line]);
    }
    let output = command.arg(format!("{FIXTURES}panic-c3.elf")).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("read_sensor ("), "{text}");
    assert!(text.contains("app_main () at"), "{text}");
    assert!(text.contains("SIGSEGV"), "{text}");
}
