//! The MCP2515 with a scripted SPI master, a transceiver and a scripted node on the bus.

use board::can::{Frame, wire_bits};
use board::{Design, Session, Sidecar};
use serde_json::json;
use std::collections::BTreeMap;

const TEXT: &str = "V1 3.3V Symbol=Simulation_SPICE:VDC: 1=3V3 2=GND
U1 script: 3V3=3V3 GND=GND IO4=CS IO5=SCK IO6=SI IO7=SO IO8=INT
U2 script: 3V3=3V3 GND=GND IO4=T2 IO5=R2
U3 MCP2515: 1=T1 2=R1 9=GND 12=INT 13=SCK 14=SI 15=SO 16=CS 18=3V3
U4 SN65HVD230: D=T1 R=R1 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
U5 SN65HVD230: D=T2 R=R2 VCC=3V3 GND=GND CANH=H CANL=L Rs=GND
R1 120: H L
R2 120: H L
SW1 PTS645: 1=H 2=L";

/// 500 kbit/s from 16 MHz: CNF3, CNF2, CNF1.
const RATE: &str = "02 28 86 f0 00";
const BIT: u64 = 2_000_000;

/// The lines of the master: one transaction of SPI each, and waits.
struct Master {
    lines: String,
    mode: u8,
}

impl Master {
    fn new() -> Master {
        Master {
            lines: "out 4 1\nout 5 0\nwait 100us\n".into(),
            mode: 0,
        }
    }
    fn say(&mut self, bytes: &str) -> &mut Master {
        self.lines += &format!("out 4 0\nspi 5 6 7 {} 1M {bytes}\nout 4 1\nwait 2us\n", self.mode);
        self
    }
    fn wait(&mut self, time: &str) -> &mut Master {
        self.lines += &format!("wait {time}\n");
        self
    }
}

fn session(text: &str, master: &str, node: &str) -> Session {
    let mut side = Sidecar::default();
    for (part, script) in [("U1", master), ("U2", node)] {
        side.parts
            .insert(part.into(), BTreeMap::from([("script".into(), script.into())]));
    }
    Session::new(Design::from_text(text).unwrap(), &side, &|_| None).unwrap()
}

fn log(session: &Session, part: &str) -> Vec<String> {
    let lines = session.board.console.iter().filter(|line| line.part == part);
    lines.map(|line| line.text.trim_end().to_string()).collect()
}

/// What came back on MISO in each transaction, without the byte of the instruction.
fn answers(session: &Session) -> Vec<String> {
    log(session, "U1")
        .iter()
        .filter_map(|line| line.strip_prefix("spi ok "))
        .map(|line| line.get(3..).unwrap_or("").to_string())
        .collect()
}

fn codes(session: &Session) -> Vec<&'static str> {
    let findings = session.board.findings.iter();
    findings
        .map(|finding| finding.code)
        .filter(|code| *code != "console")
        .collect()
}

/// The changes of the one net of a Value Change Dump.
fn edges(session: &mut Session) -> Vec<(u64, bool)> {
    let dump = session.command(&json!({"do": "vcd"})).unwrap();
    let mut at = 0;
    let mut edges = Vec::new();
    for line in dump.as_str().unwrap().lines() {
        if let Some(time) = line.strip_prefix('#') {
            at = time.parse().unwrap();
        } else if line == "0!" || line == "1!" {
            edges.push((at, line == "1!"));
        }
    }
    edges
}

/// Whether these bits start at one of the falling edges, one each `BIT`.
fn carries(edges: &[(u64, bool)], wire: &[bool]) -> bool {
    let level = |t: u64| edges[edges.partition_point(|edge| edge.0 <= t) - 1].1;
    edges
        .iter()
        .filter(|edge| !edge.1)
        .any(|edge| (0..wire.len()).all(|k| level(edge.0 + BIT * k as u64 + BIT / 2) == wire[k]))
}

