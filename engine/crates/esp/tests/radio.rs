//! ESP-IDF's station example, unchanged, joins the simulated network, and takes the chip down when
//! its supply is weak.

mod common;

use common::{fixture, Rig};
use esp::{Content, Frame, Model, Rate};
use silicon::chip::Chip;
use silicon::core::Processor;
use silicon::elf;
use silicon::time::{Ps, MS, SEC, US};

/// A program with the names of its functions.
fn named(model: Model, name: &str) -> Rig {
    let mut rig = Rig::new(model, &format!("{name}.bin"));
    rig.chip
        .set_symbols(&elf::elf(&fixture(&format!("{name}.elf"))).unwrap());
    rig
}

fn station(model: Model) -> Rig {
    named(
        model,
        match model {
            Model::C3 => "station-c3",
            Model::C6 => "station-c6",
            Model::S3 | Model::Esp32 => unreachable!("their radio is not modelled"),
        },
    )
}

/// Runs from 3.3 V behind a resistance, with 10 uF at the chip. Returns the lowest voltage and the
/// times of the resets: afterwards the processor stands at its first address for 100 us.
fn feed(rig: &mut Rig, until: Ps, ohms: f64) -> (f64, Vec<Ps>) {
    const STEP: Ps = 20 * US;
    const RESET_VECTOR: u32 = 0x4000_0000;
    let (mut volts, mut low) = (3.3f64, 3.3f64);
    let kept = (-20e-6 / (ohms * 10e-6)).exp();
    let mut told = volts;
    let (mut resets, mut starts) = (Vec::new(), true);
    while rig.now < until {
        rig.run_for(STEP);
        let started = std::mem::replace(&mut starts, rig.chip.core().pc() == RESET_VECTOR);
        if starts && !started {
            resets.push(rig.now);
        }
        let end = 3.3 - ohms * rig.chip.current(0);
        volts = end + (volts - end) * kept;
        low = low.min(volts);
        if (volts - told).abs() > 0.005 {
            told = volts;
            rig.chip.set_supply(rig.now, 0, volts);
        }
    }
    (low, resets)
}

fn joins(model: Model) {
    let mut rig = station(model);
    rig.expect("got ip:192.168.1.100", 4 * SEC);
    rig.run_for(20 * MS);
    assert!(
        rig.plain()
            .contains("wifi station: connected to ap SSID:workshop password:blackout"),
        "{}",
        rig.text
    );
    rig.clean();
    let sent = rig.chip.radio_sent();
    // Six channels until the network is found, 120 ms apart.
    for (index, (t, probe)) in sent.iter().take(6).enumerate() {
        assert_eq!(probe.frequency(), 2412.0 + 5.0 * index as f64);
        assert_eq!(probe.air_time(), (192 + 8 * probe.bytes as u64) * US);
        assert_eq!(t - sent[0].0, index as u64 * 120 * MS);
    }
    // The address was handed out by DHCP: 802.11n frames after joining.
    let quick = |(_, frame): &&(Ps, Frame)| frame.bytes > 300 && frame.air_time() < 100 * US;
    assert!(sent.iter().filter(quick).count() >= 2);
}

#[test]
fn station_example_joins_c6() {
    joins(Model::C6);
}

#[test]
fn station_example_joins_c3() {
    joins(Model::C3);
}

/// The program retries five times and gives up, as its source says.
#[test]
fn wrong_password_and_no_network() {
    let mut rig = station(Model::C6);
    rig.chip.access_point().password = Some("something else".into());
    rig.expect("retry to connect to the AP", 8 * SEC);
    assert!(!rig.text.contains("got ip"));
    let mut rig = station(Model::C3);
    rig.chip.access_point().present = false;
    let t = rig.expect("Failed to connect to SSID:workshop", 20 * SEC);
    assert_eq!(rig.text.matches("retry to connect to the AP").count(), 5);
    // Six scans of thirteen channels.
    assert!(t > 6 * 13 * 120 * MS && t < 6 * 13 * 120 * MS + SEC, "{} ms", t / MS);
}

/// The current of the data sheet in every state of the example.
#[test]
fn supply_current_follows_the_radio_c6() {
    let mut rig = station(Model::C6);
    rig.expect("Calling app_main", SEC);
    rig.expect("got ip", 4 * SEC);
    // Modem sleep: 17 mA waiting, 78 mA for 3 ms around each beacon. Address announcements come
    // first.
    rig.run_for(12 * SEC);
    rig.chip.radio_sent();
    rig.chip.current(0);
    rig.run_for(1024 * MS);
    assert!(rig.chip.radio_sent().is_empty());
    let mean = rig.chip.current(0) * 1000.0;
    assert!((18.7..19.5).contains(&mean), "{mean} mA");

    // The peak: a frame at 1 Mbit/s and full power.
    let mut rig = station(Model::C6);
    let mut peak = 0f64;
    while rig.chip.radio_sent().is_empty() {
        assert!(rig.now < 2 * SEC, "{}", rig.text);
        rig.run_for(100 * US);
    }
    for _ in 0..20 {
        rig.chip.current(0);
        rig.run_for(50 * US);
        peak = peak.max(rig.chip.current(0));
    }
    assert!((0.365..0.39).contains(&peak), "{peak} A");
}

