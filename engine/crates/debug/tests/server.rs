//! Debugs programs on a simulated RP2040, with a small client of our own and with GDB itself.

use rp2::{Parts, Rp2040};
use silicon::chip::Chip;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FOLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/");

fn chip(program: &str) -> Option<Rp2040> {
    let Ok(rom) = std::fs::read(format!("{FOLDER}../rp2/rom/rp2040-b2.elf")) else {
        eprintln!("skipped: scripts/rp2040-rom.sh fetches the boot ROM");
        return None;
    };
    let program = std::fs::read(format!("{FOLDER}{program}")).unwrap();
    let mut chip = Rp2040::new(&rom, Parts::PICO).unwrap();
    chip.load(&silicon::elf::elf(&program).unwrap()).unwrap();
    Some(chip)
}

/// Serves one debugger in a thread of its own.
fn served(program: &str) -> Option<SocketAddr> {
    let mut chip = chip(program)?;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        debug::serve(&mut chip, 0, stream).unwrap();
    });
    Some(address)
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

    fn send(&mut self, text: &str) {
        let sum = text.bytes().fold(0u8, u8::wrapping_add);
        self.0.write_all(format!("${text}#{sum:02x}").as_bytes()).unwrap();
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

    fn ask(&mut self, text: &str) -> String {
        self.send(text);
        self.answer()
    }

    /// Reads a word of memory, or register `p…`.
    fn word(&mut self, question: &str) -> u32 {
        u32::from_str_radix(&self.ask(question), 16).unwrap().swap_bytes()
    }
}

const MULTICORE: &str = "../rp2/fixtures/multicore_runner.elf";

#[test]
fn registers_memory_steps_and_reset() {
    let Some(address) = served(MULTICORE) else { return };
    let mut gdb = Client::connect(address);
    assert_eq!(gdb.ask("?"), "T05thread:1;");
    // The reset vector of the boot ROM
    let start = gdb.word("m4,4") & !1;
    assert_eq!(gdb.word("pf"), start);
    assert_eq!(gdb.ask("vCont;s:1"), "T05thread:1;");
    assert_ne!(gdb.word("pf"), start);

    assert_eq!(gdb.ask("P7=78563412"), "OK");
    assert_eq!(gdb.word("p7"), 0x1234_5678);
    assert_eq!(gdb.ask("g").len(), 19 * 8);
    // Odd places, plain bytes with an escaped '}', flash, and a register of the watchdog
    assert_eq!(gdb.ask("M20000101,5:0102030405"), "OK");
    assert_eq!(gdb.ask("m20000100,8"), "0001020304050000");
    assert_eq!(gdb.ask("X20000101,2:}]z"), "OK");
    assert_eq!(gdb.ask("m20000101,2"), "7d7a");
    assert_eq!(gdb.ask("M10000000,4:01020304"), "OK");
    assert_eq!(gdb.ask("m10000000,4"), "01020304");
    assert_eq!(gdb.ask("m40058000,4"), "00000007");
    // Neither memory that does not exist, nor the boot ROM, nor nonsense
    assert_eq!(gdb.ask("mf0000000,4"), "E01");
    assert_eq!(gdb.ask("M0,4:00000000"), "E01");
    assert_eq!(gdb.ask("m"), "E01");
    assert_eq!(gdb.ask("vUnknown"), "");

    assert!(gdb.ask("qRcmd,7265736574").len() > 20);
    assert_eq!(gdb.word("pf"), start);
}

#[test]
fn a_breakpoint_stops_the_second_core() {
    let Some(address) = served(MULTICORE) else { return };
    let mut gdb = Client::connect(address);
    assert_eq!(gdb.ask("qfThreadInfo"), "m1,2");
    // core1_wrapper in the SDK is run by core 1 only.
    let image = silicon::elf::elf(&std::fs::read(format!("{FOLDER}{MULTICORE}")).unwrap()).unwrap();
    let wrapper = image.symbol("core1_wrapper").unwrap().address & !1;
    assert_eq!(gdb.ask(&format!("Z1,{wrapper:x},2")), "OK");
    // A reset does not forget it.
    assert!(gdb.ask("qRcmd,7265736574").len() > 20);
    assert_eq!(gdb.ask("vCont;c"), "T05thread:2;");
    assert_eq!(gdb.word("pf"), wrapper);
    // One step of core 1, while core 0 goes on.
    assert_eq!(gdb.ask("vCont;s:2;c"), "T05thread:2;");
    assert_eq!(gdb.word("pf"), wrapper + 2);
    assert_eq!(gdb.ask(&format!("z1,{wrapper:x},2")), "OK");
    // At its end the C library stops with a breakpoint instruction.
    assert_eq!(gdb.ask("vCont;c"), "T05thread:1;");
    let end = image.symbol("_exit").unwrap().address & !1;
    assert_eq!(gdb.word("pf"), end);
}