#[test]
fn loopback_stays_inside() {
    let mut master = Master::new();
    // The reset leaves it in configuration mode.
    master.say("c0").say("03 0e 00 00").say(RATE);
    // Loopback; extended 0x1abcdef8 wants RXM to take anything.
    master.say("02 60 60").say("02 0f 40").say("03 0e 00");
    // Load TX buffer 0 (standard 0x123, two bytes), request it, read the status.
    master
        .say("40 24 60 00 00 02 11 22")
        .say("81")
        .wait("1ms")
        .say("a0 00 00");
    master.say("90 00 00 00 00 00 00 00").say("a0 00");
    // A remote frame of extended format in buffer 1, by RTS of buffer 1.
    master.say("02 41 d5 e8 cd ef 43").say("82").wait("1ms");
    master.say("b0 00").say("90 00 00 00 00 00").say("03 2c 00");
    // Mode 1,1 reads the same registers.
    master.mode = 3;
    // The clock rests high before the chip is selected.
    master.lines += "out 5 1\n";
    master.say("03 0e 00").say("03 28 00 00 00");
    let mut session = session(TEXT, &master.lines, "");
    session.command(&json!({"do": "probe", "nets": ["T1"]})).unwrap();
    session.run(0.01).unwrap();
    let got = answers(&session);
    assert_eq!(got[1], "00 80 87", "{got:?}");
    assert_eq!(got[5], "00 40");
    // RX0IF and TX0IF; reading the buffer with its instruction clears RX0IF.
    assert_eq!(&got[8][..5], "09 09");
    assert_eq!(got[9], "24 60 00 00 02 11 22");
    assert_eq!(got[10], "08");
    // RX status: buffer 0, extended remote frame.
    assert_eq!(&got[13][..2], "58", "{got:?}");
    assert_eq!(got[14], "d5 e8 cd ef 43");
    // TX0IF and TX1IF are left.
    assert_eq!(&got[15][3..], "0c");
    assert_eq!(&got[16][3..], "40");
    assert_eq!(&got[17][3..], "86 f0 00");
    // Nothing on the pin.
    assert!(edges(&mut session).iter().skip(1).all(|edge| edge.1));
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn frames_filters_and_rollover() {
    let mut master = Master::new();
    master.say("c0").say(RATE);
    // Both masks on the eleven bits; filters 0x100 and 0x200 for buffer 0, 0x300 for buffer 1.
    master.say("02 20 ff e0 00 00 ff e0 00 00");
    master.say("02 00 20 00 00 00 40 00 00 00 60 00 00 00");
    // BUKT; interrupts for both buffers and errors; normal mode.
    master.say("02 60 04").say("02 2b 23").say("02 0f 00").wait("1ms");
    master.say("40 24 60 00 00 02 11 22").say("81").wait("1ms");
    master.say("03 30 00").say("03 2c 00 00").wait("3ms");
    master.say("b0 00").say("03 2c 00 00").say("90 00 00 00 00 00 00 00");
    master
        .say("b0 00")
        .say("94 00 00 00 00 00 00")
        .say("a0 00")
        .say("03 1c 00 00");
    // Flags cleared by bit modify: INT rises.
    master.say("05 2d c0 00").say("05 2c 20 00").say("03 2c 00 00");
    let node = "canon 4 5 500k\nwait 3ms\ncan 100 aa bb\ncan 101 01\ncan 200 cc\ncan 300 dd";
    let mut session = session(TEXT, &master.lines, node);
    session.command(&json!({"do": "probe", "nets": ["T1"]})).unwrap();
    session.run(0.0045).unwrap();
    assert!(session.board.net_volts("INT").unwrap() < 0.5);
    session.run(0.01).unwrap();
    assert!(session.board.net_volts("INT").unwrap() > 3.0);
    let heard = log(&session, "U2");
    assert_eq!(
        heard,
        ["can rx 123 [11, 22]", "can sent", "can sent", "can sent", "can sent"]
    );
    let got = answers(&session);
    // TXREQ is gone without an error, TX0IF is set.
    assert_eq!(got[9], "00 00");
    assert_eq!(&got[10][3..], "04 00");
    // Both full, standard data, filter 0; flags RX0, RX1, TX0, ERR; EFLG RX1OVR.
    assert_eq!(&got[11][..2], "c0", "{got:?}");
    assert_eq!(&got[12][3..], "27 80");
    assert_eq!(got[13], "20 00 00 00 02 aa bb");
    // The other one came by rollover of filter 1.
    assert_eq!(&got[14][..2], "87");
    assert_eq!(&got[15][..14], "40 00 00 00 01");
    assert_eq!(&got[15][15..17], "cc");
    assert_eq!(&got[16][..2], "08");
    assert_eq!(&got[17][3..], "00 00");
    assert_eq!(&got[20][3..], "04 00");

    // The frame on TXCAN, bit by bit at 500 kbit/s.
    let edges = edges(&mut session);
    let (wire, _) = wire_bits(&Frame::new(0x123, &[0x11, 0x22]).unwrap());
    assert!(carries(&edges, &wire), "123 [11 22] is not on TXCAN");
    assert!(codes(&session).is_empty(), "{:?}", session.board.findings);
}

#[test]
fn an_8_mhz_crystal() {
    let text = TEXT.replace("U3 MCP2515:", "U3 MCP2515 Sim.Params=f=8M:");
    let mut master = Master::new();
    // CNF3, CNF2, CNF1 for 500 kbit/s from 8 MHz.
    master.say("c0").say("02 28 02 90 00").say("02 0f 00").wait("1ms");
    master.say("40 24 60 00 00 01 55").say("81").wait("1ms").say("03 2c 00");
    let mut session = session(&text, &master.lines, "canon 4 5 500k\nwait 9ms");
    session.run(0.008).unwrap();
    assert_eq!(log(&session, "U2"), ["can rx 123 [55]"]);
    assert_eq!(&answers(&session).last().unwrap()[3..], "04");
}

#[test]
fn a_short_leads_to_bus_off_and_back() {
    let mut master = Master::new();
    master.say("c0").say(RATE).say("02 0f 00").wait("4ms");
    // Sent while the lines are shorted.
    master.say("40 24 60 00 00 01 55").say("81").wait("200us");
    master
        .say("03 30 00")
        .say("03 1c 00 00")
        .say("03 2c 00 00")
        .wait("1600us");
    // 32 errors of 8 later it is off the bus.
    master.say("03 2d 00").say("03 1c 00").wait("20ms");
    master.say("03 30 00").wait("10ms");
    // The short is gone: recovered and sent.
    master.say("03 30 00").say("03 1c 00 00").say("03 2c 00 00");
    let mut session = session(TEXT, &master.lines, "canon 4 5 500k\nwait 60ms");
    session.run(0.003).unwrap();
    session.command(&json!({"part": "SW1", "do": "press"})).unwrap();
    session.run(0.022).unwrap();
    let got = answers(&session);
    // TXREQ and TXERR; a warning is under way; MERRF and ERRIF.
    assert_eq!(&got[5][3..], "18", "{got:?}");
    // TXBO, TXEP, TXWAR and EWARN; the counter reads full.
    assert_eq!(&got[8][3..], "35", "{got:?}");
    assert_eq!(&got[9][3..], "ff");
    session.command(&json!({"part": "SW1", "do": "release"})).unwrap();
    session.run(0.03).unwrap();
    let got = answers(&session);
    let tail = &got[got.len() - 3..];
    // TXREQ is gone, TXERR stays; the frame went out, and the counters are below passive.
    assert_eq!(&tail[0][3..], "10", "{got:?}");
    assert!(u8::from_str_radix(&tail[1][3..5], 16).unwrap() < 128, "{got:?}");
    assert_eq!(&tail[2][3..5], "a4", "MERRF, ERRIF, TX0IF: {got:?}");
    assert_eq!(log(&session, "U2"), ["can rx 123 [55]"]);
}

#[test]
fn one_shot_and_abort() {
    let mut master = Master::new();
    // Nobody acknowledges: the node is not there.
    master.say("c0").say(RATE).say("02 0f 08").wait("1ms");
    master.say("40 24 60 00 00 01 55").say("81").wait("1ms");
    master.say("03 30 00").say("03 1c 00");
    // Without one-shot it tries for ever, until ABAT.
    master
        .say("02 0f 00")
        .say("81")
        .wait("20ms")
        .say("03 30 00")
        .say("03 1c 00 00")
        .say("03 2d 00");
    master.say("05 0f 10 10").wait("1ms").say("03 30 00");
    let mut session = session(TEXT, &master.lines, "");
    session.run(0.03).unwrap();
    let got = answers(&session);
    // TXERR without TXREQ, one error of 8.
    assert_eq!(&got[5][3..], "10", "{got:?}");
    assert_eq!(&got[6][3..], "08");
    assert_eq!(&got[9][3..], "18", "{got:?}");
    // Error passive stops at 128: a missing acknowledge then counts no more (ISO 11898-1).
    assert_eq!(&got[10][3..], "80 00");
    assert_eq!(&got[11][3..], "15");
    // ABTF, TXREQ gone.
    assert_eq!(u8::from_str_radix(&got[13][3..], 16).unwrap() & 0x48, 0x40, "{got:?}");
}

#[test]
fn a_frame_wakes_it_into_listen_only() {
    let mut master = Master::new();
    // WAKIE, sleep.
    master
        .say("c0")
        .say(RATE)
        .say("02 2b 40")
        .say("02 0f 20")
        .say("03 0e 00");
    master.wait("4ms").say("03 0e 00").say("03 2c 00");
    let mut session = session(TEXT, &master.lines, "canon 4 5 500k\nwait 2ms\ncan 100 01");
    session.run(0.01).unwrap();
    let got = answers(&session);
    assert_eq!(&got[4][3..], "20", "{got:?}");
    // Listen only, ICOD 2: wake-up.
    assert_eq!(&got[5][3..], "64");
    // WAKIF; MERRF tells of the sender's trouble, as nobody acknowledges.
    assert_eq!(&got[6][3..], "c0");
    assert!(session.board.net_volts("INT").unwrap() < 0.5);
}

/// Without anybody to acknowledge, the transmit counter climbs; configuration mode clears it.
#[test]
fn configuration_mode_clears_the_error_counters() {
    let mut master = Master::new();
    master.say("c0").say(RATE).say("02 0f 00").wait("1ms");
    master.say("40 24 60 00 00 01 55").say("81").wait("4ms");
    // Stops sending, then asks for configuration mode.
    master.say("03 1c 00").say("05 30 08 00").wait("1ms");
    master
        .say("02 0f 80")
        .wait("100us")
        .say("03 0e 00")
        .say("03 1c 00")
        .say("03 2d 00");
    let mut session = session(TEXT, &master.lines, "wait 1ms");
    session.run(0.02).unwrap();
    let got = answers(&session);
    // An error passive node does not count a missing acknowledge any further.
    assert_eq!(&got[5][3..], "80", "{got:?}");
    let tail = &got[got.len() - 3..];
    assert_eq!(&tail[0][3..], "80", "configuration mode: {got:?}");
    assert_eq!(&tail[1][3..], "00", "{got:?}");
    assert_eq!(&tail[2][3..], "00", "{got:?}");
}
