//! `stm32/programs/can.c`: the bxCAN of an STM32F103 at 500 kbit/s, and a scripted node, each
//! behind its transceiver.

use board::can::{Frame, wire_bits};
use board::{Design, Session, Sidecar};
use serde_json::json;
use silicon::elf;
use std::collections::BTreeMap;

const TEXT: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
U1 STM32F103C8T6: VBAT=3V3 VDD=3V3 VDDA=3V3 VSS=GND VSSA=GND NRST=NRST BOOT0=GND PA9=SERIAL PB0=GO PB1=FILL PB8=R1 PB9=T1
C1 100nF: NRST GND
U2 script: 3V3=3V3 GND=GND IO4=T2 IO5=R2 IO6=SERIAL IO7=GO IO8=FILL
U3 SN65HVD230: D=T1 R=R1 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
U4 SN65HVD230: D=T2 R=R2 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
R1 120: H L
R2 120: H L
SW1 PTS645: 1=H 2=L";

/// The other node: it sends what the filters are to sort, later five frames for a full FIFO.
const NODE: &str = "uarton 6 115200
canon 4 5 500k
until 7 1
can 100 11
can 101 12
can 1abcdef 13
can 205 14
can 300 15
can 310 16
can 4aa 17
until 8 1
can 100 01
can 100 02
can 100 03
can 100 04
can 100 05";

struct Bench {
    session: Session,
}

impl Bench {
    fn new() -> Bench {
        let mut side = Sidecar::default();
        side.parts
            .insert("U2".into(), BTreeMap::from([("script".into(), NODE.into())]));
        let mut session = Session::new(Design::from_text(TEXT).unwrap(), &side, &board::chips::registry).unwrap();
        let program = concat!(env!("CARGO_MANIFEST_DIR"), "/../stm32/fixtures/can-f103.elf");
        session
            .board
            .load("U1", &elf::elf(&std::fs::read(program).unwrap()).unwrap())
            .unwrap();
        Bench { session }
    }

    fn node(&self) -> impl Iterator<Item = &str> {
        let lines = self.session.board.console.iter().filter(|line| line.part == "U2");
        lines.map(|line| line.text.trim_end())
    }

    /// What the program printed, a line each.
    fn printed(&self) -> Vec<String> {
        let bytes: Vec<u8> = self
            .node()
            .filter_map(|line| line.strip_prefix("rx6 [")?.strip_suffix(']'))
            .map(|byte| u8::from_str_radix(byte, 16).unwrap())
            .collect();
        let text = String::from_utf8_lossy(&bytes);
        // Whole lines only.
        let whole = text.rfind('\n').map_or("", |end| &text[..=end]);
        whole.lines().map(str::to_string).collect()
    }

    fn frames(&self) -> Vec<String> {
        self.node()
            .filter(|line| line.starts_with("can "))
            .map(str::to_string)
            .collect()
    }

    /// Runs until the program has printed `wanted` whole lines that start so.
    fn until(&mut self, start: &str, wanted: usize) -> String {
        for _ in 0..4000 {
            let lines = self.printed();
            let found: Vec<_> = lines.iter().filter(|line| line.starts_with(start)).collect();
            if found.len() >= wanted {
                return found[wanted - 1].clone();
            }
            self.session.run(0.00025).unwrap();
        }
        panic!(
            "no {start:?}: {:#?}\n{:#?}",
            self.printed(),
            self.session.board.findings
        );
    }

    fn switch(&mut self, action: &str) {
        self.session.command(&json!({"part": "SW1", "do": action})).unwrap();
    }
}

/// The changes of the one net of a Value Change Dump.
fn edges(dump: &str) -> Vec<(u64, bool)> {
    let mut at = 0;
    let mut edges = Vec::new();
    for line in dump.lines() {
        if let Some(time) = line.strip_prefix('#') {
            at = time.parse().unwrap();
        } else if line == "0!" || line == "1!" {
            edges.push((at, line == "1!"));
        }
    }
    edges
}