/// The report this model was built for: a program that is correct, on a board whose supply cannot
/// deliver what the radio takes. The chip starts, sends its first frame, resets, and does so for
/// ever.
#[test]
fn weak_supply_blacks_out_when_the_radio_sends_c6() {
    // 0.5 ohm: a decent regulator and short tracks.
    let mut rig = station(Model::C6);
    let (low, resets) = feed(&mut rig, 2500 * MS, 0.5);
    assert!(
        rig.text.contains("got ip") && resets.is_empty(),
        "{resets:?} {}",
        rig.text
    );
    assert!((3.08..3.15).contains(&low), "{low}");

    // 2.5 ohm: listening is fine (78 mA: 3.1 V), sending is not (2.35 V).
    let mut rig = station(Model::C6);
    let (_, resets) = feed(&mut rig, 2 * SEC, 2.5);
    assert!(resets.len() >= 3, "{resets:?} {}", rig.text);
    assert!(!rig.text.contains("got ip"));
    assert!(
        rig.text.matches("rst:0x3 (LP_SW_HPSYS),boot:").count() >= 3,
        "{}",
        rig.text
    );
    let sent = rig.chip.radio_sent();
    let found: Vec<_> = rig
        .findings
        .iter()
        .filter(|finding| finding.code == "brownout")
        .collect();
    assert!(found.len() >= resets.len());
    for (reset, found) in resets.iter().zip(&found) {
        // Detected within a millisecond of the first frame on air.
        assert!(
            sent.iter().any(|(t, _)| *t < found.t && found.t - t < MS),
            "{}",
            found.t
        );
        // The handler prints "I BOD: Brownout detector was triggered" before it resets, and waits
        // for room when the program had filled the FIFO of the UART: up to 43 characters at
        // 115200 baud.
        assert!(*reset > found.t && reset - found.t < 4 * MS, "{} {reset}", found.t);
    }
    let message = &found[0].message;
    assert!(
        message.contains("set to 2.51 V") && message.contains("while the radio transmits, which takes about 375 mA"),
        "{message}"
    );
}

/// ESP-IDF's `http_request`: name lookup, TCP and a page from the simulated network, through the
/// program's own lwIP.
#[test]
fn http_request_c6() {
    let mut rig = named(Model::C6, "http-c6");
    rig.expect("done reading from socket", 6 * SEC);
    assert!(
        rig.text.contains("DNS lookup succeeded. IP=192.168.1.1") && rig.text.contains("HTTP/1.1 200 OK"),
        "{}",
        rig.text
    );
    assert_eq!(rig.chip.web_requests(), ["GET / HTTP/1.0"]);
    rig.clean();
}

/// Without the ELF the binary driver would wait for its hardware for ever, and the user is told so.
#[test]
fn radio_without_symbols_is_reported() {
    let mut rig = Rig::new(Model::C6, "station-c6.bin");
    rig.run(600 * MS);
    let told = |code| rig.findings.iter().filter(|finding| finding.code == code).count();
    assert_eq!(told("radio-needs-elf"), 1);
}

/// The checksum of RFC 1071, over an even number of bytes.
fn checksum(bytes: &[u8]) -> [u8; 2] {
    let pairs = bytes.chunks(2).map(|pair| (pair[0] as u32) << 8 | pair[1] as u32);
    let sum: u32 = pairs.sum();
    (!((sum & 0xffff) + (sum >> 16)) as u16).to_be_bytes()
}

/// A frame from outside, as a board would bring it from another chip: the program's lwIP answers a
/// ping (RFC 792) with the same data. On another channel nobody hears it.
#[test]
fn a_frame_from_outside_reaches_the_program() {
    let mut rig = station(Model::C3);
    rig.expect("got ip:192.168.1.100", 4 * SEC);
    rig.run_for(20 * MS);
    let sent = rig.chip.radio_sent();
    let data = |frame: &Frame| match &frame.content {
        Content::Data(data) => Some(data.clone()),
        _ => None,
    };
    let own = sent.iter().find_map(|(_, frame)| data(frame)).unwrap()[6..12].to_vec();

    let mut echo = vec![8, 0, 0, 0, 0x12, 0x34, 0, 1];
    echo.extend(b"are you there?");
    let sum = checksum(&echo);
    echo[2..4].copy_from_slice(&sum);
    let mut packet = vec![0x45, 0, 0, 20 + echo.len() as u8, 0, 1, 0, 0, 64, 1, 0, 0];
    packet.extend([192, 168, 1, 1, 192, 168, 1, 100]);
    let sum = checksum(&packet);
    packet[10..12].copy_from_slice(&sum);
    let mut ethernet = own;
    ethernet.extend([0x02, 0x00, 0x5e, 0x10, 0x00, 0x01, 0x08, 0x00]);
    ethernet.extend(packet);
    ethernet.extend(&echo);

    let frame = |channel| Frame {
        channel,
        rate: Rate::N7,
        dbm: 18.0,
        bytes: ethernet.len() as u32 + 40,
        content: Content::Data(ethernet.clone()),
    };
    let answers = |rig: &mut Rig| {
        let sent = rig.chip.radio_sent();
        let packets = sent.iter().filter_map(|(_, frame)| data(frame));
        packets
            .filter(|data| data[12..14] == [8, 0] && data[23] == 1)
            .collect::<Vec<_>>()
    };
    rig.chip.radio_receive(rig.now, frame(11));
    rig.run_for(20 * MS);
    assert!(answers(&mut rig).is_empty());
    rig.chip.radio_receive(rig.now, frame(6));
    rig.run_for(20 * MS);
    let answers = answers(&mut rig);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0][34], 0, "an echo reply");
    assert_eq!(answers[0][38..], echo[4..]);
    rig.clean();
}