#[test]
fn a_running_program_can_be_stopped() {
    let Some(address) = served("fixtures/squares.elf") else {
        return;
    };
    let mut gdb = Client::connect(address);
    for _ in 0..2 {
        gdb.send("vCont;c");
        std::thread::sleep(Duration::from_millis(50));
        gdb.0.write_all(&[3]).unwrap();
        assert_eq!(gdb.answer(), "T02thread:1;");
    }
    assert_eq!(gdb.word("pf") >> 24, 0x20);
}

#[test]
fn a_debugger_changes_nothing() {
    use silicon::chip::{Halt, RunStop};
    use silicon::debug::Debug;
    use silicon::time::MS;
    let Some(mut alone) = chip(MULTICORE) else { return };
    let mut debugged = chip(MULTICORE).unwrap();
    debugged.attach(true);
    // Two places that both cores pass often
    let image = silicon::elf::elf(&std::fs::read(format!("{FOLDER}{MULTICORE}")).unwrap()).unwrap();
    let places = ["multicore_fifo_push_blocking", "uart_write_blocking", "main"];
    let places: Vec<u32> = places
        .iter()
        .filter_map(|name| image.symbol(name))
        .map(|symbol| symbol.address & !1)
        .collect();
    assert!(!places.is_empty());
    debugged.stop_at(&places);
    alone.run(30 * MS);
    let mut halts = 0;
    loop {
        let run = debugged.run(30 * MS);
        let RunStop::Halted { core, by } = run.stop else { break };
        assert_eq!(by, Halt::Breakpoint);
        halts += 1;
        if halts % 2 == 0 {
            debugged.step(core as usize);
        }
    }
    assert!(halts > 3, "{halts} halts");
    assert_eq!(alone.drain_events(), debugged.drain_events());
}

/// Commands for GDB and all it writes. The variable GDB may name the program.
fn gdb(address: SocketAddr, commands: &[&str]) -> Option<String> {
    let named = std::env::var("GDB").ok();
    let names = named
        .iter()
        .map(String::as_str)
        .chain(["gdb-multiarch", "arm-none-eabi-gdb"]);
    let name = names
        .into_iter()
        .find(|name| Command::new(name).arg("--version").output().is_ok());
    let Some(name) = name else {
        eprintln!("skipped: no GDB for ARM; the variable GDB can name one");
        return None;
    };
    let mut command = Command::new(name);
    command.args(["-nx", "-batch", "-ex", "set confirm off", "-ex", "set pagination off"]);
    command.args(["-ex", &format!("target remote {address}")]);
    for line in commands {
        command.args(["-ex", line]);
    }
    command.arg(format!("{FOLDER}fixtures/squares.elf"));
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let began = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if began.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "GDB does not come to an end:\n{}",
                String::from_utf8_lossy(&output.stdout)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    let text = [output.stdout, output.stderr].concat();
    Some(String::from_utf8_lossy(&text).into_owned())
}

#[test]
fn gdb_stops_steps_reads_and_changes_variables() {
    let Some(address) = served("fixtures/squares.elf") else {
        return;
    };
    let commands = [
        "break square if n == 3",
        "continue",
        "echo A:\\n",
        "backtrace",
        "next",
        "echo B:\\n",
        "print result",
        "print sum",
        "finish",
        "delete",
        "tbreak square",
        "set var sum = 1000",
        "continue",
        "print sum",
        "info threads",
        "load",
        "monitor reset",
        "maintenance flush register-cache",
        "echo C:\\n",
        "print/x $pc",
    ];
    let Some(text) = gdb(address, &commands) else { return };
    let after = |mark: &str| {
        text.split(mark)
            .nth(1)
            .unwrap_or_else(|| panic!("no {mark} in\n{text}"))
    };
    assert!(after("A:\n").starts_with("#0  square (n=3) at"), "{text}");
    assert!(after("A:\n").contains("in main () at"), "{text}");
    // 3 * 3, and 1 + 4 so far
    assert!(after("B:\n").starts_with("$1 = 9\n$2 = 5\n"), "{text}");
    assert!(after("B:\n").contains("Value returned is $3 = 9"), "{text}");
    assert!(after("B:\n").contains("$4 = 1009"), "{text}");
    assert!(after("B:\n").contains("(core 1)"), "{text}");
    assert!(after("C:\n").starts_with("$5 = 0xea"), "{text}");
}

#[test]
fn gdb_shows_where_a_program_crashes() {
    let Some(address) = served("fixtures/squares.elf") else {
        return;
    };
    let commands = [
        "break square",
        "continue",
        "set var crash = 1",
        "delete",
        "continue",
        "backtrace",
    ];
    let Some(text) = gdb(address, &commands) else { return };
    assert!(text.contains("hard-fault: core 0 at main+"), "{text}");
    assert!(text.contains("SIGSEGV"), "{text}");
    assert!(text.contains("main () at"), "{text}");
}