#[test]
fn an_stm32_on_the_bus() {
    let mut bench = Bench::new();
    bench.session.command(&json!({"do": "probe", "nets": ["T1"]})).unwrap();
    // Asleep after reset: MSR shows SLAK.
    assert_eq!(bench.until("sleeps", 1), "sleeps 2");
    assert_eq!(bench.until("loop", 1), "loop 0");
    assert_eq!(bench.until("join", 1), "join 1");

    // What passed: FIFO, filter number, RIR, length, first byte.
    bench.until("sent", 1);
    let got: Vec<_> = bench
        .printed()
        .into_iter()
        .filter(|line| line.starts_with("got"))
        .collect();
    let id = |id: u32| format!("{:x}", id << 21);
    assert_eq!(
        got,
        [
            format!("got 0 0 {} 1 11", id(0x100)),
            format!("got 0 1 {:x} 1 13", 0x1abcdef << 3 | 4),
            format!("got 1 0 {} 1 14", id(0x205)),
            format!("got 1 1 {} 1 15", id(0x300)),
            format!("got 0 2 {} 1 17", id(0x4aa)),
        ]
    );
    assert_eq!(bench.until("sent", 1), "sent 3");

    // The reply on the transmit line, bit by bit at 500 kbit/s.
    let dump = bench.session.command(&json!({"do": "vcd"})).unwrap();
    let edges = edges(dump.as_str().unwrap());
    let bit = 2_000_000;
    let (wire, _) = wire_bits(&Frame::new(0x321, &[0xde, 0xad]).unwrap());
    let level = |t: u64| edges[edges.partition_point(|edge| edge.0 <= t) - 1].1;
    let found = edges
        .iter()
        .filter(|edge| !edge.1)
        .any(|edge| (0..wire.len()).all(|k| level(edge.0 + bit * k as u64 + bit / 2) == wire[k]));
    assert!(found, "the frame 321 [de ad] is not on TXD");
    // Every dominant stretch is a whole number of bits.
    let odd: Vec<_> = edges
        .windows(2)
        .skip(1)
        .filter(|pair| !pair[0].1)
        .map(|pair| pair[1].0 - pair[0].0)
        .filter(|length| (length + 40_000) % bit > 80_000)
        .collect();
    assert!(odd.is_empty(), "{odd:?}");

    // Three requests, the first already on its way: all taken (TME clear, CODE and LOW show
    // the one that comes last), then all empty with TXOK.
    let first = bench.until("three", 1);
    let second = bench.until("three", 2);
    let words = |line: &str| {
        let parts: Vec<_> = line.split(' ').skip(1).collect();
        parts
            .iter()
            .map(|word| u32::from_str_radix(word, 16).unwrap())
            .collect::<Vec<_>>()
    };
    for (line, last) in [(&first, 1), (&second, 2)] {
        let [taken, done] = words(line)[..] else {
            panic!("{line}")
        };
        assert_eq!(taken >> 26 & 7, 0, "{line}");
        // Mailbox 0 (0x700) is on the bus; by identifier 1 comes last, by order 2.
        let by_identifier = if last == 1 { 0 } else { last };
        assert_eq!(taken >> 24 & 3, by_identifier, "{line}");
        assert_eq!(done & 0x1c03_0303, 0x1c03_0303, "{line}");
    }
    assert_eq!(bench.until("abort", 1), "abort 1 1");
    assert_eq!(bench.until("full", 1), "full 1b 1 2 5");
    let frames = bench.frames();
    let ours: Vec<_> = frames.iter().filter(|line| line.starts_with("can rx")).collect();
    assert_eq!(
        ours,
        [
            "can rx 321 [de, ad]",
            "can rx 700 []",
            "can rx 300 []",
            "can rx 500 []",
            "can rx 700 []",
            "can rx 500 []",
            "can rx 300 []",
            "can rx 600 []",
        ]
    );

    // Bus-off by a short between the lines, recovery asked for by software.
    bench.until("short", 1);
    bench.switch("press");
    let off = words(&bench.until("off", 1));
    // EWGF, EPVF, BOFF; LEC 5: sent dominant, read recessive; 32 errors of 8 make 256.
    assert_eq!(off, [0x57, 0], "{off:x?}");
    bench.switch("release");
    let released = bench.session.board.t;
    assert_eq!(bench.until("stays", 1), "stays 7");
    let back = words(&bench.until("back", 1));
    assert_eq!(back, [0, 3, 0], "{back:x?}");
    // Recovery takes 128 times 11 bits from the request at the least.
    assert!(bench.session.board.t - released > 128 * 11 * bit);

    // The same with ABOM: it recovers by itself and leaves the bus again while the short lasts.
    bench.until("short", 2);
    bench.switch("press");
    let off = words(&bench.until("off", 2));
    assert_eq!(off[0] & 7, 7, "{off:x?}");
    bench.session.run(0.02).unwrap();
    bench.switch("release");
    let back = words(&bench.until("back", 2));
    assert_eq!(back[1..], [3, 1], "{back:x?}");

    bench.until("done", 1);
    let frames = bench.frames();
    let ours: Vec<_> = frames.iter().filter(|line| line.starts_with("can rx 12")).collect();
    assert_eq!(ours, ["can rx 124 [5a]", "can rx 125 [5a]"]);
    let codes: Vec<_> = bench
        .session
        .board
        .findings
        .iter()
        .map(|finding| finding.code)
        .collect();
    assert!(
        codes.contains(&"can-usb-ram") && codes.contains(&"can-overrun"),
        "{codes:?}"
    );
    assert!(!codes.contains(&"unmodelled-register"), "{codes:?}");
}
